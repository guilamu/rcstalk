//! Côté réseau : session, association, flux d'événements et appels au téléphone.
//! Tourne dans un fil à part (runtime tokio) et parle à l'interface par `ui::post`.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering::SeqCst};

use gmessages_proto::{
    AccountPairingOptions, Alert, BotGuardAttestation, CancelToken, Client, Config, Conversation, ConversationOp, Cursor, Error, Event, Folder,
    GetOrCreateOutcome, LogoutReason, Media, MediaAvailability, MessageStatus, OutgoingMessage, PairingError, ReactionOp, SendResult, Session,
    Timestamp, pair_with_google_account,
};
use tokio::sync::mpsc::UnboundedReceiver;

use crate::{dpapi, login, media, ui, win};

/// Change à chaque oubli de la session : les tâches lancées pour l'ancienne n'écrivent
/// plus rien (copie de la liste, interface).
static GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn generation() -> u64 {
    GENERATION.load(std::sync::atomic::Ordering::SeqCst)
}

/// Travail qu'un redémarrage couperait (envoi, enregistrement d'un fichier), compté tant que
/// cette valeur existe : une mise à jour n'y met pas fin.
pub struct Busy(());

static BUSY: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

impl Busy {
    pub fn start() -> Busy {
        BUSY.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Busy(())
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        BUSY.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

pub fn busy() -> bool {
    BUSY.load(std::sync::atomic::Ordering::SeqCst) > 0
}

/// Début de la coupure en cours (µs Unix) ; 0 : connecté.
static CUT: AtomicI64 = AtomicI64::new(0);
/// Le téléphone ne répond pas.
static SILENT: AtomicBool = AtomicBool::new(false);
/// Liste à redemander dès que RCSTalk a la main (sortie de veille, « Utiliser ici »).
static REFRESH: AtomicBool = AtomicBool::new(false);
/// La liste n'a pas pu être chargée : redemandée dès que la connexion ou le téléphone revient.
static LIST_FAILED: AtomicBool = AtomicBool::new(false);
/// Rang du dernier chargement de la liste : un plus ancien, encore en route, s'arrête.
static LIST_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// Dernière relecture demandée pour une mise à jour illisible (µs Unix).
static REREAD: AtomicI64 = AtomicI64::new(0);
/// Pas plus d'une de ces relectures dans ce délai (µs) : une mise à jour d'un genre inconnu
/// peut revenir souvent.
const REREAD_MIN: i64 = 5 * 60 * 1_000_000;
/// Coupure (µs) après laquelle la liste est redemandée : elle a pu changer entre-temps.
const LONG_CUT: i64 = 60 * 1_000_000;
/// Le téléphone réécrit sa base (début, µs Unix ; 0 : non). Il annonce alors comme supprimés des
/// messages qu'il garde (mautrix-gmessages les écarte aussi).
static SYNCING: AtomicI64 = AtomicI64::new(0);
/// Suppressions écartées pendant ce temps : tout est relu à la fin.
static SKIPPED: AtomicBool = AtomicBool::new(false);
/// Au-delà (µs), la fin de la synchronisation a été manquée.
const SYNC_MAX: i64 = 10 * 60 * 1_000_000;

/// Ordres envoyés par l'interface.
pub enum Cmd {
    LoadMessages(String),
    /// Page de messages plus anciens, avant le curseur.
    LoadOlder { conv_id: String, cursor: Cursor },
    /// Message écrit. `tmp_id` : repère choisi par l'interface, que le téléphone rend avec le
    /// message enregistré.
    Send { tmp_id: String, conv: Conversation, text: String, reply_to: Option<String>, busy: Busy },
    /// Ajouter, changer ou retirer notre réaction à un message.
    React { conv: Box<Conversation>, msg_id: String, emoji: String, op: ReactionOp },
    MarkRead { conv_id: String, msg_id: String },
    /// Archiver, mettre à la corbeille, supprimer ou bloquer une conversation, sur le téléphone.
    Tidy { conv: Box<Conversation>, op: ConversationOp },
    /// Supprimer un message sur le téléphone.
    DeleteMessage { conv_id: String, msg_id: String },
    Retry { forget: bool },
    /// Le PC sort de veille : reconnexion sans attendre que l'ancienne connexion expire.
    Wake,
    /// Reprendre la main à l'autre navigateur où Messages est ouvert.
    UseHere,
    /// Associer le téléphone par le compte Google (Google a retiré le code QR en 2026).
    Pair,
    /// Contacts du téléphone, pour « Nouvelle conversation ».
    LoadContacts,
    /// Trouver ou créer la conversation avec ce numéro.
    /// Numéro de la demande, rendu avec la réponse, et numéro de téléphone.
    NewConversation(u64, String),
    /// Dissocier ce téléphone et oublier la session.
    Unpair,
    /// Vignette d'une image reçue, à la taille d'affichage × `scale` (pixels réels). `key` :
    /// message et rang de la pièce jointe (voir `ui::media_key`).
    FetchImage { conv_id: String, key: String, media: Box<Media>, scale: f32 },
    /// Ouvrir une adresse web dans le navigateur (déjà vérifiée par media::web_url).
    OpenUrl(String),
    /// Télécharger une pièce jointe et l'ouvrir (types sans danger seulement).
    OpenMedia { conv_id: String, media: Box<Media> },
    /// Télécharger une image et la mettre dans le presse-papiers.
    CopyImage { conv_id: String, media: Box<Media> },
    /// Boîte « Enregistrer sous », puis téléchargement. `parent` : poignée de la fenêtre.
    SaveMedia { conv_id: String, media: Box<Media>, parent: isize, busy: Busy },
    /// Boîte « Ouvrir » ; le fichier choisi revient à l'interface (`ui::State::file_picked`).
    PickFile { conv: Box<Conversation>, parent: isize, busy: Busy },
    /// Fichier, image collée ou pièce jointe reprise. `tmp_id` : comme pour `Send`.
    SendFile { tmp_id: String, conv: Box<Conversation>, source: Source, reply_to: Option<String>, busy: Busy },
    /// Vignette d'une image en partance, lue sur ce PC (`key`, `scale` : comme `FetchImage`).
    LocalImage { conv_id: String, key: String, source: Source, scale: f32 },
}

/// D'où vient un fichier à envoyer. Gardé avec sa bulle, pour « Réessayer ».
#[derive(Clone)]
pub enum Source {
    /// Fichier choisi ou déposé, relu à chaque essai.
    Path(PathBuf),
    /// Image collée.
    Pasted(Arc<Pasted>),
    /// Pièce jointe d'un message que le téléphone n'a pas pu envoyer, reprise chez lui.
    Phone(Box<Media>),
}

/// Image collée, en RGBA.
pub struct Pasted {
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
}

pub fn spawn(rx: UnboundedReceiver<Cmd>) {
    std::thread::spawn(move || {
        // Un seul fil : le travail réseau attend surtout ; décodage d'images et boîtes de
        // dialogue passent par spawn_blocking (4 fils au plus, créés à la demande).
        let rt = tokio::runtime::Builder::new_current_thread()
            .max_blocking_threads(4)
            .enable_all()
            .build()
            .expect("runtime tokio");
        rt.spawn(crate::updates::watch());
        rt.block_on(run(rx));
    });
}

fn data_dir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("RCSTalk")
}

/// La session (clés, jetons et, par compte Google, cookies du compte), chiffrée par DPAPI.
fn session_path() -> PathBuf {
    data_dir().join("session.bin")
}

fn load_session() -> Option<Session> {
    let raw = std::fs::read(session_path()).ok()?;
    let json = dpapi::unprotect(&raw)?;
    Session::from_json(std::str::from_utf8(&json).ok()?).ok()
}

fn save_session(s: &Session) {
    let p = session_path();
    let _ = std::fs::create_dir_all(data_dir());
    let Some(enc) = dpapi::protect(s.to_json().as_bytes()) else {
        tracing::warn!("chiffrement de la session impossible : non enregistrée");
        return;
    };
    // Écrit à côté puis renomme : un arrêt en cours d'écriture ne laisse pas un fichier vide.
    let tmp = p.with_extension("bin.tmp");
    let res = std::fs::write(&tmp, enc).and_then(|()| std::fs::rename(&tmp, &p));
    if let Err(e) = res {
        tracing::warn!(%e, "enregistrement de la session impossible");
    }
    // Ancien format en clair (essai 0.1.0).
    let _ = std::fs::remove_file(data_dir().join("session.json"));
}

/// Vie de la session (association, connexion, fin et son motif), ajoutée à `session.log` :
/// l'exécutable n'a pas de console. Ni cookie, ni jeton, ni message.
pub fn log_session(what: &str) {
    use std::io::Write;
    // Les essais automatiques n'écrivent pas dans le vrai journal.
    if cfg!(test) {
        return;
    }
    let p = data_dir().join("session.log");
    if std::fs::metadata(&p).is_ok_and(|m| m.len() > 256 * 1024) {
        let _ = std::fs::remove_file(&p);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&p) {
        let _ = writeln!(f, "{} {what}", chrono::Local::now().format("%Y-%m-%d %H:%M:%S"));
    }
}

/// Diagnostic : comment l'image d'un photomoji est envoyée (type, serveur, longueurs ; ni adresse,
/// ni image), pour savoir si RCSTalk pourrait la montrer. Une ligne par image et par lancement.
pub fn log_image_reaction(g: &gmessages_proto::ReactionGroup) {
    static SEEN: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    let id = g.custom_id.as_ref().unwrap_or(&g.emoji);
    let Ok(mut seen) = SEEN.lock() else { return };
    if !seen.contains(id) {
        seen.push(id.clone());
        log_session(&format!("image reaction: {}", g.custom_info.as_deref().unwrap_or("no image data at all")));
    }
}

fn forget_session() {
    GENERATION.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let _ = std::fs::remove_file(session_path());
    let _ = std::fs::remove_file(conv_cache_path());
}

/// Copie de la liste des conversations, affichée au lancement avant la réponse du
/// téléphone. Chiffrée par DPAPI comme la session (noms, aperçus des messages).
fn conv_cache_path() -> PathBuf {
    data_dir().join("conversations.bin")
}

fn load_conv_cache() -> Option<Vec<Conversation>> {
    let raw = std::fs::read(conv_cache_path()).ok()?;
    let json = dpapi::unprotect(&raw)?;
    serde_json::from_slice(&json).ok()
}

fn save_conv_cache(v: &[Conversation]) {
    let Ok(json) = serde_json::to_vec(v) else { return };
    let Some(enc) = dpapi::protect(&json) else { return };
    let p = conv_cache_path();
    let tmp = p.with_extension("bin.tmp");
    let _ = std::fs::write(&tmp, enc).and_then(|()| std::fs::rename(&tmp, &p));
}

/// Liste du téléphone : une petite première page pour un affichage rapide, puis le
/// reste page par page ; chaque page s'ajoute à la liste affichée.
async fn load_conversations(c: Client) {
    const FIRST: i64 = 15;
    const PAGE: i64 = 50;
    const MAX: usize = 300;
    let mut all: Vec<Conversation> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut cursor = None;
    let mut size = FIRST;
    let generation_start = generation();
    let seq = LIST_SEQ.fetch_add(1, SeqCst) + 1;
    let stale = || LIST_SEQ.load(SeqCst) != seq || generation() != generation_start;
    LIST_FAILED.store(false, SeqCst);
    let mut retries = LIST_RETRIES.iter();
    loop {
        let page = match c.list_conversations(Folder::Inbox, size, cursor.as_ref()).await {
            Ok(p) => p,
            Err(e) => {
                if stale() || c.is_closed() {
                    return;
                }
                LIST_FAILED.store(true, SeqCst);
                let msg = crate::i18n::trf("List unavailable: {}", &[&e]);
                post_gen(generation_start, move |s| s.set_footer(&msg));
                let Some(secs) = retries.next() else { return };
                tokio::time::sleep(std::time::Duration::from_secs(*secs)).await;
                if stale() || c.is_closed() {
                    return;
                }
                continue;
            }
        };
        if stale() {
            return;
        }
        LIST_FAILED.store(false, SeqCst);
        let n = page.conversations.len();
        let fresh: Vec<Conversation> = page
            .conversations
            .into_iter()
            .filter(|x| seen.insert(x.id.clone()))
            .collect();
        let done = fresh.is_empty() || (n as i64) < size || page.next.is_none() || all.len() + fresh.len() >= MAX;
        all.extend(fresh.iter().cloned());
        // Dès la première page : messages des conversations les plus récentes chargés à
        // l'avance, pour qu'elles s'ouvrent sans attendre le téléphone.
        if cursor.is_none() {
            let ids: Vec<String> = fresh.iter().take(PREFETCH).map(|x| x.id.clone()).collect();
            tokio::spawn(prefetch_messages(c.clone(), ids, generation_start));
        }
        post_gen(generation_start, move |s| s.set_conversations(fresh));
        if done {
            break;
        }
        cursor = page.next;
        size = PAGE;
    }
    all.truncate(MAX);
    save_conv_cache(&all);
    let ids: std::collections::HashSet<String> = all.into_iter().map(|c| c.id).collect();
    post_gen(generation_start, move |s| {
        s.conversations_complete(&ids);
        s.set_footer("");
    });
}

/// Attente (s) avant de redemander une page de la liste qui n'est pas venue.
const LIST_RETRIES: [u64; 3] = [5, 15, 60];

/// Conversations (les plus récentes) dont les messages sont chargés à l'avance.
const PREFETCH: usize = 8;

/// Première page de messages de chaque conversation, l'une après l'autre (pas de rafale
/// vers le téléphone), gardée en mémoire par l'interface. Rien n'est marqué comme lu.
async fn prefetch_messages(c: Client, ids: Vec<String>, generation_start: u64) {
    for id in ids {
        if generation() != generation_start {
            return;
        }
        // Une erreur n'empêche rien : la conversation se chargera à l'ouverture.
        if let Ok(page) = c.list_messages(&id, MESSAGES_PAGE, None).await {
            if generation() != generation_start {
                return;
            }
            ui::post(move |s| s.messages_prefetched(&id, page.messages, page.next));
        }
    }
}

/// Attend le clic sur « Se connecter avec Google ». `None` : l'interface est fermée.
async fn wait_pair(rx: &mut UnboundedReceiver<Cmd>) -> Option<()> {
    while let Some(c) = rx.recv().await {
        if let Cmd::Pair = c {
            return Some(());
        }
    }
    None
}

fn identity_path() -> PathBuf {
    data_dir().join("identite.json")
}

/// Identité de navigateur enregistrée à l'association (pas un secret).
fn load_identity() -> Option<login::Identity> {
    let json = std::fs::read_to_string(identity_path()).ok()?;
    serde_json::from_str(&json).ok()
}

fn save_identity(id: &login::Identity) {
    let _ = std::fs::create_dir_all(data_dir());
    if let Ok(json) = serde_json::to_string_pretty(id) {
        // Comme la session : jamais à moitié écrit.
        let tmp = identity_path().with_extension("json.tmp");
        let _ = std::fs::write(&tmp, json).and_then(|()| std::fs::rename(&tmp, identity_path()));
    }
}

/// Configuration du protocole, avec l'identité du navigateur qui a obtenu les cookies :
/// Google refuse des cookies présentés par un autre navigateur que celui qui les a reçus.
fn make_config(id: Option<&login::Identity>) -> Config {
    let mut c = Config::with_device_name("RCSTalk (Windows)");
    if let Some(id) = id.filter(|i| !i.user_agent.is_empty()) {
        c.user_agent = id.user_agent.clone();
        if !id.sec_ch_ua.is_empty() {
            c.sec_ch_ua = id.sec_ch_ua.clone();
        }
        c.sec_ch_ua_mobile = "?0".into();
        c.sec_ch_ua_platform = r#""Windows""#.into();
    }
    c
}

async fn pair_google(config: &mut Config) -> Result<Session, String> {
    ui::post(|s| {
        s.show_state(
            "connecting",
            crate::i18n::tr("Sign in to your Google account in the window that just opened."),
        )
    });
    let login = login::google_login()
        .await
        .map_err(|e| crate::i18n::trf("Pairing failed: {}", &[&e]))?;
    // Noms seulement, jamais les valeurs.
    let names: Vec<&str> = login.cookies.keys().map(String::as_str).collect();
    tracing::warn!(cookies = %names.join(", "), "cookies reçus de la fenêtre de connexion");
    match &login.identity {
        Some(id) => {
            tracing::warn!(ua = %id.user_agent, sec_ch_ua = %id.sec_ch_ua, "identité du navigateur");
            save_identity(id);
            *config = make_config(Some(id));
        }
        None => tracing::warn!("identité du navigateur non reçue"),
    }
    // Jeton d'attestation BotGuard, exigé par Google depuis le 14/12/2026.
    let bg: login::BotGuardResult = login
        .botguard
        .as_deref()
        .and_then(|raw| serde_json::from_str(raw).ok())
        .unwrap_or_default();
    if bg.token.is_empty() || bg.salt.is_empty() {
        let why = if bg.error.is_empty() { crate::i18n::tr("no response from the page").to_string() } else { bg.error };
        tracing::warn!(%why, "jeton BotGuard non obtenu");
        return Err(crate::i18n::trf("Pairing failed: the Messages page did not provide Google's anti-bot token ({}).", &[&why]));
    }
    tracing::warn!(longueur = bg.token.len(), "jeton BotGuard obtenu");
    // L'identité doit être exactement celle du navigateur qui a fabriqué le jeton.
    if let Some(ua) = bg.user_agent.filter(|u| !u.is_empty()) {
        let id = login::Identity {
            user_agent: ua,
            sec_ch_ua: bg.sec_ch_ua.unwrap_or_default(),
        };
        save_identity(&id);
        *config = make_config(Some(&id));
    }
    let options = AccountPairingOptions {
        botguard: Some(BotGuardAttestation {
            snapshot: bg.token,
            salt: bg.salt,
        }),
        ..Default::default()
    };
    ui::post(|s| s.show_state("connecting", crate::i18n::tr("Looking for the phone…")));
    pair_with_google_account(
        config.clone(),
        login.cookies,
        options,
        &CancelToken::new(),
        |p| {
            let emoji = p.emoji.to_string();
            let url = p.image_url.clone();
            ui::post(move |s| s.show_emoji(&emoji));
            tokio::spawn(async move {
                if let Some(svg) = fetch_svg(&url).await {
                    ui::post(move |s| s.set_emoji_image(&svg));
                }
            });
        },
    )
    .await
    .map_err(|e| pairing_message(&e))
}

/// L'image de l'emoji (SVG Noto), au cas où la police ne l'affiche pas.
async fn fetch_svg(url: &str) -> Option<Vec<u8>> {
    if !url.starts_with("https://") {
        return None;
    }
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .ok()?;
    let r = client.get(url).send().await.ok()?.error_for_status().ok()?;
    let b = r.bytes().await.ok()?;
    (b.len() < 512 * 1024).then(|| b.to_vec())
}

fn pairing_message(e: &Error) -> String {
    let detail = match e {
        Error::Pairing(PairingError::WrongEmoji) => crate::i18n::tr("the wrong emoji was chosen on the phone.").into(),
        Error::Pairing(PairingError::CancelledOnPhone) => crate::i18n::tr("pairing declined on the phone.").into(),
        Error::Pairing(PairingError::TimedOut) => crate::i18n::tr("the phone did not answer in time.").into(),
        Error::Pairing(PairingError::NoPhone) => {
            crate::i18n::tr("no phone available on this Google account (Messages must use the same account there).").into()
        }
        Error::Pairing(PairingError::BadCookies(d)) => {
            crate::i18n::trf("Google refused the sign-in ({}).", &[&d])
        }
        other => other.to_string(),
    };
    crate::i18n::trf("Pairing failed: {}", &[&detail])
}

/// Attend que la personne clique sur « Réessayer » ou « Associer à nouveau ».
/// `None` : l'interface est fermée.
/// Fin de l'attente de `wait_retry`.
#[derive(Clone, Copy, PartialEq)]
enum Wait {
    /// Bouton « Réessayer » ou « Se connecter ».
    Asked,
    /// Oublier la session.
    Forget,
    /// Fin du délai, ou sortie de veille.
    Auto,
}

/// Attend un bouton, ou la fin de `delay` ; une sortie de veille n'y met fin que s'il y a un
/// délai. Un envoi demandé entre-temps est rendu à l'interface.
async fn wait_retry(rx: &mut UnboundedReceiver<Cmd>, delay: Option<std::time::Duration>) -> Option<Wait> {
    let sleep = async {
        match delay {
            Some(d) => tokio::time::sleep(d).await,
            None => std::future::pending::<()>().await,
        }
    };
    tokio::pin!(sleep);
    loop {
        tokio::select! {
            _ = &mut sleep => return Some(Wait::Auto),
            c = rx.recv() => match c {
                None => return None,
                Some(Cmd::Retry { forget }) => return Some(if forget { Wait::Forget } else { Wait::Asked }),
                Some(Cmd::Pair) => return Some(Wait::Asked),
                // Le réseau revient quelques secondes après Windows.
                Some(Cmd::Wake) if delay.is_some() => {
                    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                    return Some(Wait::Auto);
                }
                // Pas connecté : dissocier revient à oublier la session.
                Some(Cmd::Unpair) => return Some(Wait::Forget),
                Some(Cmd::Send { tmp_id, .. } | Cmd::SendFile { tmp_id, .. }) => {
                    ui::post(move |s| {
                        s.send_failed(&tmp_id, crate::i18n::tr("Not connected to the phone: message not sent."), true)
                    });
                }
                Some(Cmd::React { conv, .. }) => {
                    ui::post(move |s| s.chat_error(&conv.id, crate::i18n::tr("Not connected to the phone.")));
                }
                Some(Cmd::Tidy { conv, op }) => {
                    ui::post(move |s| s.tidy_failed(*conv, op, crate::i18n::tr("Not connected to the phone."), false));
                }
                Some(Cmd::DeleteMessage { conv_id, .. }) => {
                    ui::post(move |s| s.chat_error(&conv_id, crate::i18n::tr("Not connected to the phone.")));
                }
                // L'interface oublie qu'elle l'a demandé, et le redemandera.
                Some(Cmd::MarkRead { conv_id, msg_id }) => {
                    ui::post(move |s| s.mark_read_failed(&conv_id, &msg_id));
                }
                Some(Cmd::LoadContacts) => {
                    ui::post(|s| s.contacts_failed(crate::i18n::tr("Not connected to the phone.")));
                }
                Some(Cmd::NewConversation(request, _)) => {
                    ui::post(move |s| s.conversation_failed(request, crate::i18n::tr("Not connected to the phone.")));
                }
                Some(Cmd::LoadOlder { conv_id, cursor }) => {
                    ui::post(move |s| {
                        s.older_loaded(&conv_id, Vec::new(), Some(cursor), Some(crate::i18n::tr("Not connected to the phone.")))
                    });
                }
                // Redemandée après la reconnexion, au rechargement des messages.
                Some(Cmd::OpenUrl(url)) => {
                    tokio::task::spawn_blocking(move || win::open(&url));
                }
                Some(Cmd::FetchImage { conv_id, key, .. }) => {
                    ui::post(move |s| s.image_failed(&conv_id, &key));
                }
                Some(Cmd::OpenMedia { conv_id, .. } | Cmd::CopyImage { conv_id, .. } | Cmd::SaveMedia { conv_id, .. }) => {
                    ui::post(move |s| s.chat_error(&conv_id, crate::i18n::tr("Not connected to the phone.")));
                }
                Some(Cmd::PickFile { conv, .. }) => {
                    ui::post(move |s| {
                        s.chat_error(&conv.id, crate::i18n::tr("Not connected to the phone: message not sent."))
                    });
                }
                Some(Cmd::LocalImage { conv_id, key, source, scale }) => {
                    tokio::spawn(local_image(conv_id, key, source, scale));
                }
                Some(_) => {}
            },
        }
    }
}

/// Oublie la session et le compte Google connecté dans la fenêtre de connexion.
async fn forget_all() {
    forget_session();
    let _ = tokio::task::spawn_blocking(login::forget_profile).await;
}

/// Google refuse les cookies du compte (HTTP 401) : l'association avec le téléphone, elle,
/// tient toujours. Un autre refus (403, 404, dissociation) veut dire qu'elle est perdue.
fn cookies_refused(reason: &LogoutReason) -> bool {
    match reason {
        LogoutReason::AccountLoggedOut => true,
        LogoutReason::CredentialsRejected(m) => m.contains("HTTP 401"),
        _ => false,
    }
}

/// Met les cookies neufs dans la session enregistrée, et l'identité de leur navigateur
/// dans la configuration.
fn adopt_login(login: login::Login, config: &mut Config) {
    if let Some(id) = login.identity.filter(|i| !i.user_agent.is_empty()) {
        save_identity(&id);
        *config = make_config(Some(&id));
    }
    if let Some(mut s) = load_session() {
        s.cookies = login.cookies;
        save_session(&s);
    }
}

/// Attente avant chaque nouvel essai du renouvellement caché, s'il échoue sans que Google
/// demande de se connecter : Wi-Fi pas encore revenu, veille au milieu de l'essai…
const RENEW_DELAYS: [u64; 5] = [5, 15, 30, 60, 120];
/// Après ces essais, la connexion est proposée ; une sortie de veille (ou ce délai) relance
/// quand même la série : le réseau peut revenir sans que le PC ait dormi.
const RENEW_LATER: std::time::Duration = std::time::Duration::from_secs(15 * 60);

/// Issue d'une série d'essais du renouvellement caché.
enum Renewal {
    Done,
    Failed,
    /// La personne veut se connecter elle-même.
    Asked,
    /// Oublier la session.
    Forget,
    /// L'interface est fermée.
    Closed,
}

/// Renouvellement sans rien demander, essayé plusieurs fois tant que l'échec peut passer.
/// `button` : l'écran « Se connecter » reste affiché pendant ce temps ; un clic arrête tout.
async fn renew_series(
    rx: &mut UnboundedReceiver<Cmd>,
    config: &mut Config,
    later: &mut Option<std::time::Duration>,
    button: bool,
) -> Renewal {
    let mut delays = RENEW_DELAYS.iter();
    loop {
        let renewed = if button {
            tokio::select! {
                ok = renew_quietly(config, later) => ok,
                w = wait_retry(rx, None) => return match w {
                    None => Renewal::Closed,
                    Some(Wait::Forget) => Renewal::Forget,
                    Some(_) => Renewal::Asked,
                },
            }
        } else {
            renew_quietly(config, later).await
        };
        if renewed {
            return Renewal::Done;
        }
        if later.is_none() {
            return Renewal::Failed;
        }
        let Some(secs) = delays.next() else { return Renewal::Failed };
        match wait_retry(rx, Some(std::time::Duration::from_secs(*secs))).await {
            None => return Renewal::Closed,
            Some(Wait::Forget) => return Renewal::Forget,
            Some(Wait::Asked) if button => return Renewal::Asked,
            Some(_) => {}
        }
    }
}

/// Cookies refusés pour la `attempt`-ième fois de suite. 1 : renouvellement sans rien
/// demander, essayé plusieurs fois, sinon reconnexion au compte. 2 : reconnexion, d'un profil vidé. 3 : nouvelle
/// association. Faux : l'interface est fermée.
async fn renew_sign_in(rx: &mut UnboundedReceiver<Cmd>, held: &mut Held, config: &mut Config, attempt: u32) -> bool {
    if attempt > 2 {
        log_session("sign-in still refused: pairing again");
        forget_all().await;
        return true;
    }
    ui::post(|s| s.show_state("connecting", crate::i18n::tr("Renewing the Google sign-in…")));
    // Un renouvellement caché peut encore réussir plus tard.
    let mut later = None;
    if attempt == 1 {
        match renew_series(rx, config, &mut later, false).await {
            Renewal::Done => return true,
            Renewal::Closed => return false,
            Renewal::Forget => {
                forget_all().await;
                return true;
            }
            Renewal::Failed | Renewal::Asked => {}
        }
    } else {
        let _ = tokio::task::spawn_blocking(login::forget_profile).await;
    }
    let mut error = String::new();
    // Après une série d'essais cachés, l'écran est resté là ; la fenêtre ne se rouvre pas.
    let mut again = false;
    loop {
        // La personne doit se reconnecter : cela peut durer, ses messages n'attendent plus.
        held.give_up();
        if !std::mem::take(&mut again) {
            let text = std::mem::take(&mut error);
            ui::post(move |s| s.show_state("signin", &text));
        }
        match wait_retry(rx, later).await {
            None => return false,
            Some(Wait::Forget) => {
                forget_all().await;
                return true;
            }
            Some(Wait::Auto) => {
                match renew_series(rx, config, &mut later, true).await {
                    Renewal::Done => return true,
                    Renewal::Closed => return false,
                    Renewal::Forget => {
                        forget_all().await;
                        return true;
                    }
                    Renewal::Failed => {
                        again = true;
                        continue;
                    }
                    Renewal::Asked => {}
                }
            }
            Some(Wait::Asked) => {}
        }
        ui::post(|s| {
            s.show_state(
                "connecting",
                crate::i18n::tr("Sign in to your Google account in the window that just opened."),
            )
        });
        match login::google_login().await {
            Ok(l) => {
                log_session("signed in again");
                adopt_login(l, config);
                return true;
            }
            Err(e) => error = e,
        }
    }
}

/// Un essai de renouvellement caché. En cas d'échec, `later` dit s'il vaut la peine de
/// réessayer.
async fn renew_quietly(config: &mut Config, later: &mut Option<std::time::Duration>) -> bool {
    match login::google_renew().await {
        Ok(l) => {
            log_session("sign-in renewed");
            adopt_login(l, config);
            true
        }
        Err(e) => {
            log_session(&format!("sign-in not renewed: {e}"));
            *later = (e != login::RenewError::SignIn).then_some(RENEW_LATER);
            false
        }
    }
}

async fn run(mut rx: UnboundedReceiver<Cmd>) {
    let mut config = make_config(load_identity().as_ref());
    let mut cache_shown = false;
    // Échecs de connexion de suite : nouvel essai automatique, de plus en plus espacé.
    let mut failures: u32 = 0;
    // Refus des cookies de suite, sans connexion durable entre eux.
    let mut refusals: u32 = 0;
    // Essai : cookies rendus invalides au premier tour, pour provoquer un renouvellement.
    let mut spoil = std::env::var_os("RCSTALK_TEST_COOKIES").is_some();
    let mut held = Held::new();
    loop {
        let session = load_session().map(|mut s| {
            if std::mem::take(&mut spoil) {
                s.cookies.values_mut().for_each(|v| *v = "x".into());
            }
            s
        });
        let session = match session {
            Some(s) => s,
            None => {
                held.give_up();
                ui::post(|s| s.show_state("choose", ""));
                if wait_pair(&mut rx).await.is_none() {
                    return;
                }
                match pair_google(&mut config).await {
                    Ok(s) => {
                        save_session(&s);
                        log_session("paired");
                        // Les refus de l'ancienne association ne comptent plus.
                        refusals = 0;
                        s
                    }
                    Err(msg) => {
                        // Autre compte possible au prochain essai.
                        let _ = tokio::task::spawn_blocking(login::forget_profile).await;
                        ui::post(move |s| s.show_state("error", &msg));
                        match wait_retry(&mut rx, None).await {
                            None => return,
                            Some(_) => continue,
                        }
                    }
                }
            }
        };

        if !cache_shown {
            cache_shown = true;
            if let Some(v) = load_conv_cache() {
                ui::post(move |s| s.show_cached(v));
            }
        }
        ui::post(|s| s.show_state("connecting", crate::i18n::tr("Connecting to the phone…")));
        let (client, mut events) = match Client::connect(config.clone(), session).await {
            Ok(x) => x,
            Err(e) if e.is_session_gone() => {
                log_session(&format!("session refused at connection: {e}"));
                if cookies_refused(&LogoutReason::CredentialsRejected(e.to_string())) {
                    refusals += 1;
                    if !renew_sign_in(&mut rx, &mut held, &mut config, refusals).await {
                        return;
                    }
                } else {
                    // Dissocié depuis le téléphone : le compte Google de la fenêtre de connexion
                    // est oublié aussi, comme avec « Dissocier ».
                    forget_all().await;
                }
                continue;
            }
            Err(e) => {
                failures += 1;
                log_session(&format!("connection failed: {e}"));
                let delay = std::time::Duration::from_secs((5u64 << (failures - 1).min(4)).min(60));
                let msg = crate::i18n::trf(
                    "{} Retrying in {} s.",
                    &[&crate::i18n::trf("Connection failed: {}", &[&e]), &delay.as_secs()],
                );
                ui::post(move |s| s.show_state("error", &msg));
                match wait_retry(&mut rx, Some(delay)).await {
                    None => return,
                    Some(end) => {
                        if end == Wait::Forget {
                            forget_all().await;
                        }
                        continue;
                    }
                }
            }
        };

        failures = 0;
        log_session("connected");
        CUT.store(0, SeqCst);
        SILENT.store(false, SeqCst);
        REFRESH.store(false, SeqCst);
        SYNCING.store(0, SeqCst);
        SKIPPED.store(false, SeqCst);
        LIST_FAILED.store(false, SeqCst);
        let connected_at = std::time::Instant::now();
        ui::post(|s| {
            s.show_state("ready", "");
            s.set_elsewhere(false);
            s.set_footer(crate::i18n::tr("Loading conversations…"));
            s.reload_open_chats();
        });
        let waiting = held.next_connection();
        let queues = Queues { texts: spawn_sender(client.clone(), &held), files: spawn_sender(client.clone(), &held) };
        // Avant tout nouveau message : l'ordre est gardé.
        for m in waiting {
            queues.resend(m);
        }
        {
            let c = client.clone();
            tokio::spawn(load_conversations(c));
        }

        let mut logged_out = false;
        let mut renew = false;
        loop {
            tokio::select! {
                ev = events.recv() => match ev {
                    None => break,
                    Some(Event::LoggedOut(reason)) => {
                        tracing::warn!(?reason, "session terminée");
                        log_session(&format!("session ended: {reason:?}"));
                        renew = cookies_refused(&reason);
                        if !renew {
                            forget_all().await;
                        }
                        logged_out = true;
                        break;
                    }
                    Some(ev) => handle_event(&client, ev),
                },
                // (Le canal ne se ferme pas : `held` en garde l'entrée.)
                Some(m) = held.rx.recv() => {
                    if let Some(m) = held.sort(m) {
                        queues.resend(m);
                    }
                }
                cmd = rx.recv() => match cmd {
                    None => return,
                    Some(Cmd::Unpair) => {
                        ui::post(|s| s.show_state("connecting", crate::i18n::tr("Unpairing…")));
                        log_session("unpaired by the user");
                        if let Err(e) = client.unpair().await {
                            tracing::warn!(%e, "dissociation : le téléphone n'a pas confirmé");
                        }
                        forget_all().await;
                        logged_out = true;
                        break;
                    }
                    Some(c) => handle_cmd(&client, &queues, c),
                },
            }
        }
        client.disconnect();
        // Connexion durable, quelle que soit sa fin (réseau coupé, veille…) : les refus d'avant
        // ne comptent plus. Sinon, trois refus étalés sur des jours dissociaient le téléphone.
        if connected_at.elapsed() > std::time::Duration::from_secs(120) {
            refusals = 0;
        }
        if renew {
            refusals += 1;
            if !renew_sign_in(&mut rx, &mut held, &mut config, refusals).await {
                return;
            }
        } else if !logged_out {
            // Flux coupé sans fin de session : on patiente avant de se reconnecter.
            ui::post(|s| s.set_link(crate::i18n::tr("Connection lost, reconnecting…")));
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        }
    }
}

/// Messages demandés à l'ouverture d'une conversation, puis à chaque « Charger plus ».
const MESSAGES_PAGE: i64 = 50;

/// Message dans une file d'envoi. `_busy` : une mise à jour attend qu'il soit parti.
struct Outbound {
    /// Association pour laquelle il a été écrit (voir [`GENERATION`]).
    session: u64,
    /// Mis en attente (voir [`Held`]), et quand. Une seule fois par message.
    held_at: Option<std::time::SystemTime>,
    /// Rang de la connexion qui l'a mis en attente.
    held_by: u64,
    tmp_id: String,
    conv: Conversation,
    what: What,
    reply_to: Option<String>,
    _busy: Busy,
}

#[derive(Clone)]
enum What {
    Text(String),
    File(Source),
}

type SendQueue = tokio::sync::mpsc::UnboundedSender<Outbound>;

/// Files d'envoi : un gros fichier ne retient pas les textes écrits après lui.
struct Queues {
    texts: SendQueue,
    files: SendQueue,
}

impl Queues {
    fn push(&self, m: Outbound) {
        let queue = if matches!(m.what, What::File(_)) { &self.files } else { &self.texts };
        let _ = queue.send(m);
    }

    /// Message mis en attente, une fois la connexion Google renouvelée.
    fn resend(&self, m: Outbound) {
        if m.expired() {
            m.not_sent();
        } else {
            self.push(m);
        }
    }
}

/// Au-delà, un message en attente n'est plus envoyé (veille au milieu du renouvellement…) : parti
/// bien plus tard, à l'insu de la personne, il pourrait tomber mal.
const HELD_MAX: std::time::Duration = std::time::Duration::from_secs(5 * 60);

impl Outbound {
    fn expired(&self) -> bool {
        // Horloge du PC, qui compte la veille ; reculée entre-temps : dans le doute, trop tard.
        self.held_at.is_some_and(|at| at.elapsed().map_or(true, |d| d > HELD_MAX))
    }

    /// Le téléphone n'en a rien su : la bulle le dit, avec « Réessayer ».
    fn not_sent(self) {
        post_gen(self.session, move |s| {
            s.send_failed(&self.tmp_id, crate::i18n::tr("Not connected to the phone: message not sent."), true)
        });
    }
}

/// Messages refusés parce que les cookies Google ont expiré : le serveur ne les a pas pris. Leur
/// bulle reste sur « Envoi… », et ils repartent d'eux-mêmes après le renouvellement.
struct Held {
    tx: SendQueue,
    rx: UnboundedReceiver<Outbound>,
    /// Rendus par la connexion en cours, qui va finir : pour la suivante.
    waiting: Vec<Outbound>,
    /// Rang de la connexion en cours.
    current: u64,
}

impl Held {
    fn new() -> Self {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        Held { tx, rx, waiting: Vec::new(), current: 0 }
    }

    /// Nouvelle connexion : ce qui attendait, dans l'ordre.
    fn next_connection(&mut self) -> Vec<Outbound> {
        self.current += 1;
        let mut all = std::mem::take(&mut self.waiting);
        while let Ok(m) = self.rx.try_recv() {
            all.push(m);
        }
        all
    }

    /// Message rendu pendant une connexion. S'il vient d'elle, la renvoyer par elle échouerait
    /// encore : il attend la suivante. D'une connexion d'avant (gros fichier), il peut partir.
    fn sort(&mut self, m: Outbound) -> Option<Outbound> {
        if m.held_by < self.current {
            return Some(m);
        }
        self.waiting.push(m);
        None
    }

    /// Ils n'attendent plus.
    fn give_up(&mut self) {
        for m in std::mem::take(&mut self.waiting) {
            m.not_sent();
        }
        while let Ok(m) = self.rx.try_recv() {
            m.not_sent();
        }
    }
}

/// Une seule tâche par file envoie, dans l'ordre où les messages ont été confiés.
fn spawn_sender(client: Client, held: &Held) -> SendQueue {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Outbound>();
    let (held, number) = (held.tx.clone(), held.current);
    tokio::spawn(async move {
        while let Some(m) = rx.recv().await {
            // Dissocié entre-temps : rien ne part vers un autre téléphone.
            if generation() != m.session {
                continue;
            }
            // Connexion finie avant que son tour vienne : le téléphone n'en a rien su.
            if client.is_closed() {
                hold(&held, number, m);
                continue;
            }
            let tmp_id = m.tmp_id.clone();
            let ready = match m.what.clone() {
                What::Text(text) => Ok(OutgoingMessage::new(&m.conv, text)),
                What::File(source) => {
                    upload(&client, source).await.map(|f| OutgoingMessage::new(&m.conv, "").with_media(f))
                }
            };
            // Pareil si elle a fini pendant l'envoi du fichier, avant celui du message.
            if generation() != m.session {
                continue;
            }
            if client.is_closed() {
                hold(&held, number, m);
                continue;
            }
            let failed = match ready {
                Ok(mut msg) => {
                    msg.reply_to = m.reply_to.clone();
                    msg.tmp_id = Some(tmp_id.clone());
                    match client.send_message(msg).await {
                        Ok(o) if o.result == SendResult::Accepted => None,
                        Ok(o) => Some((refusal(o.result), true)),
                        // Cookies expirés : le relais n'a pas pris le message, et la bibliothèque met
                        // fin à la connexion, ce qui lance le renouvellement.
                        Err(e) if e.is_http_status(401) => {
                            hold(&held, number, m);
                            continue;
                        }
                        Err(e) => Some((crate::i18n::trf("Sending failed: {}", &[&e]), false)),
                    }
                }
                // Le téléphone n'en a rien su.
                Err(e) => Some((crate::i18n::trf("Sending failed: {}", &[&e]), true)),
            };
            post_gen(m.session, move |s| match failed {
                None => s.send_accepted(&tmp_id),
                Some((error, refused)) => s.send_failed(&tmp_id, &error, refused),
            });
        }
    });
    tx
}

/// Met un message en attente du renouvellement ; refusé une seconde fois, il est rendu à la
/// personne.
fn hold(held: &SendQueue, connection: u64, mut m: Outbound) {
    if m.held_at.is_some() {
        m.not_sent();
        return;
    }
    log_session("message held until the connection is back");
    m.held_at = Some(std::time::SystemTime::now());
    m.held_by = connection;
    let _ = held.send(m);
}

/// Message que le téléphone n'a pas pris : la phrase à montrer dessous.
fn refusal(r: SendResult) -> String {
    use crate::i18n::{tr, trf};
    if r.is_transient() {
        tr("Not sent: the phone could not send it. Check its connection.").into()
    } else if r == SendResult::Failed {
        tr("Not sent: the phone refused it. Check that Google Messages is its default messaging app.").into()
    } else {
        trf("Sending refused by the phone ({}).", &[&format!("{r:?}")])
    }
}

fn handle_event(client: &Client, ev: Event) {
    match ev {
        // Première connexion, ou fin d'une coupure.
        Event::Connected => {
            let since = CUT.swap(0, SeqCst);
            // La liste a échoué pendant la coupure, même courte, ou avant la première connexion.
            if LIST_FAILED.load(SeqCst) && !client.is_passive() && !REFRESH.load(SeqCst) {
                refresh(client);
                return;
            }
            if since == 0 {
                return;
            }
            let long = Timestamp::now().as_micros() - since > LONG_CUT;
            if long && !client.is_passive() && !REFRESH.load(SeqCst) {
                refresh(client);
            } else {
                let silent = SILENT.load(SeqCst);
                let link = if silent { crate::i18n::tr("The phone is not responding") } else { "" };
                ui::post(move |s| s.back_online(link));
            }
        }
        // RCSTalk a la main : connexion, reconnexion complète ou « Utiliser ici ».
        Event::Active => {
            SILENT.store(false, SeqCst);
            ui::post(|s| {
                s.set_elsewhere(false);
                s.set_link("");
            });
            if REFRESH.swap(false, SeqCst) || LIST_FAILED.load(SeqCst) {
                refresh(client);
            }
        }
        Event::PhoneResponding => {
            SILENT.store(false, SeqCst);
            ui::post(|s| s.set_link(""));
            if LIST_FAILED.load(SeqCst) && !client.is_passive() {
                refresh(client);
            }
        }
        // Mise à jour perdue, peut-être un message : la liste et les conversations ouvertes sont
        // relues.
        Event::Unreadable => {
            let now = Timestamp::now().as_micros();
            if now - REREAD.load(SeqCst) > REREAD_MIN && !client.is_passive() {
                REREAD.store(now, SeqCst);
                log_session("unreadable update from the phone: reading the list again");
                refresh(client);
            }
        }
        Event::ConversationUpdated(c) => ui::post(move |s| s.upsert_conversation(*c)),
        Event::MessageUpserted { message, .. }
            if message.status == MessageStatus::DELETED
                && Timestamp::now().as_micros() - SYNCING.load(SeqCst) < SYNC_MAX =>
        {
            SKIPPED.store(true, SeqCst);
        }
        Event::Alert(Alert::SyncStarted) => SYNCING.store(Timestamp::now().as_micros(), SeqCst),
        Event::Alert(Alert::SyncComplete) => {
            SYNCING.store(0, SeqCst);
            if SKIPPED.swap(false, SeqCst) && !client.is_passive() {
                refresh(client);
            }
        }
        Event::MessageUpserted { message, old } => {
            ui::post(move |s| s.message_upserted(*message, old))
        }
        Event::Typing(t) => ui::post(move |s| s.set_typing(&t.conversation_id, t.typing)),
        Event::SessionChanged(sess) => save_session(&sess),
        Event::PhoneNotResponding => {
            SILENT.store(true, SeqCst);
            ui::post(|s| s.set_link(crate::i18n::tr("The phone is not responding")));
        }
        Event::Disconnected { retry_in, .. } => {
            // Le début de la coupure, pas chacun des essais manqués.
            let _ = CUT.compare_exchange(0, Timestamp::now().as_micros(), SeqCst, SeqCst);
            let msg = crate::i18n::trf("Connection lost, retrying in {} s", &[&retry_in.as_secs()]);
            ui::post(move |s| s.set_link(&msg));
        }
        // Messages ouvert dans un autre navigateur : on ne lui reprend pas la main d'office, sinon
        // chacun la reprend à l'autre sans fin. Court délai : l'alerte peut viser notre propre
        // session d'avant, et `BrowserActive` suit alors.
        Event::Alert(Alert::BrowserInactive) => {
            let c = client.clone();
            let session = generation();
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                if c.is_passive() && !c.is_closed() {
                    log_session("paused: Messages opened in another browser");
                    post_gen(session, |s| s.set_elsewhere(true));
                }
            });
        }
        Event::Alert(Alert::BrowserActive) => ui::post(|s| s.set_elsewhere(false)),
        // Main perdue sans que personne l'ait prise (délai, inactivité) : on la reprend.
        Event::Alert(a) if a.is_browser_inactive() => {
            let c = client.clone();
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                if !c.is_passive() {
                    REFRESH.store(true, SeqCst);
                    let _ = c.activate().await;
                }
            });
        }
        _ => {}
    }
}

/// Redemande la liste et les conversations ouvertes : des changements ont pu échapper.
fn refresh(client: &Client) {
    ui::post(|s| s.reloading());
    tokio::spawn(load_conversations(client.clone()));
}

/// Reprend la main à l'autre navigateur ; `Event::Active` suit et relit la liste.
fn use_here(client: &Client) {
    REFRESH.store(true, SeqCst);
    let c = client.clone();
    let session = generation();
    tokio::spawn(async move {
        if let Err(e) = c.activate().await {
            let msg = crate::i18n::trf("Connection failed: {}", &[&e]);
            post_gen(session, move |s| {
                s.set_elsewhere(true);
                s.set_link(&msg);
            });
        }
    });
}

/// Comme `ui::post`, mais rien ne se passe si le téléphone a été dissocié (ou un autre
/// associé) depuis la demande : une réponse tardive ne ramène rien de l'ancien téléphone.
fn post_gen(session: u64, f: impl FnOnce(&mut ui::State) + Send + 'static) {
    ui::post(move |s| {
        if generation() == session {
            f(s);
        }
    });
}

fn handle_cmd(client: &Client, queues: &Queues, cmd: Cmd) {
    let c = client.clone();
    let session = generation();
    // Écrire d'ici, c'est vouloir s'en servir ici : la main est reprise juste avant l'envoi.
    if client.is_passive()
        && matches!(
            cmd,
            Cmd::Send { .. } | Cmd::React { .. } | Cmd::SendFile { .. } | Cmd::Tidy { .. } | Cmd::DeleteMessage { .. }
        )
    {
        use_here(client);
    }
    match cmd {
        Cmd::UseHere => use_here(client),
        Cmd::Wake => {
            log_session("resumed from sleep");
            REFRESH.store(true, SeqCst);
            tokio::spawn(async move {
                // Le réseau revient quelques secondes après Windows. Second essai s'il a
                // tardé : la bibliothèque attendrait 10 à 15 s de plus.
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                c.reconnect();
                tokio::time::sleep(std::time::Duration::from_secs(6)).await;
                if CUT.load(SeqCst) != 0 && !c.is_closed() {
                    c.reconnect();
                }
            });
        }
        Cmd::LoadMessages(id) => {
            tokio::spawn(async move {
                match c.list_messages(&id, MESSAGES_PAGE, None).await {
                    Ok(page) => post_gen(session, move |s| s.messages_loaded(&id, page.messages, page.next)),
                    Err(e) => {
                        let msg = crate::i18n::trf("Messages could not be loaded: {}", &[&e]);
                        post_gen(session, move |s| s.messages_failed(&id, &msg));
                    }
                }
            });
        }
        Cmd::LoadOlder { conv_id, cursor } => {
            tokio::spawn(async move {
                let result = c.list_messages(&conv_id, MESSAGES_PAGE, Some(&cursor)).await;
                post_gen(session, move |s| match result {
                    Ok(page) => s.older_loaded(&conv_id, page.messages, page.next, None),
                    Err(e) => {
                        let msg = crate::i18n::trf("Messages could not be loaded: {}", &[&e]);
                        s.older_loaded(&conv_id, Vec::new(), Some(cursor), Some(&msg));
                    }
                });
            });
        }
        Cmd::Send { tmp_id, conv, text, reply_to, busy } => {
            queues.push(Outbound { session, held_at: None, held_by: 0, tmp_id, conv, what: What::Text(text), reply_to, _busy: busy });
        }
        Cmd::SendFile { tmp_id, conv, source, reply_to, busy } => {
            queues.push(Outbound { session, held_at: None, held_by: 0, tmp_id, conv: *conv, what: What::File(source), reply_to, _busy: busy });
        }
        Cmd::LocalImage { conv_id, key, source, scale } => {
            tokio::spawn(local_image(conv_id, key, source, scale));
        }
        Cmd::React { conv, msg_id, emoji, op } => {
            tokio::spawn(async move {
                if let Err(e) = c.react(&msg_id, &emoji, op, conv.sim_selector()).await {
                    let msg = crate::i18n::trf("The reaction could not be sent: {}", &[&e]);
                    post_gen(session, move |s| s.chat_error(&conv.id, &msg));
                }
            });
        }
        Cmd::Tidy { conv, op } => {
            tokio::spawn(async move {
                match c.update_conversation(op, &conv.id, conv.other_number()).await {
                    Ok(()) => post_gen(session, move |s| s.tidied(*conv, op)),
                    Err(e) => {
                        let refused = matches!(e, Error::PhoneRefused(_));
                        let msg = e.to_string();
                        post_gen(session, move |s| s.tidy_failed(*conv, op, &msg, refused));
                    }
                }
            });
        }
        Cmd::DeleteMessage { conv_id, msg_id } => {
            tokio::spawn(async move {
                match c.delete_message(&msg_id).await {
                    Ok(()) => post_gen(session, move |s| s.message_deleted(&conv_id, &msg_id)),
                    Err(e) => {
                        let msg = crate::i18n::trf("The message could not be deleted: {}", &[&e]);
                        post_gen(session, move |s| s.chat_error(&conv_id, &msg));
                    }
                }
            });
        }
        Cmd::MarkRead { conv_id, msg_id } => {
            tokio::spawn(async move {
                // Refusé : l'interface oublie qu'elle l'a demandé, pour redemander plus tard.
                if c.mark_read(&conv_id, &msg_id).await.is_err() {
                    post_gen(session, move |s| s.mark_read_failed(&conv_id, &msg_id));
                }
            });
        }
        Cmd::LoadContacts => {
            // Le téléphone les donne par pages d'une cinquantaine : on les demande toutes,
            // l'interface se complète à chaque page.
            tokio::spawn(async move {
                const MAX_PAGES: usize = 50;
                let generation_start = generation();
                let mut token: Option<String> = None;
                let mut seen = std::collections::HashSet::new();
                for page in 0..MAX_PAGES {
                    match c.list_contacts_page(token.as_deref()).await {
                        Ok((v, next)) => {
                            if generation() != generation_start {
                                return;
                            }
                            let next = next.filter(|t| seen.insert(t.clone()));
                            let done = next.is_none() || page + 1 == MAX_PAGES;
                            ui::post(move |s| s.add_contacts(v, done));
                            if done {
                                return;
                            }
                            token = next;
                        }
                        Err(e) => {
                            let msg = crate::i18n::trf("Contacts could not be loaded ({}).", &[&e]);
                            ui::post(move |s| s.contacts_failed(&msg));
                            return;
                        }
                    }
                }
            });
        }
        Cmd::NewConversation(request, number) => {
            tokio::spawn(async move {
                match c.get_or_create_conversation(&[number.as_str()], None).await {
                    Ok(GetOrCreateOutcome::Conversation(conv)) => {
                        post_gen(session, move |s| s.conversation_opened(request, *conv))
                    }
                    Ok(GetOrCreateOutcome::NeedsRcsGroupConfirmation) => post_gen(session, move |s| {
                        s.conversation_failed(request, crate::i18n::tr("The phone wants to create a group: not supported."))
                    }),
                    Err(e) => {
                        let msg = crate::i18n::trf("Could not open the conversation: {}", &[&e]);
                        post_gen(session, move |s| s.conversation_failed(request, &msg));
                    }
                }
            });
        }
        Cmd::OpenUrl(url) => {
            tokio::task::spawn_blocking(move || win::open(&url));
        }
        Cmd::FetchImage { conv_id, key, media, scale } => {
            tokio::spawn(async move {
                match fetch_thumbnail(&c, &media, scale).await {
                    Some(t) => post_gen(session, move |s| s.image_loaded(&conv_id, &key, t)),
                    None => post_gen(session, move |s| s.image_failed(&conv_id, &key)),
                }
            });
        }
        Cmd::OpenMedia { conv_id, media } => {
            tokio::spawn(async move {
                if let Err(e) = open_media(&c, &media).await {
                    let msg = crate::i18n::trf("The file could not be opened: {}", &[&e]);
                    ui::post(move |s| s.chat_error(&conv_id, &msg));
                }
            });
        }
        Cmd::CopyImage { conv_id, media } => {
            tokio::spawn(async move {
                let result = copy_image(&c, &media, &conv_id).await;
                match result {
                    Ok(()) => ui::post(move |s| s.image_copied(&conv_id)),
                    Err(e) => {
                        let msg = crate::i18n::trf("The image could not be copied: {}", &[&e]);
                        ui::post(move |s| s.chat_error(&conv_id, &msg));
                    }
                }
            });
        }
        Cmd::SaveMedia { conv_id, media, parent, busy } => {
            tokio::spawn(async move {
                let _busy = busy;
                if let Err(e) = save_media(&c, &media, parent, &conv_id).await {
                    let msg = crate::i18n::trf("The file could not be saved: {}", &[&e]);
                    ui::post(move |s| s.chat_error(&conv_id, &msg));
                }
            });
        }
        Cmd::PickFile { conv, parent, busy } => {
            tokio::spawn(async move {
                if let Some(path) = pick_file(parent).await {
                    ui::post(move |s| {
                        s.file_picked(*conv, path);
                        drop(busy);
                    });
                }
            });
        }
        Cmd::Retry { .. } | Cmd::Pair | Cmd::Unpair => {}
    }
}

/// Plus gros fichier complet téléchargé pour n'en faire qu'une vignette.
const THUMB_SOURCE_MAX: i64 = 25 << 20;

/// Vignettes téléchargées et décodées en même temps, au plus (une conversation pleine de
/// photos ne charge pas tout d'un coup en mémoire).
static THUMB_SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(3);

/// Vignette d'une image : l'aperçu si le téléphone en a envoyé un, sinon le fichier
/// complet (pas trop gros), sinon le petit aperçu en clair.
async fn fetch_thumbnail(c: &Client, m: &Media, scale: f32) -> Option<media::Thumbnail> {
    let _slot = THUMB_SLOTS.acquire().await.ok()?;
    let bytes = if !m.preview_id.is_empty() {
        c.download_media(&m.preview_id, &m.preview_key).await.ok()
    } else if m.availability() == MediaAvailability::Full && m.size <= THUMB_SOURCE_MAX {
        c.download_media(&m.media_id, &m.key).await.ok()
    } else {
        None
    };
    let inline = m.inline_preview.clone();
    tokio::task::spawn_blocking(move || {
        // HEIC et autres formats non lus : le petit aperçu en clair, s'il y en a un.
        bytes
            .as_deref()
            .and_then(|b| media::thumbnail(b, scale))
            .or_else(|| (!inline.is_empty()).then(|| media::thumbnail(&inline, scale)).flatten())
    })
    .await
    .ok()
    .flatten()
}

/// Télécharge la meilleure version disponible de la pièce jointe.
async fn download(c: &Client, m: &Media) -> Result<Vec<u8>, String> {
    if m.availability() == MediaAvailability::Pending {
        return Err(crate::i18n::tr("the phone has not received it yet.").into());
    }
    c.download(m).await.map_err(|e| e.to_string())
}

/// Copie dans le dossier temporaire, ouverte par l'application de Windows. Le nom et
/// l'extension viennent du type MIME, jamais du nom choisi par l'expéditeur.
async fn open_media(c: &Client, m: &Media) -> Result<(), String> {
    let mime = m.mime_type().to_string();
    if !media::can_open(&mime) {
        return Err(crate::i18n::tr("this type of file can only be saved.").into());
    }
    let bytes = download(c, m).await?;
    let name = media::safe_file_name(&m.file_name, &mime);
    tokio::task::spawn_blocking(move || {
        std::fs::create_dir_all(media::temp_dir()).map_err(|e| e.to_string())?;
        let path = media::free_temp_path(&name);
        std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
        win::open(&path.to_string_lossy());
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Image entière dans le presse-papiers.
async fn copy_image(c: &Client, m: &Media, conv_id: &str) -> Result<(), String> {
    let id = conv_id.to_string();
    ui::post(move |s| s.chat_info(&id, crate::i18n::tr("Downloading…")));
    let bytes = download(c, m).await?;
    let copied = tokio::task::spawn_blocking(move || media::copy_image(&bytes))
        .await
        .map_err(|e| e.to_string())?;
    if copied { Ok(()) } else { Err(crate::i18n::tr("this image cannot be read.").into()) }
}

/// « Enregistrer sous » puis téléchargement.
async fn save_media(c: &Client, m: &Media, parent: isize, conv_id: &str) -> Result<(), String> {
    let mime = m.mime_type().to_string();
    let name = media::safe_file_name(&m.file_name, &mime);
    let ext = media::ext_for_mime(&mime);
    let picked = tokio::task::spawn_blocking(move || {
        let mut d = rfd::FileDialog::new().set_file_name(&name);
        if ext != "bin" {
            d = d.add_filter(ext.to_uppercase(), &[ext]);
        }
        if parent != 0 {
            d = d.set_parent(&win::Parent(parent));
        }
        d.save_file()
    })
    .await
    .map_err(|e| e.to_string())?;
    let Some(path) = picked else { return Ok(()) };
    let id = conv_id.to_string();
    ui::post(move |s| s.chat_info(&id, crate::i18n::tr("Downloading…")));
    let result = async {
        let bytes = download(c, m).await?;
        replace_file(path, bytes).await.map_err(|e| e.to_string())
    }
    .await;
    let id = conv_id.to_string();
    ui::post(move |s| s.chat_info(&id, ""));
    result
}

/// Suffixe unique d'un fichier temporaire.
fn unique() -> String {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_micros();
    format!("{at}-{n}")
}

/// Écrit à côté puis renomme : si l'écriture échoue (disque plein, clé retirée…), le fichier que
/// la personne remplace reste entier.
async fn replace_file(path: PathBuf, bytes: Vec<u8>) -> std::io::Result<()> {
    // Un nom que rien d'autre n'utilise : ni un téléchargement, ni un autre enregistrement.
    let tmp = path.with_file_name(format!("rcstalk-{}.part", unique()));
    let res = match tokio::fs::write(&tmp, bytes).await {
        Ok(()) => tokio::fs::rename(&tmp, &path).await,
        e => e,
    };
    if res.is_err() {
        let _ = tokio::fs::remove_file(&tmp).await;
    }
    res
}

/// Boîte « Ouvrir » (`None` : annulée).
async fn pick_file(parent: isize) -> Option<PathBuf> {
    tokio::task::spawn_blocking(move || {
        let mut d = rfd::FileDialog::new();
        if parent != 0 {
            d = d.set_parent(&win::Parent(parent));
        }
        d.pick_file()
    })
    .await
    .ok()
    .flatten()
}

/// Lit un fichier à envoyer, le chiffre et le dépose : prêt à joindre à un message.
async fn upload(c: &Client, source: Source) -> Result<Media, String> {
    let (data, name, mime) = match source {
        Source::Path(path) => {
            let len = tokio::fs::metadata(&path).await.map_err(|e| e.to_string())?.len();
            if len > media::SEND_MAX_BYTES {
                return Err(crate::i18n::trf("file too large (more than {} MB).", &[&(media::SEND_MAX_BYTES >> 20)]));
            }
            let data = tokio::fs::read(&path).await.map_err(|e| e.to_string())?;
            (data, media::file_name(&path), media::mime_for_path(&path).to_string())
        }
        Source::Pasted(i) => {
            let png = tokio::task::spawn_blocking(move || media::encode_png(i.width, i.height, &i.rgba))
                .await
                .ok()
                .flatten()
                .ok_or_else(|| crate::i18n::tr("the pasted image could not be read.").to_string())?;
            if png.len() as u64 > media::SEND_MAX_BYTES {
                return Err(crate::i18n::tr("the image is too large to send.").into());
            }
            (png, media::PASTED_NAME.to_string(), "image/png".to_string())
        }
        Source::Phone(m) => (download(c, &m).await?, m.file_name.clone(), m.mime_type().to_string()),
    };
    c.upload_media(&data, &name, &mime).await.map_err(|e| e.to_string())
}

/// Vignette d'une image en partance. Illisible ou trop grosse : la bulle garde « Image ».
async fn local_image(conv_id: String, key: String, source: Source, scale: f32) {
    let Ok(_slot) = THUMB_SLOTS.acquire().await else { return };
    let thumb = tokio::task::spawn_blocking(move || match source {
        Source::Path(p) => {
            if std::fs::metadata(&p).ok()?.len() > THUMB_SOURCE_MAX as u64 {
                return None;
            }
            media::thumbnail(&std::fs::read(&p).ok()?, scale)
        }
        Source::Pasted(i) => media::thumbnail_rgba(i.width, i.height, &i.rgba, scale),
        // Demandée au téléphone, comme les images reçues.
        Source::Phone(_) => None,
    })
    .await
    .ok()
    .flatten();
    if let Some(t) = thumb {
        ui::post(move |s| s.image_loaded(&conv_id, &key, t));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(id: &str) -> Outbound {
        Outbound {
            session: generation(),
            held_at: None,
            held_by: 0,
            tmp_id: id.into(),
            conv: Conversation::default(),
            what: What::Text("x".into()),
            reply_to: None,
            _busy: Busy::start(),
        }
    }

    /// Refusé par la connexion en cours, un message attend la suivante au lieu de repartir par
    /// elle ; rendu en retard par une connexion d'avant, il part tout de suite.
    #[test]
    fn messages_en_attente() {
        let mut held = Held::new();
        assert!(held.next_connection().is_empty());
        let first = held.current;
        for id in ["a", "b"] {
            hold(&held.tx.clone(), first, message(id));
        }
        let a = held.rx.try_recv().unwrap();
        assert!(a.held_at.is_some() && held.sort(a).is_none());
        let ids: Vec<String> = held.next_connection().into_iter().map(|m| m.tmp_id).collect();
        assert_eq!(ids, ["a", "b"]);
        hold(&held.tx.clone(), first, message("c"));
        let c = held.rx.try_recv().unwrap();
        assert_eq!(held.sort(c).map(|m| m.tmp_id).as_deref(), Some("c"));
    }

    #[test]
    fn attente_trop_longue() {
        let mut m = message("a");
        assert!(!m.expired());
        let now = std::time::SystemTime::now();
        m.held_at = Some(now);
        assert!(!m.expired());
        m.held_at = Some(now - HELD_MAX - std::time::Duration::from_secs(1));
        assert!(m.expired());
        m.held_at = Some(now + std::time::Duration::from_secs(60));
        assert!(m.expired(), "horloge reculée");
    }
}
