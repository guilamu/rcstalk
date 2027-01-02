//! Connexion au compte Google dans une fenêtre WebView2, pour l'association par compte.
//!
//! La fenêtre tourne dans un processus fils (`rcstalk.exe --connexion-google`) : sa boucle
//! d'événements (tao) ne peut pas cohabiter avec celle de Slint. Le fils écrit en JSON sur
//! sa sortie standard (un tube, jamais un fichier) les cookies de messages.google.com et
//! l'identité du navigateur qui les a obtenus, puis s'arrête.
//!
//! WebView2 garde son profil (dossier `%LOCALAPPDATA%\RCSTalk\WebView2`) : les cookies de
//! Google ne valent que quelques heures, et seul le navigateur qui les a reçus sait les
//! renouveler. Le même processus, fenêtre cachée (`--renouveler-google`), en redonne de
//! frais sans rien demander. « Dissocier » efface ce profil.
//!
//! Sous Linux, la fenêtre est WebKitGTK, et le profil est dans `~/.local/share/RCSTalk`.

use std::collections::BTreeMap;
use std::io::Write;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

pub const ARG: &str = "--connexion-google";
/// Même processus, fenêtre cachée : cookies renouvelés d'un compte déjà connecté.
pub const ARG_RENEW: &str = "--renouveler-google";

/// Compte déjà connecté : renvoi immédiat vers Messages, avec des cookies neufs. Sinon, la
/// page de connexion s'affiche : il faut alors demander à la personne.
const RENEW_START: &str =
    "https://accounts.google.com/ServiceLogin?continue=https%3A%2F%2Fmessages.google.com%2Fweb%2F";
/// Temps laissé à la page Messages, une fois chargée, pour finir de renouveler les cookies.
const RENEW_SETTLE: Duration = Duration::from_secs(6);
/// Arrêt sur une autre page (connexion demandée) au-delà de ce délai : abandon.
const RENEW_STUCK: Duration = Duration::from_secs(12);
const RENEW_MAX: Duration = Duration::from_secs(45);
/// Code de sortie : page Google non chargée (réseau absent, veille). À réessayer.
const EXIT_NOT_LOADED: i32 = 4;

/// Pourquoi les cookies n'ont pas été renouvelés.
#[derive(Debug, PartialEq)]
pub enum RenewError {
    /// Google demande vraiment de se connecter : réessayer n'y changerait rien.
    SignIn,
    /// Réseau absent ou lent, PC mis en veille pendant l'essai… : à réessayer.
    Failed(String),
}

impl std::fmt::Display for RenewError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Self::SignIn => f.write_str("Google asks to sign in"),
            Self::Failed(why) => f.write_str(why),
        }
    }
}

/// Où en est le renouvellement caché.
#[derive(Debug, PartialEq)]
enum RenewStep {
    Wait,
    ReadCookies,
    SignIn,
    NotLoaded,
}

/// `loaded` : temps écoulé depuis la fin du chargement. `host` : site réellement affiché, lu
/// dans la page. L'adresse demandée ne suffit pas : une page d'erreur du navigateur la garde,
/// et passerait pour une demande de connexion, ou pour Messages avec les anciens cookies.
fn renew_step(loaded: Option<Duration>, host: Option<&str>, started: Duration) -> RenewStep {
    match (loaded, host) {
        (Some(t), Some("messages.google.com")) if t >= RENEW_SETTLE => RenewStep::ReadCookies,
        (Some(_), Some("messages.google.com")) => RenewStep::Wait,
        (Some(t), Some("accounts.google.com")) if t > RENEW_STUCK => RenewStep::SignIn,
        (Some(t), _) if t > RENEW_STUCK => RenewStep::NotLoaded,
        _ if started > RENEW_MAX => RenewStep::NotLoaded,
        _ => RenewStep::Wait,
    }
}

/// Connexion terminée : la page Messages est affichée et chargée. Les cookies seuls ne le disent
/// pas : le profil garde ceux d'avant, périmés, pendant que Google demande le mot de passe.
/// `known` : profil déjà connecté un jour. Messages peut alors s'afficher un instant avant de
/// renvoyer elle-même vers la connexion : elle doit rester en place un peu.
fn login_done(loaded: Option<Duration>, host: Option<&str>, known: bool) -> bool {
    let settle = if known { Duration::from_secs(4) } else { Duration::ZERO };
    loaded.is_some_and(|t| t >= settle) && host == Some("messages.google.com")
}

/// On part de la page Messages : c'est elle qui envoie vers la connexion Google et qui,
/// au retour, pose le cookie OSID dont l'association a besoin.
const START: &str = "https://messages.google.com/web/";
const COOKIE_URL: &str = "https://messages.google.com/web/";
/// Sans OSID, on attend encore ce délai après la connexion avant de partir quand même.
const OSID_GRACE: Duration = Duration::from_secs(90);

/// L'identité du navigateur de la fenêtre de connexion : RCSTalk doit se présenter
/// pareil à Google, sinon les cookies sont refusés.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Identity {
    pub user_agent: String,
    /// Valeur de l'en-tête `sec-ch-ua` (marques du navigateur).
    pub sec_ch_ua: String,
}

#[derive(Serialize, Deserialize)]
pub struct Login {
    pub cookies: BTreeMap<String, String>,
    pub identity: Option<Identity>,
    /// Résultat brut du script BotGuard (JSON : token, salt, ou error).
    pub botguard: Option<String>,
}

/// Résultat du script BotGuard (format de mautrix-gmessages).
#[derive(Debug, Default, Deserialize)]
pub struct BotGuardResult {
    #[serde(default)]
    pub token: String,
    #[serde(default)]
    pub salt: String,
    #[serde(default)]
    pub error: String,
    #[serde(default)]
    pub user_agent: Option<String>,
    #[serde(default)]
    pub sec_ch_ua: Option<String>,
}

/// Le script de mautrix-gmessages, dont le résultat revient par le canal IPC de wry.
fn botguard_script() -> String {
    format!(
        "Promise.resolve(\n{}\n).then(r => window.ipc.postMessage(r.botguard_token))\
         .catch(e => window.ipc.postMessage(JSON.stringify({{error: String(e)}})));",
        include_str!("botguard.js")
    )
}

/// La page Messages, une fois la personne connectée, demande elle-même au téléphone de s'associer :
/// deux demandes et deux emojis, avec celle de RCSTalk. Sa première requête d'association reste donc
/// sans réponse. Si Google la renomme, la page redevient simplement comme avant.
/// La page du jeton, intacte puisqu'il atteste d'un navigateur normal, est juste masquée : elle
/// n'affiche que des données brutes.
const HOLD_PAIRING_JS: &str = r#"(() => {
  if (window !== window.top || location.hostname !== 'messages.google.com') return;
  if (location.pathname === '/web/config') {
    const hide = () => document.documentElement?.style.setProperty('visibility', 'hidden');
    hide();
    document.addEventListener('DOMContentLoaded', hide);
    return;
  }
  const pairing = url => String(url).includes('/SignInGaia');
  const xhr = XMLHttpRequest.prototype;
  const { open, send } = xhr;
  const { fetch } = window;
  const held = new WeakSet();
  xhr.open = function (method, url) {
    if (pairing(url)) held.add(this); else held.delete(this);
    return open.apply(this, arguments);
  };
  xhr.send = function () {
    if (!held.has(this)) return send.apply(this, arguments);
  };
  window.fetch = function (input) {
    return pairing(input?.url ?? input) ? new Promise(() => {}) : fetch.apply(window, arguments);
  };
})();"#;

/// Page sans programme, du même site : le jeton s'y fabrique, et la page Messages est déchargée.
const TOKEN_PAGE: &str = "https://messages.google.com/web/config";
/// Page du jeton toujours pas chargée : on l'y fabrique quand même, le script sait s'en passer.
const TOKEN_PAGE_WAIT: Duration = Duration::from_secs(10);

/// Délai maximal pour le jeton (le script abandonne lui-même à 25 s).
const BOTGUARD_WAIT: Duration = Duration::from_secs(40);

const IDENTITY_JS: &str = r#"JSON.stringify({
  user_agent: navigator.userAgent,
  sec_ch_ua: navigator.userAgentData
    ? navigator.userAgentData.brands.map(b => '"' + b.brand + '";v="' + b.version + '"').join(', ')
    : ''
})"#;

/// Dossier de WebView2, hors du dossier du programme (qui peut être protégé).
fn profile_dir() -> Option<std::path::PathBuf> {
    dirs::data_local_dir().map(|d| d.join("RCSTalk").join("WebView2"))
}

/// Oublie le compte Google connecté. Le navigateur peut mettre un instant à se fermer.
pub fn forget_profile() {
    let Some(dir) = profile_dir() else { return };
    for _ in 0..15 {
        if !dir.exists() || std::fs::remove_dir_all(&dir).is_ok() {
            return;
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    tracing::warn!("profil WebView2 non effacé");
}

/// Côté fils : ouvre la fenêtre (cachée si `renew`), attend les cookies, les écrit, quitte.
/// Sans `gst-plugins-good`, facultatif sous Arch, WebKitGTK plante dès qu'une page prépare un son. La
/// connexion s'en passe : la page est rechargée une fois sans lui. Autre plantage : on renonce.
#[cfg(target_os = "linux")]
fn reload_without_sound(webview: &wry::WebView) {
    use webkit2gtk::{
        SettingsExt, UserContentInjectedFrames, UserContentManagerExt, UserScript, UserScriptInjectionTime,
        WebProcessTerminationReason, WebViewExt,
    };
    use wry::WebViewExtUnix;
    // Les lecteurs existent toujours, mais ne chargent ni ne jouent rien.
    const SILENT: &str = "(() => {
        const media = HTMLMediaElement.prototype;
        for (const name of ['src', 'srcObject'])
            Object.defineProperty(media, name, { get() { return null; }, set() {}, configurable: true });
        media.load = () => {};
        media.play = () => Promise.resolve();
        window.Audio = function () { return document.createElement('audio'); };
    })();";
    let silent = std::cell::Cell::new(false);
    webview.webview().connect_web_process_terminated(move |view, why| {
        if why != WebProcessTerminationReason::Crashed {
            return;
        }
        if silent.replace(true) {
            std::process::exit(2);
        }
        if let Some(settings) = WebViewExt::settings(view) {
            settings.set_enable_webaudio(false);
        }
        if let Some(scripts) = view.user_content_manager() {
            let (frames, when) = (UserContentInjectedFrames::AllFrames, UserScriptInjectionTime::Start);
            scripts.add_script(&UserScript::new(SILENT, frames, when, &[], &[]));
        }
        view.reload();
    });
}

/// Codes de sortie : 0 réussi, 1 fenêtre fermée, 2 WebView2 absent, 3 connexion à refaire,
/// 4 page non chargée (renouvellement).
pub fn run_window(renew: bool) -> ! {
    use tao::event::{Event, StartCause, WindowEvent};
    use tao::event_loop::{ControlFlow, EventLoop};
    use tao::window::WindowBuilder;
    use wry::WebViewBuilder;

    crate::i18n::set_rust(&crate::settings::Settings::load().language);
    // X11 comme le reste de l'application (win_linux.rs), avant que GTK ne choisisse.
    // SAFETY : tout début du processus fils, aucun autre fil n'existe.
    #[cfg(target_os = "linux")]
    unsafe {
        std::env::set_var("GDK_BACKEND", "x11")
    };
    let event_loop = EventLoop::new();
    let window = WindowBuilder::new()
        .with_title(crate::i18n::tr("RCSTalk - sign in to Google"))
        .with_inner_size(tao::dpi::LogicalSize::new(480.0, 680.0))
        .with_visible(!renew)
        .build(&event_loop)
        .unwrap_or_else(|_| std::process::exit(2));
    let botguard: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let bg_slot = botguard.clone();
    // Fin du chargement de la page affichée, et site qu'elle dit être.
    let loaded: Arc<Mutex<Option<Instant>>> = Arc::new(Mutex::new(None));
    let loaded_slot = loaded.clone();
    let host: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let host_slot = host.clone();
    let token_page = Arc::new(AtomicBool::new(false));
    let token_page_slot = token_page.clone();
    // Compte déjà connecté un jour dans ce profil : on passe par la page de connexion, qui ne
    // renvoie vers Messages qu'avec des cookies valables. Ouverte directement, Messages pourrait
    // s'afficher un instant avec les cookies périmés.
    let known = profile_dir().is_some_and(|d| d.exists());
    let mut context = wry::WebContext::new(profile_dir());
    let builder = WebViewBuilder::new_with_web_context(&mut context)
        .with_url(if renew || known { RENEW_START } else { START })
        .with_initialization_script(HOLD_PAIRING_JS)
        .with_on_page_load_handler(move |event, url| {
            if url == TOKEN_PAGE && matches!(event, wry::PageLoadEvent::Finished) {
                token_page_slot.store(true, Ordering::Relaxed);
            }
            if let Ok(mut g) = loaded_slot.lock() {
                *g = matches!(event, wry::PageLoadEvent::Finished).then(Instant::now);
            }
            if let Ok(mut g) = host_slot.lock() {
                *g = None;
            }
        })
        .with_ipc_handler(move |req| {
            // Seule la page Messages peut rendre le jeton.
            if req.uri().host() != Some("messages.google.com") {
                return;
            }
            if let Ok(mut g) = bg_slot.lock() {
                *g = Some(req.body().clone());
            }
        });
    #[cfg(not(target_os = "linux"))]
    let webview = builder.build(&window);
    // Dans la mise en page GTK de la fenêtre, pour en suivre la taille : `build` y poserait une
    // sous-fenêtre X11 de taille fixe, qui reste blanche.
    #[cfg(target_os = "linux")]
    let webview = {
        use {tao::platform::unix::WindowExtUnix, wry::WebViewBuilderExtUnix};
        builder.build_gtk(window.default_vbox().unwrap_or_else(|| std::process::exit(2)))
    };
    let webview = webview.unwrap_or_else(|_| std::process::exit(2));
    #[cfg(target_os = "linux")]
    reload_without_sound(&webview);

    let mut webview = Some(webview);
    let started_at = Instant::now();
    let period = Duration::from_millis(1500);
    let mut first_seen: Option<Instant> = None;
    let mut token_page_opened: Option<Instant> = None;
    let mut botguard_started: Option<Instant> = None;
    let mut cookies_ready: Option<BTreeMap<String, String>> = None;
    let identity: Arc<Mutex<Option<Identity>>> = Arc::new(Mutex::new(None));

    // GTK attend un événement, sans tenir compte de l'heure demandée par `WaitUntil` : une page
    // immobile le laisserait dormir. On le réveille donc un peu plus souvent que `period`.
    #[cfg(target_os = "linux")]
    {
        let waker = event_loop.create_proxy();
        std::thread::spawn(move || {
            while waker.send_event(()).is_ok() {
                std::thread::sleep(Duration::from_millis(250));
            }
        });
    }

    // Échéance fixe : les événements de la fenêtre (souris, clavier) ne la repoussent pas.
    let mut next_tick = Instant::now() + period;
    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::WaitUntil(next_tick);
        match event {
            Event::NewEvents(StartCause::ResumeTimeReached { .. }) => {
                next_tick = Instant::now() + period;
                *control_flow = ControlFlow::WaitUntil(next_tick);
                let Some(view) = webview.as_ref() else { return };
                if identity.lock().map(|g| g.is_none()).unwrap_or(false) {
                    let slot = identity.clone();
                    let _ = view.evaluate_script_with_callback(IDENTITY_JS, move |r| {
                        // Le résultat est la chaîne JSON, elle-même encodée en JSON.
                        let parsed = serde_json::from_str::<String>(&r)
                            .ok()
                            .and_then(|s| serde_json::from_str::<Identity>(&s).ok());
                        if let (Some(id), Ok(mut g)) = (parsed, slot.lock()) {
                            *g = Some(id);
                        }
                    });
                }
                let slot = host.clone();
                let _ = view.evaluate_script_with_callback("location.hostname", move |r| {
                    if let Ok(mut g) = slot.lock() {
                        *g = serde_json::from_str::<String>(&r).ok();
                    }
                });
                let since_loaded = loaded.lock().ok().and_then(|g| *g).map(|at| at.elapsed());
                let shown = host.lock().ok().and_then(|g| g.clone());
                if renew {
                    let code = match renew_step(since_loaded, shown.as_deref(), started_at.elapsed()) {
                        RenewStep::Wait => return,
                        RenewStep::NotLoaded => EXIT_NOT_LOADED,
                        RenewStep::SignIn => 3,
                        RenewStep::ReadCookies => {
                            let cookies = read_cookies(view)
                                .filter(|m| m.contains_key("OSID") && m.contains_key("SAPISID"));
                            if let Some(cookies) = cookies {
                                let identity = identity.lock().ok().and_then(|g| g.clone());
                                finish(&mut webview, Ok(Login { cookies, identity, botguard: None }));
                            }
                            // Messages s'affiche : Google ne demande pas de se connecter. Les
                            // cookies peuvent encore arriver ; sinon, l'essai sera refait.
                            if started_at.elapsed() < RENEW_MAX {
                                return;
                            }
                            EXIT_NOT_LOADED
                        }
                    };
                    finish(&mut webview, Err(code));
                }
                // 1. Attendre la connexion (page Messages affichée, et cookies, dont OSID).
                if cookies_ready.is_none() {
                    if !login_done(since_loaded, shown.as_deref(), known) {
                        first_seen = None;
                        return;
                    }
                    let Some(map) = read_cookies(view).filter(|m| m.contains_key("SAPISID")) else { return };
                    let since = *first_seen.get_or_insert_with(Instant::now);
                    if !(map.contains_key("OSID") || since.elapsed() > OSID_GRACE) {
                        return;
                    }
                    cookies_ready = Some(map);
                }
                // 2. Fabriquer le jeton BotGuard, sur une page à part, juste avant de partir.
                let opened = *token_page_opened.get_or_insert_with(|| {
                    let _ = view.load_url(TOKEN_PAGE);
                    Instant::now()
                });
                if !token_page.load(Ordering::Relaxed) && opened.elapsed() < TOKEN_PAGE_WAIT {
                    return;
                }
                let started = *botguard_started.get_or_insert_with(|| {
                    let _ = view.evaluate_script(&botguard_script());
                    Instant::now()
                });
                let token = botguard.lock().ok().and_then(|g| g.clone());
                if token.is_some() || started.elapsed() > BOTGUARD_WAIT {
                    // Relire les cookies : la page a pu les renouveler entre-temps.
                    let map = read_cookies(view)
                        .or_else(|| cookies_ready.clone())
                        .unwrap_or_default();
                    let login = Login {
                        cookies: map,
                        identity: identity.lock().ok().and_then(|g| g.clone()),
                        botguard: token,
                    };
                    window.set_visible(false);
                    finish(&mut webview, Ok(login));
                }
            }
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => std::process::exit(1),
            _ => {}
        }
    })
}

/// Cookies de Messages, s'il y a un compte connecté.
fn read_cookies(view: &wry::WebView) -> Option<BTreeMap<String, String>> {
    let map: BTreeMap<String, String> = view
        .cookies_for_url(COOKIE_URL)
        .ok()?
        .iter()
        .map(|c| (c.name().to_string(), c.value().to_string()))
        .collect();
    map.contains_key("SID").then_some(map)
}

/// Fin du fils : écrit le résultat (ou rend le code de sortie de l'échec), puis ferme le navigateur et lui laisse le temps
/// d'enregistrer son profil (un arrêt brutal perdrait les derniers cookies).
fn finish(webview: &mut Option<wry::WebView>, login: Result<Login, i32>) -> ! {
    if let Ok(l) = &login {
        let json = serde_json::to_string(l).unwrap_or_default();
        let mut out = std::io::stdout().lock();
        #[cfg(target_os = "linux")]
        let json = format!("\n{json}\n");
        let _ = out.write_all(json.as_bytes());
        let _ = out.flush();
    }
    drop(webview.take());
    std::thread::sleep(Duration::from_secs(2));
    std::process::exit(login.err().unwrap_or(0))
}

/// La réponse du fils, seule sur sa ligne sous Linux : les bibliothèques du bureau (GTK, pilote
/// graphique, méthode de saisie) écrivent parfois elles aussi sur sa sortie.
fn answer(stdout: &[u8]) -> &[u8] {
    if cfg!(windows) {
        return stdout;
    }
    stdout.split(|&b| b == b'\n').rfind(|l| l.starts_with(b"{\"cookies\":")).unwrap_or_default()
}

/// Cookies renouvelés sans rien demander.
pub async fn google_renew() -> Result<Login, RenewError> {
    let failed = |e: std::io::Error| RenewError::Failed(e.to_string());
    let exe = std::env::current_exe().map_err(failed)?;
    let child = tokio::process::Command::new(exe)
        .arg(ARG_RENEW)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .output();
    let out = tokio::time::timeout(RENEW_MAX + Duration::from_secs(20), child)
        .await
        .map_err(|_| RenewError::Failed("timed out".into()))?
        .map_err(failed)?;
    match out.status.code() {
        Some(0) => serde_json::from_slice(answer(&out.stdout)).map_err(|_| RenewError::Failed("unreadable response".into())),
        Some(3) => Err(RenewError::SignIn),
        Some(EXIT_NOT_LOADED) => Err(RenewError::Failed("Google page not loaded".into())),
        c => Err(RenewError::Failed(format!("exit code {c:?}"))),
    }
}

/// Côté application : lance la fenêtre de connexion et rend cookies et identité.
pub async fn google_login() -> Result<Login, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let out = tokio::process::Command::new(exe)
        .arg(ARG)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|e| crate::i18n::trf("could not open the sign-in window: {}", &[&e]))?;
    match out.status.code() {
        Some(0) => {}
        Some(1) => return Err(crate::i18n::tr("Google sign-in cancelled.").into()),
        _ => return Err(crate::i18n::trf("could not open the sign-in window: {}", &[&if cfg!(windows) { "WebView2" } else { "WebKitGTK" }])),
    }
    serde_json::from_slice(answer(&out.stdout))
        .map_err(|_| crate::i18n::tr("unreadable response from the sign-in window.").into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reponse_du_fils() {
        let login = Login { cookies: BTreeMap::from([("SID".into(), "x\ny".into())]), identity: None, botguard: None };
        let json = serde_json::to_string(&login).unwrap();
        let out = if cfg!(windows) { json } else { format!("libva info\n{json}\nfin") };
        assert_eq!(serde_json::from_slice::<Login>(answer(out.as_bytes())).unwrap().cookies, login.cookies);
    }

    #[test]
    fn connexion_terminee() {
        let s = Duration::from_secs;
        // Mot de passe demandé alors que le profil garde d'anciens cookies : on attend.
        assert!(!login_done(Some(s(60)), Some("accounts.google.com"), true));
        assert!(!login_done(None, Some("messages.google.com"), false));
        assert!(!login_done(Some(s(5)), None, true));
        assert!(!login_done(Some(s(1)), Some("messages.google.com"), true));
        assert!(login_done(Some(s(4)), Some("messages.google.com"), true));
        assert!(login_done(Some(s(0)), Some("messages.google.com"), false));
    }

    #[test]
    fn etapes_du_renouvellement() {
        let s = Duration::from_secs;
        let messages = Some("messages.google.com");
        let accounts = Some("accounts.google.com");
        // Page d'erreur du navigateur (réseau absent) : jamais une demande de connexion.
        assert_eq!(renew_step(Some(s(13)), Some("chromewebdata"), s(14)), RenewStep::NotLoaded);
        assert_eq!(renew_step(Some(s(13)), None, s(14)), RenewStep::NotLoaded);
        assert_eq!(renew_step(Some(s(13)), accounts, s(14)), RenewStep::SignIn);
        // Passage normal par la connexion Google, puis Messages.
        assert_eq!(renew_step(Some(s(2)), accounts, s(3)), RenewStep::Wait);
        assert_eq!(renew_step(Some(s(2)), messages, s(5)), RenewStep::Wait);
        assert_eq!(renew_step(Some(s(6)), messages, s(9)), RenewStep::ReadCookies);
        // Chargement sans fin, ou PC mis en veille pendant l'essai.
        assert_eq!(renew_step(None, None, s(30)), RenewStep::Wait);
        assert_eq!(renew_step(None, None, s(3600)), RenewStep::NotLoaded);
    }
}
