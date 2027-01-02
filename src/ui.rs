//! Côté interface : état tenu dans le fil de l'interface, conversations (dans la fenêtre
//! principale ou dans leur propre fenêtre), alerte, icône près de l'horloge, paramètres.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{Local, TimeZone};
use gmessages_proto::{
    Contact, Conversation, ConversationOp, ConversationStatus, ConversationType, Cursor, Dimensions, Folder, Media, MediaAvailability, Message, MessagePart,
    MessageStatus, OutgoingMessage, PartContent, ReactionOp, Timestamp,
};
use slint::{ComponentHandle, Image, Model, ModelRc, PhysicalPosition, PhysicalSize, VecModel};
use tokio::sync::mpsc::UnboundedSender;
use tray_icon::menu::MenuEvent;
use tray_icon::{MouseButton, MouseButtonState, TrayIconEvent};

use crate::backend::{self, Busy, Cmd, Pasted, Source};
use crate::settings::{DND_FOREVER, Geometry, PinnedChat, Settings};
use crate::tray::{self, Tray};
use crate::{media, updates, win};
use crate::{AlertWindow, ChatWindow, ContactItem, ConvItem, MainWindow, MediaItem, MsgItem, Prefs, ReactionItem, SettingsWindow, Takeover};

pub mod demo;

/// « écrit… » disparaît au bout de ce délai si la fin de frappe n'arrive pas.
const TYPING_TIMEOUT: Duration = Duration::from_secs(15);
/// Nombre de conversations récentes dans le menu de l'icône.
const TRAY_RECENT: usize = 6;
/// Conversations dont les derniers messages restent en mémoire (texte seulement).
const MSG_CACHE_MAX: usize = 40;
/// Messages gardés en mémoire par conversation, au plus (les plus récents).
const MSG_CACHE_PER_CONV: usize = 100;

/// Au-delà de cet âge, un message reçu déjà connu ne refait pas d'alerte : le téléphone le
/// renvoie en entier quand il change (une réaction, par exemple).
const KNOWN_QUIET_MICROS: i64 = 2 * 60 * 1_000_000;

/// Durée pendant laquelle le message cité, montré d'un clic, reste entouré.
const SHOW_QUOTED: Duration = Duration::from_millis(1500);

/// Pages de messages plus anciens chargées au plus par « Chercher plus loin » (50 chacune).
const SEARCH_PAGES_MAX: u8 = 20;

/// Recherche ouverte dans une conversation.
struct Search {
    /// Texte cherché, en minuscules sans accents (vide : rien de marqué).
    query: String,
    /// Résultat montré (identifiant du message).
    cur: Option<String>,
    /// En train de remonter dans les messages plus anciens, page par page.
    seeking: bool,
    pages: u8,
    /// Nombre de résultats quand la remontée a commencé.
    before: usize,
}

/// Derniers messages d'une conversation, gardés en mémoire : elle se rouvre aussitôt, puis
/// le téléphone met la vue à jour.
struct CachedPage {
    msgs: Vec<Message>,
    /// Curseur des messages plus anciens que cette page.
    older: Option<Cursor>,
}

/// Vignette d'une image : celle du côté réseau (taille d'affichage normale × échelle de
/// l'écran) et, si la vue est plus étroite, sa copie réduite (avec lissage).
struct Thumb {
    src: slint::SharedPixelBuffer<slint::Rgba8Pixel>,
    /// Taille d'affichage normale, en points.
    w: f32,
    h: f32,
    /// Dernière image donnée à l'interface et sa largeur en points.
    shown: Option<(f32, Image)>,
}

impl Thumb {
    /// Image, largeur et hauteur (points) pour une vue où l'image tient en `max` de large.
    fn fit(&mut self, max: f32) -> (Image, f32, f32) {
        let target = self.w.min(max).max(16.0);
        let h = self.h * target / self.w;
        if let Some((w, img)) = &self.shown {
            if (w - target).abs() < 0.5 {
                return (img.clone(), target, h);
            }
        }
        let img = if target >= self.w - 0.5 {
            Image::from_rgba8(self.src.clone())
        } else {
            let k = target / self.w;
            let pw = ((self.src.width() as f32 * k).round() as u32).max(1);
            let ph = ((self.src.height() as f32 * k).round() as u32).max(1);
            match image::ImageBuffer::<image::Rgba<u8>, &[u8]>::from_raw(self.src.width(), self.src.height(), self.src.as_bytes()) {
                Some(src) => {
                    let small = image::imageops::resize(&src, pw, ph, image::imageops::FilterType::Triangle);
                    Image::from_rgba8(slint::SharedPixelBuffer::clone_from_slice(small.as_raw(), pw, ph))
                }
                None => Image::from_rgba8(self.src.clone()),
            }
        };
        self.shown = Some((target, img.clone()));
        (img, target, h)
    }
}

/// Pièces jointes d'un message : ce qu'en dit le téléphone, et leurs lignes à l'écran, qui
/// changent sur place (une image qui arrive ne refait pas les autres).
struct Attached {
    media: Vec<Media>,
    rows: Rc<VecModel<MediaItem>>,
}

/// Repère d'une pièce jointe pour l'interface et le côté réseau : message et rang.
fn media_key(msg_id: &str, n: usize) -> String {
    format!("{msg_id}#{n}")
}

fn split_media_key(key: &str) -> Option<(&str, usize)> {
    let (id, n) = key.rsplit_once('#')?;
    Some((id, n.parse().ok()?))
}

/// Début du repère d'une bulle qui n'existe que dans RCSTalk (les identifiants du téléphone
/// sont des nombres).
const LOCAL: &str = "local:";

fn is_local(id: &str) -> bool {
    id.starts_with(LOCAL)
}

/// Le téléphone a pris le message, mais ne l'a pas renvoyé : au bout de ce délai, la bulle
/// provisoire s'en va et la conversation est relue.
const ECHO_MAX: Duration = Duration::from_secs(30);
/// Pareil pour un fichier, que le téléphone télécharge avant de l'envoyer.
const ECHO_MAX_FILE: Duration = Duration::from_secs(180);

/// Contenu d'un message envoyé d'ici.
enum Body {
    Text(String),
    /// Un fichier : d'où il vient, et ce qu'en montre sa bulle.
    File(Source, Media),
}

impl Body {
    fn file(source: Source) -> Body {
        let shown = match &source {
            Source::Path(p) => Media {
                file_name: media::file_name(p),
                mime: media::mime_for_path(p).into(),
                size: std::fs::metadata(p).map_or(0, |m| m.len() as i64),
                ..Media::default()
            },
            Source::Pasted(i) => Media {
                file_name: media::PASTED_NAME.into(),
                mime: "image/png".into(),
                dimensions: Some(Dimensions { width: i.width as i64, height: i.height as i64 }),
                ..Media::default()
            },
            Source::Phone(m) => (**m).clone(),
        };
        Body::File(source, shown)
    }
}

/// Message envoyé d'ici, montré tout de suite (« Envoi… »). Sa bulle laisse la place au message
/// du téléphone dès qu'il arrive ; en cas d'échec, elle reste, avec « Réessayer ».
struct Outgoing {
    /// Donné au téléphone, qui le rend avec le message enregistré.
    tmp_id: String,
    conv: Conversation,
    body: Body,
    reply_to: Option<String>,
    at: Timestamp,
    /// Le téléphone l'a pris.
    accepted: bool,
    /// Pas parti : pourquoi.
    failed: Option<String>,
    /// Refusé pour de bon, et non resté sans réponse.
    refused: bool,
}

impl Outgoing {
    fn row_id(&self) -> String {
        format!("{LOCAL}{}", self.tmp_id)
    }
    /// Bulle provisoire.
    fn message(&self) -> Message {
        let content = match &self.body {
            Body::Text(t) => PartContent::Text(t.clone()),
            Body::File(_, m) => PartContent::Media(m.clone()),
        };
        Message {
            id: self.row_id(),
            conversation_id: self.conv.id.clone(),
            sender_id: self.conv.our_participant_id.clone(),
            timestamp: self.at,
            status: if self.failed.is_some() { MessageStatus::FAILED } else { MessageStatus::SENDING },
            status_error: self.failed.clone().unwrap_or_default(),
            parts: vec![MessagePart { part_id: None, content }],
            tmp_id: Some(self.tmp_id.clone()),
            reply_to: self.reply_to.clone(),
            ..Message::default()
        }
    }
    /// `m` est ce message, enregistré par le téléphone. Sans identifiant d'envoi : même texte (ou
    /// même fichier), même conversation, pas plus ancien (à l'écart des horloges près).
    fn is(&self, m: &Message) -> bool {
        match &m.tmp_id {
            Some(t) => *t == self.tmp_id,
            None => {
                self.accepted
                    && m.is_ours()
                    && m.conversation_id == self.conv.id
                    && m.timestamp.as_micros() > self.at.as_micros() - 2 * 60 * 1_000_000
                    && match &self.body {
                        Body::Text(t) => clean_text(&m.text()) == clean_text(t),
                        Body::File(_, f) => m.media().any(|(_, x)| {
                            (f.size > 0 && x.size == f.size) || (!f.file_name.is_empty() && x.file_name == f.file_name)
                        }),
                    }
            }
        }
    }
}

/// À envoyer, en attente de confirmation sous la conversation.
enum Pending {
    /// Image collée.
    Image(Arc<Pasted>),
    /// Fichiers déposés sur la fenêtre.
    Files(Vec<PathBuf>),
}

/// Ce qui attendait dans une conversation dont la vue se ferme, avec son brouillon : fichiers à
/// confirmer et message auquel on répondait (identifiant, auteur, texte).
#[derive(Default)]
struct Aside {
    pending: Option<Pending>,
    reply: Option<(slint::SharedString, slint::SharedString, slint::SharedString)>,
}

/// Où s'affiche une conversation ouverte.
enum View {
    /// Dans sa propre fenêtre.
    Window(ChatWindow),
    /// À la place de la liste, dans la fenêtre principale.
    Main,
}

struct Chat {
    view: View,
    /// Copie à jour de la conversation (elle peut quitter la liste, archivée par exemple).
    conv: Conversation,
    model: Rc<VecModel<MsgItem>>,
    /// (horodatage, id) de chaque ligne du modèle, dans l'ordre.
    keys: Vec<(i64, String)>,
    /// Curseur des messages plus anciens ; `None` : début de l'historique atteint.
    older: Option<Cursor>,
    loading_older: bool,
    /// La première page est arrivée (les suivantes, après reconnexion, gardent le curseur).
    loaded: bool,
    /// Rempli depuis la mémoire : la réponse du téléphone n'applique que ce qui a changé
    /// (tout reconstruire faisait sauter la vue).
    from_cache: bool,
    /// Heure de la dernière ligne quand la page a été demandée (voir `gone`).
    asked: i64,
    /// Libération d'une fenêtre de conversation fermée depuis un moment.
    release_timer: slint::Timer,
    /// Pièces jointes de chaque message.
    media: HashMap<String, Attached>,
    /// Vignettes chargées, par pièce jointe ([`media_key`]), avec leur taille en points.
    images: HashMap<String, Thumb>,
    /// Largeur maximale d'une image dans la vue (points), donnée par l'interface.
    img_max: f32,
    /// Vignette demandée, par pièce jointe : empreinte (média, aperçu) de la demande. Si elle
    /// change (MMS enfin reçu par le téléphone), la vignette est redemandée.
    requested: HashMap<String, String>,
    pending: Option<Pending>,
    /// Messages en échec déjà renvoyés : plus de « Réessayer » dessous.
    retried: HashSet<String>,
    search: Option<Search>,
}

impl Chat {
    fn new(view: View, conv: Conversation, model: Rc<VecModel<MsgItem>>) -> Chat {
        Chat {
            view,
            conv,
            model,
            keys: Vec::new(),
            older: None,
            loading_older: false,
            loaded: false,
            from_cache: false,
            asked: i64::MIN,
            release_timer: slint::Timer::default(),
            media: HashMap::new(),
            images: HashMap::new(),
            img_max: f32::INFINITY,
            requested: HashMap::new(),
            pending: None,
            retried: HashSet::new(),
            search: None,
        }
    }
    /// Dernier message que le téléphone connaît (pas une bulle provisoire).
    fn last_id(&self) -> Option<&String> {
        self.keys.iter().rev().map(|(_, id)| id).find(|id| !is_local(id))
    }
    fn remove_row(&mut self, id: &str) {
        if let Some(i) = self.keys.iter().position(|(_, k)| k == id) {
            self.keys.remove(i);
            self.model.remove(i);
            label_rows(self, i.saturating_sub(1)..i + 1);
        }
        self.forget_media(id, 0);
        if is_local(id) {
            return;
        }
        // Réponses qui le citent : plus rien à montrer ni à rejoindre.
        for i in 0..self.model.row_count() {
            if let Some(mut r) = self.model.row_data(i)
                && r.quote_id == id
            {
                r.quote_loaded = false;
                r.quote_author = Default::default();
                r.quote = crate::i18n::tr("Message deleted").into();
                self.model.set_row_data(i, r);
            }
        }
    }
    /// La première page va être redemandée : ce qui suit la dernière ligne sera plus récent.
    fn page_asked(&mut self) {
        self.asked = self.keys.iter().rev().find(|k| !is_local(&k.1)).map_or(i64::MIN, |k| k.0);
    }
    /// Pièce jointe désignée par son repère.
    fn media_at(&self, key: &str) -> Option<&Media> {
        let (id, n) = split_media_key(key)?;
        self.media.get(id)?.media.get(n)
    }
    /// Oublie les pièces jointes d'un message à partir du rang `from` (0 : toutes).
    fn forget_media(&mut self, id: &str, from: usize) {
        let Some(a) = self.media.get_mut(id) else { return };
        for n in from..a.media.len() {
            let key = media_key(id, n);
            self.images.remove(&key);
            self.requested.remove(&key);
        }
        a.media.truncate(from);
        if from == 0 {
            self.media.remove(id);
        }
    }
    fn set_search_status(&self, main: &MainWindow, status: &str, can_older: bool) {
        match &self.view {
            View::Window(w) => {
                w.set_search_status(status.into());
                w.set_search_can_older(can_older);
            }
            View::Main => {
                main.set_chat_search_status(status.into());
                main.set_chat_search_can_older(can_older);
            }
        }
    }
    /// Retire « Supprimer ce message ? ». Faux : la question n'était pas posée.
    fn stop_deleting(&self, main: &MainWindow) -> bool {
        match &self.view {
            View::Window(w) if !w.get_deleting().is_empty() => w.set_deleting("".into()),
            View::Main if !main.get_chat_deleting().is_empty() => main.set_chat_deleting("".into()),
            _ => return false,
        }
        true
    }
    fn searching(&self, main: &MainWindow) -> bool {
        match &self.view {
            View::Window(w) => w.get_searching(),
            View::Main => main.get_chat_searching(),
        }
    }
    fn hide_search(&self, main: &MainWindow) {
        match &self.view {
            View::Window(w) => {
                w.set_searching(false);
                w.set_search_text("".into());
            }
            View::Main => {
                main.set_chat_searching(false);
                main.set_chat_search_text("".into());
            }
        }
    }
    /// Lignes qui contiennent la recherche (indices dans le modèle, de la plus ancienne à
    /// la plus récente).
    fn search_hits(&self) -> Vec<usize> {
        self.model.iter().enumerate().filter(|(_, r)| r.hit).map(|(i, _)| i).collect()
    }
    /// Marque les lignes qui contiennent la recherche et le résultat montré.
    fn apply_search(&mut self) {
        let (query, cur) = match &self.search {
            Some(s) => (s.query.clone(), s.cur.clone()),
            None => (String::new(), None),
        };
        for i in 0..self.model.row_count() {
            let Some(mut row) = self.model.row_data(i) else { continue };
            let hit = !query.is_empty() && fold(&row.text).contains(&query);
            let current = hit && cur.as_deref() == Some(row.id.as_str());
            if row.hit != hit || row.current != current {
                row.hit = hit;
                row.current = current;
                self.model.set_row_data(i, row);
            }
        }
    }
    /// Change le résultat montré, sans rechercher à nouveau : seules les lignes de l'ancien
    /// et du nouveau changent.
    fn show_hit(&mut self, id: Option<String>) {
        for i in 0..self.model.row_count() {
            let Some(mut row) = self.model.row_data(i) else { continue };
            let current = row.hit && id.as_deref() == Some(row.id.as_str());
            if row.current != current {
                row.current = current;
                self.model.set_row_data(i, row);
            }
        }
        if let Some(s) = self.search.as_mut() {
            s.cur = id;
        }
    }
    /// « 2 sur 5 », « Aucun résultat »… et le bouton pour remonter plus loin.
    fn show_search_status(&self, main: &MainWindow) {
        let Some(s) = &self.search else {
            self.set_search_status(main, "", false);
            return;
        };
        if s.query.is_empty() {
            self.set_search_status(main, "", false);
            return;
        }
        if s.seeking {
            self.set_search_status(main, crate::i18n::tr("Searching older messages…"), false);
            return;
        }
        let hits = self.search_hits();
        let pos = s.cur.as_ref().and_then(|c| hits.iter().position(|&i| self.model.row_data(i).is_some_and(|r| r.id == c.as_str())));
        let more = self.older.is_some();
        let (status, can_older) = match (hits.len(), pos) {
            (0, _) if more => (crate::i18n::tr("No match in the loaded messages").to_string(), true),
            (0, _) => (crate::i18n::tr("No match").to_string(), false),
            // Compté depuis le plus récent : « 1 sur 5 » est le dernier message trouvé.
            (n, Some(p)) => (crate::i18n::trf("{} of {}", &[&(n - p), &n]), more && p == 0),
            (n, None) => (crate::i18n::trf("{} matches", &[&n]), false),
        };
        self.set_search_status(main, &status, can_older);
    }
    /// Image collée (son aperçu) ou fichiers déposés, en attente (`None` : plus rien).
    fn set_pending_view(&self, main: &MainWindow, v: Option<(Option<Image>, String)>) {
        let (has, img, label) = match v {
            Some((i, l)) => (true, i, l),
            None => (false, None, String::new()),
        };
        let file = img.is_none();
        let img = img.unwrap_or_default();
        match &self.view {
            View::Window(w) => {
                w.set_pending_file(file);
                w.set_pending_image(img);
                w.set_pending_label(label.into());
                w.set_has_pending(has);
            }
            View::Main => {
                main.set_chat_pending_file(file);
                main.set_chat_pending_image(img);
                main.set_chat_pending_label(label.into());
                main.set_chat_has_pending(has);
            }
        }
    }
    fn set_info(&self, main: &MainWindow, v: &str) {
        match &self.view {
            View::Window(w) => w.set_info(v.into()),
            View::Main => main.set_chat_info(v.into()),
        }
    }
    /// Fichiers tenus au-dessus de la fenêtre.
    fn set_drop_hint(&self, main: &MainWindow, v: bool) {
        match &self.view {
            View::Window(w) => w.set_drop_hint(v),
            View::Main => main.set_chat_drop_hint(v),
        }
    }
    /// Message auquel on répond, montré au-dessus du champ (`None` : aucun).
    fn set_reply(&self, main: &MainWindow, to: Option<&MsgItem>) {
        let (id, author, text) = match to {
            Some(o) => {
                let (author, text) = quoted(o, &self.conv);
                (o.id.clone(), author, text)
            }
            None => Default::default(),
        };
        self.set_reply_to(main, id, author, text);
    }
    fn set_reply_to(&self, main: &MainWindow, id: slint::SharedString, author: slint::SharedString, text: slint::SharedString) {
        match &self.view {
            View::Window(w) => {
                w.set_reply_author(author);
                w.set_reply_text(text);
                w.set_reply_id(id);
            }
            View::Main => {
                main.set_chat_reply_author(author);
                main.set_chat_reply_text(text);
                main.set_chat_reply_id(id);
            }
        }
    }
    fn reply_id(&self, main: &MainWindow) -> Option<String> {
        let id = match &self.view {
            View::Window(w) => w.get_reply_id(),
            View::Main => main.get_chat_reply_id(),
        };
        (!id.is_empty()).then(|| id.to_string())
    }
    fn reply(&self, main: &MainWindow) -> Option<(slint::SharedString, slint::SharedString, slint::SharedString)> {
        let (id, author, text) = match &self.view {
            View::Window(w) => (w.get_reply_id(), w.get_reply_author(), w.get_reply_text()),
            View::Main => (main.get_chat_reply_id(), main.get_chat_reply_author(), main.get_chat_reply_text()),
        };
        (!id.is_empty()).then_some((id, author, text))
    }
    /// Montre les fichiers à confirmer.
    fn show_pending(&self, main: &MainWindow) {
        let view = self.pending.as_ref().map(|p| match p {
            Pending::Image(i) => (
                Some(media::preview(i.width, i.height, &i.rgba)),
                crate::i18n::trf("Pasted image · {} × {}", &[&i.width, &i.height]),
            ),
            Pending::Files(f) => (None, media::files_label(f)),
        });
        self.set_pending_view(main, view);
    }
    /// Rend le champ actif.
    fn focus_input(&self, main: &MainWindow) {
        match &self.view {
            View::Window(w) => w.set_focus_tick(w.get_focus_tick().wrapping_add(1)),
            View::Main => main.set_chat_focus_tick(main.get_chat_focus_tick().wrapping_add(1)),
        }
    }
    /// Nouveau message arrivé pendant la lecture des précédents : point sur le bouton « ↓ »
    /// (l'interface l'efface dès que la vue est en bas).
    fn set_unseen(&self, main: &MainWindow) {
        match &self.view {
            View::Window(w) => w.set_unseen(true),
            View::Main => main.set_chat_unseen(true),
        }
    }
    /// Fenêtre parente des boîtes Ouvrir / Enregistrer sous (0 : aucune).
    fn parent(&self, main: &MainWindow) -> isize {
        win::hwnd(self.window(main)).map_or(0, |h| h as isize)
    }
    /// Affiche ou non « Charger plus » selon le curseur et la demande en cours.
    fn show_older(&self, main: &MainWindow) {
        let (has, loading) = (self.older.is_some(), self.loading_older);
        match &self.view {
            View::Window(w) => {
                w.set_has_older(has);
                w.set_loading_older(loading);
            }
            View::Main => {
                main.set_chat_has_older(has);
                main.set_chat_loading_older(loading);
            }
        }
    }
    /// Messages anciens ajoutés en haut : la vue garde sous les yeux ce qu'on lisait.
    fn keep_position_later(&self, main: &MainWindow) {
        match &self.view {
            View::Window(w) => {
                let weak = w.as_weak();
                slint::Timer::single_shot(Duration::from_millis(40), move || {
                    if let Some(w) = weak.upgrade() {
                        w.set_older_tick(w.get_older_tick().wrapping_add(1));
                    }
                });
            }
            View::Main => {
                let (weak, id) = (main.as_weak(), self.conv.id.clone());
                slint::Timer::single_shot(Duration::from_millis(40), move || {
                    if let Some(m) = weak.upgrade()
                        && still_inline(&id)
                    {
                        m.set_chat_older_tick(m.get_chat_older_tick().wrapping_add(1));
                    }
                });
            }
        }
    }
    fn set_name(&self, main: &MainWindow, v: &str) {
        match &self.view {
            View::Window(w) => w.set_name(v.into()),
            View::Main => main.set_chat_name(v.into()),
        }
    }
    fn set_read_only(&self, main: &MainWindow, v: bool) {
        match &self.view {
            View::Window(w) => w.set_read_only(v),
            View::Main => main.set_chat_read_only(v),
        }
    }
    fn set_typing(&self, main: &MainWindow, v: bool) {
        match &self.view {
            View::Window(w) => w.set_typing(v),
            View::Main => main.set_chat_typing(v),
        }
    }
    fn set_error(&self, main: &MainWindow, v: &str) {
        match &self.view {
            View::Window(w) => w.set_error(v.into()),
            View::Main => main.set_chat_error(v.into()),
        }
    }
    fn set_draft(&self, main: &MainWindow, v: &str) {
        match &self.view {
            View::Window(w) => w.set_draft(v.into()),
            View::Main => main.set_chat_draft(v.into()),
        }
    }
    fn draft(&self, main: &MainWindow) -> String {
        match &self.view {
            View::Window(w) => w.get_draft().into(),
            View::Main => main.get_chat_draft().into(),
        }
    }
    fn window<'a>(&'a self, main: &'a MainWindow) -> &'a slint::Window {
        match &self.view {
            View::Window(w) => w.window(),
            View::Main => main.window(),
        }
    }
    /// À l'écran (ni cachée ni réduite, ni recouverte par la liste) : on peut marquer comme lu.
    fn shown(&self, main: &MainWindow) -> bool {
        let w = self.window(main);
        let on_screen = w.is_visible() && !w.is_minimized();
        match self.view {
            View::Window(_) => on_screen,
            View::Main => on_screen && main.get_view() == "chat",
        }
    }
    /// La personne regarde cette conversation : pas d'alerte.
    fn looked_at(&self, main: &MainWindow) -> bool {
        self.shown(main) && win::is_foreground(self.window(main))
    }
}

/// Où en est la nouvelle version annoncée.
#[derive(Clone, Copy, PartialEq)]
enum UpdateStep {
    Offered,
    /// Pourcentage téléchargé.
    Downloading(i32),
    /// Téléchargée ; un message commencé ou un envoi a retardé le redémarrage.
    Ready,
    Failed,
}

pub struct State {
    main: MainWindow,
    cmd: UnboundedSender<Cmd>,
    settings: Settings,
    convs: Vec<Conversation>,
    conv_model: Rc<VecModel<ConvItem>>,
    /// Codes à usage unique reçus depuis moins de `LIST_CODE_FOR`, trouvés dans le message
    /// entier : conversation → (message, code, heure de réception en µs).
    list_codes: HashMap<String, (String, String, i64)>,
    /// Retire de la liste le bouton du code le plus ancien ; armée seulement s'il y en a un.
    code_timer: slint::Timer,
    /// Heure fixe du mode démonstration (µs), pour des captures toujours pareilles.
    clock: Option<i64>,
    /// Texte à transférer : la prochaine conversation choisie dans la liste le reçoit.
    forward: Option<String>,
    filter: String,
    typing: HashMap<String, Instant>,
    chats: HashMap<String, Chat>,
    /// Messages envoyés d'ici que le téléphone n'a pas encore renvoyés, ou pas partis. Ils
    /// survivent à la fermeture de leur conversation.
    outbox: Vec<Outgoing>,
    /// Ce qui accompagne le brouillon des conversations fermées.
    aside: HashMap<String, Aside>,
    /// Demande de « Nouvelle conversation » dont la personne attend la réponse, et numéro de la
    /// dernière demande.
    opening: Option<u64>,
    last_opening: u64,
    /// Conversations montrées lues avant que le téléphone le confirme (message demandé).
    read_ahead: HashMap<String, String>,
    /// Échecs d'envoi que leur alerte n'a pas encore dits (voir `tell_unsent`).
    unsent: Vec<(Conversation, String)>,
    /// Celui que dit l'alerte à l'écran : remplacée par une autre, elle reviendra.
    alert_unsent: Option<(Conversation, String)>,
    /// Ce qui ne va pas dans la connexion (vide : rien), montré en bas de la liste et de chaque
    /// fenêtre de conversation.
    link: String,
    /// Autre information en bas de la liste (chargement…), quand la connexion va bien.
    footer: String,
    /// Question posée en bas de la liste, avant de supprimer ou de bloquer une conversation.
    ask: Option<(Conversation, ConversationOp)>,
    /// Conversation archivée à l'instant, que « Annuler » remet dans la liste.
    undo: Option<Conversation>,
    /// Fin d'affichage du résultat, en bas de la liste.
    note_timer: slint::Timer,
    /// Conversation affichée dans la fenêtre principale.
    inline: Option<String>,
    /// Brouillons des conversations quittées par « Retour ».
    drafts: HashMap<String, String>,
    contacts: Option<Vec<Contact>>,
    contacts_requested: bool,
    /// Connecté au téléphone (la liste peut s'afficher avant, depuis la copie).
    connected: bool,
    /// Conversations reçues en direct depuis la connexion.
    live: HashSet<String>,
    /// Dernier message marqué lu par conversation (évite de le redemander).
    read_sent: HashMap<String, String>,
    /// Dernière fois que la fenêtre principale était au premier plan.
    main_fg_at: Option<Instant>,
    /// Toutes les pages de contacts sont arrivées.
    contacts_done: bool,
    contact_model: Rc<VecModel<ContactItem>>,
    settings_win: Option<SettingsWindow>,
    tray: Option<Tray>,
    alert: Option<AlertWindow>,
    alert_conv: Option<String>,
    /// Message montré par l'alerte (pour le marquer lu quand on en copie le code).
    alert_msg: Option<String>,
    /// Messages qui ont déjà déclenché une alerte.
    notified: HashSet<String>,
    /// « écrit… » : relevé toutes les 5 s, seulement tant que quelqu'un écrit.
    typing_timer: slint::Timer,
    /// Fin d'affichage de l'alerte.
    alert_timer: slint::Timer,
    /// Fin de « Ne pas déranger » ; armée seulement s'il en a une.
    dnd_timer: slint::Timer,
    /// Messages est ouvert dans un autre navigateur : le téléphone n'envoie plus rien ici.
    elsewhere: bool,
    /// Fenêtre au premier plan au dernier changement (poignée Windows).
    last_foreground: isize,
    /// Version plus récente publiée sur GitHub.
    update: Option<String>,
    update_step: UpdateStep,
    /// « Vérifier maintenant » : "", "checking", "current" ou "failed".
    update_check: &'static str,
    /// Conversations épinglées ouvertes à la fermeture précédente : rouvertes dès que la
    /// liste les connaît.
    reopen: Vec<String>,
    /// Derniers messages par conversation (ouvertes ou chargées à l'avance), et leur ordre
    /// d'usage, le plus récent à la fin.
    msg_cache: HashMap<String, CachedPage>,
    cache_order: VecDeque<String>,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    STATE.with(|s| s.borrow_mut().as_mut().map(f))
}

/// Pareil, sans rien faire si l'état est déjà emprunté.
fn try_with<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    STATE.with(|s| s.try_borrow_mut().ok()?.as_mut().map(f))
}

/// Exécute `f` dans le fil de l'interface (appelé depuis le côté réseau).
pub fn post(f: impl FnOnce(&mut State) + Send + 'static) {
    let _ = slint::invoke_from_event_loop(move || {
        with(f);
    });
}

/// `updated` : premier lancement après une mise à jour, la fenêtre se montre.
/// Emojis de Google (Noto), comme dans Messages sur le téléphone et sur le web, au lieu de ceux du
/// système. Police réduite pour RCSTalk : voir ui/fonts/reduire.py.
pub fn use_noto_emoji() {
    use slint::fontique_012::fontique::{Blob, FamilyId, GenericFamily};
    const FONT: &[u8] = include_bytes!("../ui/fonts/NotoColorEmoji-42.ttf");
    let mut fonts = slint::fontique_012::shared_collection();
    let noto: Vec<FamilyId> =
        fonts.register_fonts(Blob::new(std::sync::Arc::new(FONT)), None).into_iter().map(|(family, _)| family).collect();
    // Ceux du système restent derrière, pour un emoji plus récent que cette police.
    let others: Vec<FamilyId> = fonts.generic_families(GenericFamily::Emoji).collect();
    fonts.set_generic_families(GenericFamily::Emoji, noto.iter().copied().chain(others));
    // Juste après la police du texte, qui garde les chiffres (Noto en a aussi, pour « 1️⃣ ») : sous
    // Linux, d'autres polices viennent ensuite, avec des emojis en noir et blanc.
    for generic in [GenericFamily::SystemUi, GenericFamily::SansSerif] {
        let mut families: Vec<FamilyId> = fonts.generic_families(generic).collect();
        if !families.is_empty() {
            families.splice(1..1, noto.iter().copied());
            fonts.set_generic_families(generic, families.into_iter());
        }
    }
}

pub fn init(main: &MainWindow, cmd: UnboundedSender<Cmd>, settings: Settings, updated: bool) {
    let conv_model = Rc::new(VecModel::default());
    main.set_conversations(ModelRc::from(conv_model.clone()));
    let contact_model = Rc::new(VecModel::default());
    main.set_contacts(ModelRc::from(contact_model.clone()));

    main.on_open_conversation(|id| {
        with(|s| {
            let text = s.take_forward();
            s.open_chat(id.as_str());
            s.forward_into(id.as_str(), text);
        });
    });
    main.on_detach_conversation(|id, pin| {
        with(|s| {
            let text = s.take_forward();
            s.detach_chat(id.as_str(), pin);
            s.forward_into(id.as_str(), text);
        });
    });
    main.on_forward(forward_later);
    main.on_cancel_forward(|| {
        with(|s| s.take_forward());
    });
    main.on_web_search(web_search);
    main.on_mark_read(|id| {
        // Après le clic, comme pour le code copié.
        slint::Timer::single_shot(Duration::ZERO, move || {
            with(|s| s.mark_conv_read(&id));
        });
    });
    main.on_toggle_mute(|id| {
        slint::Timer::single_shot(Duration::ZERO, move || {
            with(|s| s.toggle_mute(&id));
        });
    });
    main.on_tidy(|id, op| {
        slint::Timer::single_shot(Duration::ZERO, move || {
            with(|s| s.tidy_chosen(&id, &op));
        });
    });
    main.on_ask_answered(|yes| {
        with(|s| s.tidy_answered(yes));
    });
    main.on_undo_tidy(|| {
        with(|s| s.undo_tidy());
    });
    main.on_close_note(|| {
        with(|s| s.hide_note());
    });
    main.global::<Takeover>().on_use_here(|| {
        with(|s| s.use_here());
    });
    main.on_chat_copy_image(|id| {
        with(|s| {
            if let Some(c) = s.inline.clone() {
                s.copy_image(&c, id.as_str());
            }
        });
    });
    main.on_chat_detach(|| {
        with(|s| {
            if let Some(id) = s.inline.clone() {
                s.detach_chat(&id, false);
            }
        });
    });
    main.on_filter_changed(|t| {
        with(|s| {
            s.filter = fold(t.trim());
            s.refresh_list();
        });
    });
    main.on_unread_only_changed(|| {
        with(|s| s.refresh_list());
    });
    let c = cmd.clone();
    main.on_retry(move |forget| {
        let _ = c.send(Cmd::Retry { forget });
    });
    let c = cmd.clone();
    main.on_pair(move || {
        let _ = c.send(Cmd::Pair);
    });
    main.on_chat_reply(|id| later_inline(move |s, c| s.start_reply(c, id.as_str())));
    main.on_chat_cancel_reply(|| later_inline(|s, c| s.cancel_reply(c)));
    main.on_chat_react(|id, e| later_inline(move |s, c| s.react(c, id.as_str(), e.as_str())));
    main.on_chat_retry(|id| later_inline(move |s, c| s.retry(c, id.as_str())));
    main.on_chat_edit(|id| later_inline(move |s, c| s.edit_unsent(c, id.as_str())));
    main.on_chat_delete_message(|id| later_inline(move |s, c| s.delete_message(c, id.as_str())));
    watch_window(main.window(), None);
    main.on_chat_send(|text| {
        let text = clean_text(&text);
        if text.is_empty() {
            return;
        }
        with(|s| {
            if let Some(id) = s.inline.clone() {
                s.send_from_chat(&id, text);
            }
        });
    });
    main.on_chat_back(|| {
        with(|s| s.close_inline());
    });
    main.on_chat_load_older(|| {
        with(|s| {
            if let Some(id) = s.inline.clone() {
                s.load_older(&id);
            }
        });
    });
    main.on_chat_open_link(|l| {
        let conv = with(|s| s.inline.clone()).flatten();
        media_open_link(conv, l.as_str());
    });
    main.on_copy_code(|c| copy(c.as_str()));
    main.on_copy_list_code(|id, c| {
        media::copy_code(c.as_str());
        // Après le clic : la liste est redessinée, et l'état n'est jamais emprunté deux fois.
        slint::Timer::single_shot(Duration::ZERO, move || {
            with(|s| s.list_code_copied(&id));
        });
    });
    main.on_chat_open_media(|id| {
        with(|s| {
            if let Some(c) = s.inline.clone() {
                s.open_media(&c, id.as_str(), false);
            }
        });
    });
    main.on_chat_show_message(|id| {
        with(|s| {
            if let Some(c) = s.inline.clone() {
                s.show_message(&c, id.as_str());
            }
        });
    });
    main.on_chat_save_media(|id| {
        with(|s| {
            if let Some(c) = s.inline.clone() {
                s.open_media(&c, id.as_str(), true);
            }
        });
    });
    main.on_chat_attach(|| {
        with(|s| {
            if let Some(c) = s.inline.clone() {
                s.attach(&c);
            }
        });
    });
    // Appelé aussi pendant la création de la vue (État déjà emprunté) : traité juste après.
    main.on_chat_image_width(|w| {
        post(move |s| {
            if let Some(c) = s.inline.clone() {
                s.image_width(&c, w);
            }
        });
    });
    main.on_chat_search_changed(|t| {
        with(|s| {
            if let Some(c) = s.inline.clone() {
                s.search_changed(&c, t.as_str());
            }
        });
    });
    main.on_chat_search_step(|older| {
        with(|s| {
            if let Some(c) = s.inline.clone() {
                s.search_step(&c, older);
            }
        });
    });
    main.on_chat_search_older(|| {
        with(|s| {
            if let Some(c) = s.inline.clone() {
                s.search_seek(&c);
            }
        });
    });
    main.on_chat_search_close(|| {
        with(|s| {
            if let Some(c) = s.inline.clone() {
                s.search_close(&c);
            }
        });
    });
    main.on_chat_send_pending(|| {
        with(|s| {
            if let Some(c) = s.inline.clone() {
                s.send_pending(&c);
            }
        });
    });
    main.on_chat_cancel_pending(|| {
        with(|s| {
            if let Some(c) = s.inline.clone() {
                s.cancel_pending(&c);
            }
        });
    });
    main.on_chat_paste_image(|| {
        with(|s| s.inline.clone().is_some_and(|c| s.paste_image(&c))).unwrap_or(false)
    });
    main.on_new_conversation(|| {
        with(|s| s.open_new());
    });
    main.on_new_query_changed(|q| {
        with(|s| s.filter_contacts(q.as_str()));
    });
    main.on_start_conversation(|n| {
        with(|s| s.start_conversation(n.as_str()));
    });
    main.on_new_accepted(|| {
        with(|s| s.start_first_contact());
    });
    main.on_back_to_list(|| {
        with(|s| s.back_to_list());
    });
    main.on_open_settings(|| {
        with(|s| s.open_settings());
    });
    main.on_open_update(|| {
        with(|s| s.open_update());
    });
    main.on_install_update(|| {
        with(|s| s.update_clicked());
    });
    main.on_dismiss_update(|| {
        with(|s| s.dismiss_update());
    });
    let prefs = main.global::<Prefs>();
    prefs.on_changed(|| {
        with(|s| s.settings_changed(false));
    });
    prefs.on_unpair(|| {
        with(|s| s.unpair());
    });
    prefs.on_check_now(|| {
        with(|s| s.check_updates_now());
    });
    prefs.on_install_update(|| {
        with(|s| s.update_clicked());
    });
    main.window().on_close_requested(|| {
        with(|s| s.main_close_requested()).unwrap_or(slint::CloseRequestResponse::HideWindow)
    });

    if let Some(g) = settings.main_window.filter(|g| on_screen(g)) {
        main.window().set_position(PhysicalPosition::new(g.x, g.y));
        main.window().set_size(PhysicalSize::new(g.width, g.height));
    }

    // Aucune minuterie permanente : icône, menu, second lancement et changement de fenêtre
    // au premier plan arrivent par des événements (le processus dort au repos).
    TrayIconEvent::set_event_handler(Some(|e: TrayIconEvent| {
        if let TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        } = e
        {
            post(|s| s.tray_clicked());
        }
    }));
    MenuEvent::set_event_handler(Some(std::sync::Arc::new(|e: MenuEvent| {
        let id = e.id.0;
        post(move |s| s.menu_chosen(&id));
    })));
    win::on_show_requested(|| post(|s| s.show_main()));
    let c = cmd.clone();
    win::on_resume(move || {
        let _ = c.send(Cmd::Wake);
        post(|s| s.woke());
    });
    win::on_minimize_off_taskbar(|| {
        post(|s| {
            s.save_main_geometry();
            let _ = s.main.hide();
        })
    });
    win::on_foreground_changed(|h| post(move |s| s.foreground_changed(h)));
    win::on_top_chosen(|h| post(move |s| s.on_top_chosen(h)));

    let tray = if settings.tray_enabled && !crate::settings::demo() {
        Tray::new(settings.monochrome_icon, false)
    } else {
        None
    };
    let start_hidden = !updated && settings.tray_enabled && settings.start_in_tray && tray.is_some();
    let reopen = settings
        .pinned_chats
        .iter()
        .filter(|(_, p)| p.open)
        .map(|(id, _)| id.clone())
        .collect();

    STATE.with(|st| {
        *st.borrow_mut() = Some(State {
            main: main.clone_strong(),
            cmd,
            settings,
            convs: Vec::new(),
            conv_model,
            filter: String::new(),
            typing: HashMap::new(),
            chats: HashMap::new(),
            outbox: Vec::new(),
            aside: HashMap::new(),
            opening: None,
            last_opening: 0,
            read_ahead: HashMap::new(),
            unsent: Vec::new(),
            alert_unsent: None,
            link: String::new(),
            footer: String::new(),
            ask: None,
            undo: None,
            note_timer: slint::Timer::default(),
            inline: None,
            drafts: HashMap::new(),
            contacts: None,
            contacts_requested: false,
            connected: false,
            live: HashSet::new(),
            read_sent: HashMap::new(),
            main_fg_at: None,
            contacts_done: false,
            contact_model,
            settings_win: None,
            tray,
            alert: None,
            alert_conv: None,
            alert_msg: None,
            notified: HashSet::new(),
            typing_timer: slint::Timer::default(),
            alert_timer: slint::Timer::default(),
            dnd_timer: slint::Timer::default(),
            elsewhere: false,
            last_foreground: 0,
            update: None,
            update_step: UpdateStep::Offered,
            update_check: "",
            reopen,
            list_codes: HashMap::new(),
            code_timer: slint::Timer::default(),
            clock: None,
            forward: None,
            msg_cache: HashMap::new(),
            cache_order: VecDeque::new(),
        })
    });
    with(|s| {
        // Les réglages de la fenêtre principale sont lus à chaque changement (épingle de la
        // liste comprise) : ils doivent être remplis dès le départ.
        fill_prefs(&s.main.global::<Prefs>(), &s.settings, false);
        s.apply_theme(false);
        s.dnd_changed();
        updates::set_enabled(s.settings.check_updates);
    });
    if !start_hidden {
        with(|s| s.show_main());
    }
}

/// Durée d'affichage du bouton « copier le code » dans la liste (µs) : un code sert dans les
/// minutes qui suivent.
const LIST_CODE_FOR: i64 = 30 * 60 * 1_000_000;

/// Code à proposer sur la ligne d'une conversation, et l'heure de son message : le dernier
/// message, reçu depuis moins de `LIST_CODE_FOR`. Le message entier est préféré à l'aperçu,
/// que le téléphone peut raccourcir.
fn list_code(c: &Conversation, codes: &HashMap<String, (String, String, i64)>, now: i64) -> Option<(String, i64)> {
    let p = c.preview.as_ref()?;
    let at = c.last_activity.as_micros();
    if p.from_me || now - at >= LIST_CODE_FOR {
        return None;
    }
    if let Some((msg, code, _)) = codes.get(&c.id)
        && *msg == c.latest_message_id
    {
        return Some((code.clone(), at));
    }
    // Aperçu long qui finit par un chiffre : le nombre a pu être coupé au milieu.
    let text = p.text.trim_end();
    if text.ends_with(|ch: char| ch.is_ascii_digit()) && text.chars().count() >= 60 {
        return None;
    }
    crate::codes::find_code(text).map(|code| (code, at))
}

/// Amène la liste affichée à `items` en ne touchant que les lignes qui changent : une
/// conversation qui remonte est déplacée, les autres lignes gardent leur élément à l'écran
/// (rien n'est recréé ni redessiné pour elles). Trop de différences : tout est remplacé.
fn sync_rows(model: &VecModel<ConvItem>, items: Vec<ConvItem>) {
    const MOVES_MAX: usize = 24;
    let mut ids: Vec<slint::SharedString> = model.iter().map(|r| r.id).collect();
    let mut moves = 0;
    for (i, item) in items.iter().enumerate() {
        if ids.get(i) != Some(&item.id) {
            moves += 1;
            if moves > MOVES_MAX {
                model.set_vec(items);
                return;
            }
            if let Some(j) = ids.iter().skip(i).position(|id| *id == item.id).map(|j| j + i) {
                ids.remove(j);
                model.remove(j);
            }
            ids.insert(i, item.id.clone());
            model.insert(i, item.clone());
        } else if model.row_data(i).as_ref() != Some(item) {
            model.set_row_data(i, item.clone());
        }
    }
    while model.row_count() > items.len() {
        model.remove(model.row_count() - 1);
    }
}

/// Montre une fenêtre, sans rien faire si elle l'est déjà. Le premier `show()` d'une fenêtre déjà
/// visible efface dans Slint 1.19 le dessin en attente (`set_visibility`) : si le précédent date de
/// moins d'une image, plus rien ne le redemande et la fenêtre reste figée sur sa dernière image.
fn show_window(c: &impl ComponentHandle) {
    if !c.window().is_visible() {
        let _ = c.show();
    }
}

/// Position et taille actuelles d'une fenêtre.
fn geometry_of(w: &slint::Window) -> Geometry {
    let p = w.position();
    let s = w.size();
    Geometry {
        x: p.x,
        y: p.y,
        width: s.width,
        height: s.height,
    }
}

/// La position enregistrée tombe encore sur un écran (un écran a pu être débranché).
fn on_screen(g: &Geometry) -> bool {
    let (l, t, r, b) = win::virtual_screen();
    g.width > 100 && g.height > 100 && g.x + 50 < r && g.y + 20 < b && g.x + g.width as i32 > l + 50 && g.y >= t - 10
}

impl State {
    // ------------------------------------------------------------ fenêtre principale

    fn show_main(&mut self) {
        let w = self.main.window();
        if w.is_minimized() {
            w.set_minimized(false);
        }
        show_window(&self.main);
        if win::hwnd(w).is_none() {
            // Au lancement, la fenêtre n'est créée qu'au démarrage de la boucle d'événements.
            post(|s| s.main_created());
            return;
        }
        win::set_in_taskbar(w, !self.off_taskbar());
        self.main_on_top_menu();
        win::bring_to_front(w);
    }

    /// La fenêtre principale vient d'être créée. (Sous Linux, il faut parfois l'attendre encore.)
    fn main_created(&mut self) {
        #[cfg(target_os = "linux")]
        if win::hwnd(self.main.window()).is_none() && self.main.window().is_visible() {
            slint::Timer::single_shot(Duration::from_millis(50), || {
                with(|s| s.main_created());
            });
            return;
        }
        win::set_in_taskbar(self.main.window(), !self.off_taskbar());
        self.main_on_top_menu();
        win::bring_to_front(self.main.window());
    }

    /// Menu de la barre de titre de la fenêtre principale : « Toujours au premier plan ».
    fn main_on_top_menu(&self) {
        win::set_on_top_menu(self.main.window(), self.settings.main_on_top, crate::i18n::tr("Always on top"));
    }

    /// « Toujours au premier plan » choisi dans le menu de la barre de titre d'une fenêtre.
    fn on_top_chosen(&mut self, h: isize) {
        if win::hwnd(self.main.window()).is_some_and(|m| m as isize == h) {
            self.settings.main_on_top = !self.settings.main_on_top;
            let paired = self.main.get_state() == "ready";
            fill_prefs(&self.main.global::<Prefs>(), &self.settings, paired);
            if let Some(w) = &self.settings_win {
                fill_prefs(&w.global::<Prefs>(), &self.settings, paired);
            }
            self.settings.save();
            self.main_on_top_menu();
            return;
        }
        for chat in self.chats.values() {
            if let View::Window(w) = &chat.view
                && win::hwnd(w.window()).is_some_and(|x| x as isize == h)
            {
                // L'épingle de la fenêtre prévient Rust (chat_pinned), qui recoche le menu.
                w.set_pinned(!w.get_pinned());
                return;
            }
        }
    }

    /// La fenêtre principale reste hors de la barre des tâches (il faut l'icône pour la rouvrir).
    fn off_taskbar(&self) -> bool {
        self.settings.hide_from_taskbar
            && (crate::settings::demo() || self.settings.tray_enabled && self.tray.is_some())
    }

    fn save_main_geometry(&mut self) {
        let w = self.main.window();
        if !w.is_visible() || w.is_minimized() {
            return;
        }
        let p = w.position();
        let s = w.size();
        self.settings.main_window = Some(Geometry {
            x: p.x,
            y: p.y,
            width: s.width,
            height: s.height,
        });
        self.settings.save();
    }

    fn main_close_requested(&mut self) -> slint::CloseRequestResponse {
        self.save_main_geometry();
        if self.tray.is_some() {
            if !self.settings.seen_tray_hint {
                self.settings.seen_tray_hint = true;
                self.settings.save();
                self.show_alert(
                    None,
                    crate::i18n::tr("RCSTalk is still running"),
                    crate::i18n::tr("Click its icon near the clock to reopen the window. “Quit” is in the icon's menu (right-click)."),
                    false,
                    "",
                );
            }
        } else {
            self.quit();
        }
        slint::CloseRequestResponse::HideWindow
    }

    fn quit(&mut self) {
        self.save_main_geometry();
        media::clear_temp_files();
        // Les fenêtres épinglées encore ouvertes gardent leur place (et se rouvriront).
        for (id, chat) in &self.chats {
            if let View::Window(w) = &chat.view
                && w.window().is_visible()
                && !w.window().is_minimized()
                && let Some(p) = self.settings.pinned_chats.get_mut(id)
            {
                p.geometry = geometry_of(w.window());
            }
        }
        self.settings.save();
        self.tray = None;
        let _ = slint::quit_event_loop();
    }

    pub fn show_state(&mut self, state: &str, text: &str) {
        if state == "choose" {
            self.reset();
        }
        self.connected = state == "ready";
        // Les fenêtres de conversation n'ont pas l'écran de connexion : une phrase leur suffit.
        self.set_link(match state {
            "signin" => crate::i18n::tr("Your Google sign-in has expired. Your phone is still paired."),
            _ => text,
        });
        if state == "ready" {
            self.footer.clear();
            self.live.clear();
            // Demandes de lecture faites avant la coupure : peut-être perdues, on les refera.
            self.read_sent.clear();
        }
        // (Re)connexion avec une liste déjà affichée : on la garde, l'état passe en bas.
        if matches!(state, "connecting" | "error") && self.main.get_state() == "ready" && !self.convs.is_empty() {
            return;
        }
        self.main.set_state(state.into());
        self.main.set_status_text(text.into());
        if matches!(state, "choose" | "emoji" | "signin") && !self.main.window().is_visible() {
            self.show_main();
        }
        self.set_paired(state == "ready");
    }

    /// Nouvelle association : rien de l'ancien téléphone ne doit rester affiché.
    fn reset(&mut self) {
        for chat in self.chats.values() {
            if let View::Window(w) = &chat.view {
                let _ = w.hide();
            }
        }
        self.chats.clear();
        self.outbox.clear();
        self.unsent.clear();
        self.alert_unsent = None;
        self.tidy_answered(false);
        self.hide_note();
        self.inline = None;
        self.drafts.clear();
        self.aside.clear();
        self.opening = None;
        self.read_ahead.clear();
        // Les conversations du nouveau téléphone n'ont pas les mêmes identifiants.
        self.reopen.clear();
        self.list_codes.clear();
        self.forward = None;
        self.main.set_forwarding(false);
        self.msg_cache.clear();
        self.cache_order.clear();
        // Copies de pièces jointes de l'ancien téléphone.
        media::clear_temp_files();
        if !self.settings.pinned_chats.is_empty() || !self.settings.muted_chats.is_empty() {
            self.settings.pinned_chats.clear();
            self.settings.muted_chats.clear();
            self.settings.save();
        }
        self.set_elsewhere(false);
        self.convs.clear();
        self.typing.clear();
        self.contacts = None;
        self.contacts_requested = false;
        self.contacts_done = false;
        self.live.clear();
        self.read_sent.clear();
        self.filter.clear();
        self.main.set_unread_only(false);
        self.main.set_new_query("".into());
        self.contact_model.set_vec(Vec::new());
        self.alert_conv = None;
        self.notified.clear();
        self.hide_alert();
        self.main.set_view("list".into());
        self.refresh_list();
    }

    pub fn show_emoji(&mut self, emoji: &str) {
        self.main.set_emoji(emoji.into());
        self.main.set_has_emoji_image(false);
        self.show_state(
            "emoji",
            crate::i18n::tr("Your phone is showing a pairing request."),
        );
    }

    pub fn set_emoji_image(&mut self, svg: &[u8]) {
        if let Ok(img) = Image::load_from_svg_data(svg) {
            self.main.set_emoji_image(img);
            self.main.set_has_emoji_image(true);
        }
    }

    /// Information en bas de la liste (vide : aucune).
    pub fn set_footer(&mut self, text: &str) {
        self.footer = text.into();
        self.show_status();
    }

    /// État de la connexion (vide : tout va bien).
    pub fn set_link(&mut self, text: &str) {
        self.link = text.into();
        for chat in self.chats.values() {
            if let View::Window(w) = &chat.view {
                w.set_status(text.into());
            }
        }
        self.show_status();
    }

    /// Bas de la liste : un problème de connexion passe avant le reste.
    fn show_status(&self) {
        if self.main.get_state() == "ready" {
            let text = if self.link.is_empty() { &self.footer } else { &self.link };
            self.main.set_status_text(text.into());
        }
    }

    // ------------------------------------------------------------ liste

    /// Liste initiale, fusionnée avec les mises à jour arrivées pendant son chargement.
    pub fn set_conversations(&mut self, v: Vec<Conversation>) {
        let live = &self.live;
        for c in v {
            match self.convs.iter_mut().find(|x| x.id == c.id) {
                Some(x) if live.contains(&c.id) && x.last_activity.as_micros() >= c.last_activity.as_micros() => {}
                Some(x) => {
                    self.read_ahead.remove(&c.id);
                    *x = c;
                }
                // Rangée depuis la demande de cette page : elle n'est plus dans la liste.
                None if live.contains(&c.id) => {}
                None => self.convs.push(c),
            }
        }
        self.refresh_list();
        self.reopen_pinned();
    }

    /// Liste de la fois précédente, affichée en attendant le téléphone.
    pub fn show_cached(&mut self, v: Vec<Conversation>) {
        if v.is_empty() || self.main.get_state() == "ready" {
            return;
        }
        self.convs = v;
        self.refresh_list();
        self.main.set_state("ready".into());
        self.set_link(crate::i18n::tr("Connecting to the phone…"));
        self.reopen_pinned();
    }

    /// Toutes les pages sont arrivées : les conversations de la copie qui n'existent plus
    /// (archivées, supprimées) disparaissent.
    pub fn conversations_complete(&mut self, ids: &HashSet<String>) {
        let live = &self.live;
        self.convs.retain(|c| ids.contains(&c.id) || live.contains(&c.id));
        self.refresh_list();
    }

    pub fn upsert_conversation(&mut self, c: Conversation) {
        self.live.insert(c.id.clone());
        self.read_ahead.remove(&c.id);
        self.convs.retain(|x| x.id != c.id);
        if let Some(chat) = self.chats.get_mut(&c.id) {
            chat.set_name(&self.main, &c.name);
            chat.set_read_only(&self.main, c.read_only || c.is_deleted());
            chat.conv = c.clone();
        }
        if !c.is_deleted() && c.folder() == Some(Folder::Inbox) {
            self.convs.push(c);
        }
        self.refresh_list();
    }

    fn refresh_list(&mut self) {
        let today = Local::now().date_naive();
        let now = self.clock.unwrap_or_else(|| Timestamp::now().as_micros());
        let mut oldest_code: Option<i64> = None;
        self.convs.sort_by_key(list_order);
        let unread_only = self.main.get_unread_only();
        let items: Vec<ConvItem> = self
            .convs
            .iter()
            // Transfert : seulement les conversations où l'on peut écrire.
            .filter(|c| self.forward.is_none() || !c.read_only)
            .filter(|c| conv_matches(c, &self.filter))
            .filter(|c| !unread_only || c.unread)
            .map(|c| ConvItem {
                id: c.id.as_str().into(),
                name: c.name.as_str().into(),
                initials: initials(&c.name, c.is_group).into(),
                preview: c
                    .preview
                    .as_ref()
                    .map(|p| {
                        let t = one_line(&p.text);
                        if p.from_me { crate::i18n::trf("Me: {}", &[&t]) } else { t }
                    })
                    .unwrap_or_default()
                    .into(),
                time: short_time(c.last_activity, today).into(),
                unread: c.unread,
                muted: self.settings.muted_chats.contains(&c.id),
                pinned: c.pinned,
                typing: self.typing.contains_key(&c.id),
                code: match list_code(c, &self.list_codes, now) {
                    Some((code, at)) => {
                        oldest_code = Some(oldest_code.map_or(at, |o| o.min(at)));
                        code.into()
                    }
                    None => Default::default(),
                },
                // Pas le nom d'un expéditeur (« MAIF ») ni l'adresse d'une entreprise.
                number: c.other_number().filter(|n| looks_like_number(n)).unwrap_or_default().into(),
                can_block: c.other_number().is_some(),
            })
            .collect();
        sync_rows(&self.conv_model, items);
        match oldest_code {
            Some(at) => {
                let left = (at + LIST_CODE_FOR - now).clamp(0, LIST_CODE_FOR) as u64;
                self.code_timer.start(
                    slint::TimerMode::SingleShot,
                    Duration::from_micros(left) + Duration::from_secs(1),
                    || {
                        with(|s| s.refresh_list());
                    },
                );
            }
            None => self.code_timer.stop(),
        }
        self.update_tray();
    }

    // ------------------------------------------------------------ conversations

    pub fn open_chat(&mut self, id: &str) {
        // Fenêtre à part (clic droit) déjà fermée, ni épinglée ni en mode « une fenêtre par
        // conversation » : la conversation revient dans la fenêtre principale, brouillon
        // compris. La sortir de la liste ne vaut que pour cette fois.
        if let Some(chat) = self.chats.get(id)
            && let View::Window(w) = &chat.view
            && !w.window().is_visible()
            && !self.settings.conversations_in_windows
            && !self.settings.pinned_chats.contains_key(id)
        {
            let conv = chat.conv.clone();
            self.put_aside(id);
            self.open_inline(conv);
            return;
        }
        if self.raise_chat(id) {
            return;
        }
        let Some(conv) = self.convs.iter().find(|c| c.id == id).cloned() else {
            return;
        };
        self.open_conv(conv);
    }

    /// Remet à l'écran une conversation déjà ouverte, là où elle est. Faux : elle ne l'est pas.
    fn raise_chat(&mut self, id: &str) -> bool {
        let Some(chat) = self.chats.get(id) else { return false };
        match &chat.view {
            View::Window(w) => {
                if w.window().is_minimized() {
                    w.window().set_minimized(false);
                }
                show_window(w);
                win::bring_to_front(w.window());
                chat.release_timer.stop();
            }
            View::Main => {
                self.main.set_view("chat".into());
                self.show_main();
            }
        }
        self.pinned_shown(id, true);
        true
    }

    /// Une vue se ferme : ce qui y attendait est gardé pour la suivante.
    fn put_aside(&mut self, id: &str) {
        let Some(chat) = self.chats.remove(id) else { return };
        let draft = chat.draft(&self.main);
        if !draft.is_empty() {
            self.drafts.insert(id.to_string(), draft);
        }
        let aside = Aside { reply: chat.reply(&self.main), pending: chat.pending };
        if aside.reply.is_some() || aside.pending.is_some() {
            self.aside.insert(id.to_string(), aside);
        }
    }

    /// Remet dans la vue qui vient de s'ouvrir ce qui attendait dans la précédente (le brouillon y
    /// est déjà).
    fn take_back(&mut self, id: &str) {
        let Some(aside) = self.aside.remove(id) else { return };
        let Some(chat) = self.chats.get_mut(id) else { return };
        if chat.conv.read_only {
            return;
        }
        if let Some((msg, author, text)) = aside.reply {
            chat.set_reply_to(&self.main, msg, author, text);
        }
        chat.pending = aside.pending;
        chat.show_pending(&self.main);
    }

    fn open_conv(&mut self, conv: Conversation) {
        if self.settings.conversations_in_windows || self.settings.pinned_chats.contains_key(&conv.id) {
            self.open_in_window(conv, false);
        } else {
            self.open_inline(conv);
        }
    }

    /// Clic droit « Ouvrir dans une fenêtre à part » (ou bouton de la conversation affichée
    /// dans la fenêtre principale) : la conversation sort de la liste, brouillon compris ;
    /// `pin` la garde en plus au premier plan.
    fn detach_chat(&mut self, id: &str, pin: bool) {
        if let Some(chat) = self.chats.get(id)
            && let View::Window(w) = &chat.view
        {
            if pin {
                w.set_pinned(true);
            }
            // (Pas `open_chat` : fermée depuis peu, elle reviendrait dans la fenêtre principale.)
            self.raise_chat(id);
            return;
        }
        let conv = self
            .chats
            .get(id)
            .map(|c| c.conv.clone())
            .or_else(|| self.convs.iter().find(|c| c.id == id).cloned());
        let Some(conv) = conv else { return };
        if self.inline.as_deref() == Some(id) {
            self.close_inline();
        }
        self.open_in_window(conv, pin);
    }

    /// Fenêtres épinglées laissées ouvertes à la fermeture précédente.
    fn reopen_pinned(&mut self) {
        if self.reopen.is_empty() {
            return;
        }
        let ids = std::mem::take(&mut self.reopen);
        for id in ids {
            if self.chats.contains_key(&id) {
                continue;
            }
            match self.convs.iter().find(|c| c.id == id).cloned() {
                Some(conv) => self.open_in_window(conv, true),
                // Pas encore dans la liste (pages suivantes) : on attend.
                None => self.reopen.push(id),
            }
        }
    }

    /// Épingle d'une fenêtre de conversation changée : sa place est retenue (ou oubliée).
    fn chat_pinned(&mut self, conv_id: &str, pinned: bool) {
        let Some(chat) = self.chats.get(conv_id) else { return };
        let View::Window(w) = &chat.view else { return };
        win::set_on_top_menu(w.window(), pinned, crate::i18n::tr("Always on top"));
        if pinned {
            let shown = w.window().is_visible();
            let geometry = geometry_of(w.window());
            let p = self
                .settings
                .pinned_chats
                .entry(conv_id.to_string())
                .or_insert(PinnedChat { geometry, open: shown });
            if shown {
                p.geometry = geometry;
                p.open = true;
            }
        } else if self.settings.pinned_chats.remove(conv_id).is_none() {
            return;
        }
        self.settings.save();
    }

    /// Fenêtre épinglée montrée ou fermée : elle se rouvrira, ou non, au prochain lancement.
    fn pinned_shown(&mut self, conv_id: &str, open: bool) {
        if let Some(p) = self.settings.pinned_chats.get_mut(conv_id)
            && p.open != open
        {
            p.open = open;
            self.settings.save();
        }
    }

    fn open_in_window(&mut self, conv: Conversation, pin: bool) {
        let Ok(w) = ChatWindow::new() else { return };
        if let Some(dark) = self.theme_dark(false) {
            w.invoke_set_dark(dark);
        }
        let model = Rc::new(VecModel::default());
        w.set_messages(ModelRc::from(model.clone()));
        w.set_name(conv.name.as_str().into());
        w.set_read_only(conv.read_only);
        w.set_typing(self.typing.contains_key(&conv.id));
        w.set_typing_label(typing_label(&conv).into());
        w.set_draft(self.drafts.remove(&conv.id).unwrap_or_default().into());
        w.set_settled(false);
        w.set_status(self.link.as_str().into());
        // Une conversation épinglée revient à sa place, toujours au premier plan.
        let saved = self.settings.pinned_chats.get(&conv.id).copied();
        match saved.filter(|p| on_screen(&p.geometry)) {
            Some(p) => {
                let g = p.geometry;
                w.window().set_position(PhysicalPosition::new(g.x, g.y));
                w.window().set_size(PhysicalSize::new(g.width, g.height));
            }
            None => {
                // (Une taille minuscule gardée par une version précédente est ignorée.)
                if let Some(g) = self.settings.chat_window.filter(|g| g.width >= 200 && g.height >= 150) {
                    w.window().set_size(PhysicalSize::new(g.width, g.height));
                }
            }
        }
        if pin || saved.is_some() {
            w.set_pinned(true);
        }

        let id = conv.id.clone();
        w.on_reply(move |m| later_in(&id, move |s, c| s.start_reply(c, m.as_str())));
        let id = conv.id.clone();
        w.on_cancel_reply(move || later_in(&id, |s, c| s.cancel_reply(c)));
        let id = conv.id.clone();
        w.on_react(move |m, e| later_in(&id, move |s, c| s.react(c, m.as_str(), e.as_str())));
        let id = conv.id.clone();
        w.on_retry(move |m| later_in(&id, move |s, c| s.retry(c, m.as_str())));
        let id = conv.id.clone();
        w.on_edit(move |m| later_in(&id, move |s, c| s.edit_unsent(c, m.as_str())));
        let id = conv.id.clone();
        w.on_delete_message(move |m| later_in(&id, move |s, c| s.delete_message(c, m.as_str())));
        watch_window(w.window(), Some(conv.id.clone()));
        let conv_id = conv.id.clone();
        w.on_send(move |text| {
            let text = clean_text(&text);
            if text.is_empty() {
                return;
            }
            with(|s| s.send_from_chat(&conv_id, text));
        });
        let conv_id = conv.id.clone();
        w.on_load_older(move || {
            with(|s| s.load_older(&conv_id));
        });
        let conv_id = conv.id.clone();
        w.on_open_link(move |l| media_open_link(Some(conv_id.clone()), l.as_str()));
        w.on_copy_code(|c| copy(c.as_str()));
        w.on_forward(forward_later);
        w.on_web_search(web_search);
        let conv_id = conv.id.clone();
        w.on_copy_image(move |id| {
            with(|s| s.copy_image(&conv_id, id.as_str()));
        });
        let conv_id = conv.id.clone();
        w.on_open_media(move |id| {
            with(|s| s.open_media(&conv_id, id.as_str(), false));
        });
        let conv_id = conv.id.clone();
        w.on_show_message(move |id| {
            with(|s| s.show_message(&conv_id, id.as_str()));
        });
        let conv_id = conv.id.clone();
        w.on_save_media(move |id| {
            with(|s| s.open_media(&conv_id, id.as_str(), true));
        });
        let conv_id = conv.id.clone();
        w.on_attach(move || {
            with(|s| s.attach(&conv_id));
        });
        let conv_id = conv.id.clone();
        w.on_paste_image(move || with(|s| s.paste_image(&conv_id)).unwrap_or(false));
        let conv_id = conv.id.clone();
        w.on_search_changed(move |t| {
            with(|s| s.search_changed(&conv_id, t.as_str()));
        });
        let conv_id = conv.id.clone();
        w.on_search_step(move |older| {
            with(|s| s.search_step(&conv_id, older));
        });
        let conv_id = conv.id.clone();
        w.on_search_older(move || {
            with(|s| s.search_seek(&conv_id));
        });
        let conv_id = conv.id.clone();
        w.on_search_close(move || {
            with(|s| s.search_close(&conv_id));
        });
        let conv_id = conv.id.clone();
        w.on_send_pending(move || {
            with(|s| s.send_pending(&conv_id));
        });
        let conv_id = conv.id.clone();
        w.on_cancel_pending(move || {
            with(|s| s.cancel_pending(&conv_id));
        });
        let conv_id = conv.id.clone();
        w.on_image_width(move |px| {
            let conv_id = conv_id.clone();
            post(move |s| s.image_width(&conv_id, px));
        });
        // Appelé aussi quand Rust pose l'épingle : traité hors de l'emprunt de l'état.
        let conv_id = conv.id.clone();
        w.on_pinned_changed(move |pinned| {
            let conv_id = conv_id.clone();
            post(move |s| s.chat_pinned(&conv_id, pinned));
        });
        // Fermer une conversation la cache : elle se rouvre telle quelle pendant 10 minutes,
        // puis la fenêtre, ses messages et ses images sont libérés (le brouillon reste).
        let weak = w.as_weak();
        let conv_id = conv.id.clone();
        w.window().on_close_requested(move || {
            if let Some(w) = weak.upgrade() {
                // Réduite, sa taille est celle d'un bouton de la barre des tâches : pas gardée.
                let geometry = (!w.window().is_minimized()).then(|| geometry_of(w.window()));
                let conv_id = conv_id.clone();
                with(|s| {
                    match (s.settings.pinned_chats.get_mut(&conv_id), geometry) {
                        // Épinglée : sa place à elle, et elle ne se rouvrira pas toute seule.
                        (Some(p), g) => {
                            if let Some(g) = g {
                                p.geometry = g;
                            }
                            p.open = false;
                        }
                        (None, Some(g)) => {
                            s.settings.chat_window = Some(Geometry { x: 0, y: 0, ..g });
                        }
                        (None, None) => {}
                    }
                    s.settings.save();
                    s.release_later(&conv_id);
                });
            }
            slint::CloseRequestResponse::HideWindow
        });

        let takeover = w.global::<Takeover>();
        takeover.set_active(self.elsewhere);
        takeover.on_use_here(|| {
            with(|s| s.use_here());
        });
        show_window(&w);
        win::set_on_top_menu(w.window(), w.get_pinned(), crate::i18n::tr("Always on top"));
        win::bring_to_front(w.window());
        let id = conv.id.clone();
        self.chats.insert(id.clone(), Chat::new(View::Window(w), conv, model));
        self.take_back(&id);
        self.pinned_shown(&id, true);
        self.fill_from_cache(&id);
        self.show_outbox(&id);
        let _ = self.cmd.send(Cmd::LoadMessages(id));
    }

    fn open_inline(&mut self, conv: Conversation) {
        self.close_inline();
        self.tidy_answered(false);
        let model = Rc::new(VecModel::default());
        let m = &self.main;
        m.set_chat_messages(ModelRc::from(model.clone()));
        m.set_chat_name(conv.name.as_str().into());
        m.set_chat_read_only(conv.read_only);
        m.set_chat_typing(self.typing.contains_key(&conv.id));
        m.set_chat_typing_label(typing_label(&conv).into());
        m.set_chat_error("".into());
        m.set_chat_info("".into());
        m.set_chat_draft(self.drafts.remove(&conv.id).unwrap_or_default().into());
        m.set_view("chat".into());
        let id = conv.id.clone();
        self.inline = Some(id.clone());
        m.set_chat_has_older(false);
        m.set_chat_loading_older(false);
        m.set_chat_settled(false);
        m.set_chat_has_pending(false);
        m.set_chat_pending_image(Image::default());
        m.set_chat_drop_hint(false);
        m.set_chat_reply_id("".into());
        m.set_chat_deleting("".into());
        m.set_chat_searching(false);
        m.set_chat_search_text("".into());
        m.set_chat_search_status("".into());
        m.set_chat_search_can_older(false);
        self.chats.insert(id.clone(), Chat::new(View::Main, conv, model));
        self.take_back(&id);
        self.show_main();
        self.fill_from_cache(&id);
        self.show_outbox(&id);
        let _ = self.cmd.send(Cmd::LoadMessages(id));
    }

    /// Fenêtre de conversation fermée : libérée si elle l'est encore dans 10 minutes.
    fn release_later(&mut self, conv_id: &str) {
        let Some(chat) = self.chats.get(conv_id) else { return };
        let id = conv_id.to_string();
        chat.release_timer.start(slint::TimerMode::SingleShot, Duration::from_secs(600), move || {
            // Hors du rappel de la minuterie elle-même, qui appartient à la conversation.
            let id = id.clone();
            slint::Timer::single_shot(Duration::ZERO, move || {
                with(|s| s.release_hidden(&id));
            });
        });
    }

    fn release_hidden(&mut self, conv_id: &str) {
        let Some(chat) = self.chats.get(conv_id) else { return };
        let View::Window(w) = &chat.view else { return };
        if w.window().is_visible() {
            return;
        }
        self.put_aside(conv_id);
    }

    /// « Retour » : la conversation de la fenêtre principale laisse la place à la liste.
    fn close_inline(&mut self) {
        if let Some(id) = self.inline.take() {
            self.put_aside(&id);
            self.main.set_chat_messages(ModelRc::default());
        }
        self.main.set_view("list".into());
    }

    /// Échap : ferme ce qui est ouvert dans la conversation (question, recherche, envoi à
    /// confirmer, réponse), sinon revient à la liste, brouillon gardé. `conv_id` : `None` pour la fenêtre
    /// principale. Faux : rien à faire ici, la touche va à Slint.
    fn escape(&mut self, conv_id: Option<&str>) -> bool {
        let inline = conv_id.is_none();
        if inline && self.main.get_state() != "ready" {
            return false;
        }
        if inline && self.main.get_view() == "new" {
            self.back_to_list();
            return true;
        }
        if inline && self.main.get_view() == "list" && self.ask.is_some() {
            self.tidy_answered(false);
            return true;
        }
        let Some(id) = conv_id.map(String::from).or_else(|| self.shown_inline()) else { return false };
        let Some(chat) = self.chats.get(&id) else { return false };
        if chat.stop_deleting(&self.main) {
            // La question s'en va, rien d'autre.
        } else if chat.searching(&self.main) {
            chat.hide_search(&self.main);
            self.search_close(&id);
        } else if chat.pending.is_some() {
            self.cancel_pending(&id);
        } else if chat.reply_id(&self.main).is_some() {
            self.cancel_reply(&id);
            return true;
        } else if inline {
            self.close_inline();
            return true;
        } else {
            return false;
        }
        if let Some(chat) = self.chats.get(&id) {
            chat.focus_input(&self.main);
        }
        true
    }

    /// Ctrl+N, de la fenêtre principale ou d'une conversation. Faux : pas encore associé.
    fn new_asked(&mut self) -> bool {
        if self.main.get_state() != "ready" {
            return false;
        }
        // Déjà là : ce qui y est écrit reste.
        if self.main.get_view() != "new" {
            self.close_inline();
            self.open_new();
        }
        self.show_main();
        true
    }

    /// Menu de la liste : `op` vaut "archive", "trash" ou "block".
    fn tidy_chosen(&mut self, id: &str, op: &str) {
        let Some(conv) = self.convs.iter().find(|c| c.id == id).cloned() else { return };
        self.tidy_answered(false);
        self.hide_note();
        match op {
            // Sans question : « Annuler » la remet dans la liste.
            "archive" => self.tidy(conv, ConversationOp::Archive),
            "trash" => self.ask_tidy(conv, ConversationOp::MoveToTrash),
            "block" => self.ask_tidy(conv, ConversationOp::Block),
            _ => {}
        }
    }

    fn ask_tidy(&mut self, conv: Conversation, op: ConversationOp) {
        let (text, yes) = tidy_question(&conv.name, op);
        self.main.set_ask_text(text.into());
        self.main.set_ask_yes(yes.into());
        self.ask = Some((conv, op));
    }

    fn tidy_answered(&mut self, yes: bool) {
        self.main.set_ask_text("".into());
        if let Some((conv, op)) = self.ask.take()
            && yes
        {
            self.tidy(conv, op);
        }
    }

    fn tidy(&mut self, conv: Conversation, op: ConversationOp) {
        if !self.connected {
            self.show_note(crate::i18n::tr("Not connected to the phone."), None);
            return;
        }
        let _ = self.cmd.send(Cmd::Tidy { conv: Box::new(conv), op });
    }

    /// Le téléphone l'a fait. Son propre avis peut arriver avant ou après.
    pub fn tidied(&mut self, conv: Conversation, op: ConversationOp) {
        let mut c = self.convs.iter().find(|c| c.id == conv.id).cloned().unwrap_or(conv);
        c.status = tidied_status(op);
        match c.status {
            ConversationStatus::Archived => {
                let text = crate::i18n::trf("Conversation archived: {}", &[&c.name]);
                self.show_note(&text, Some(c.clone()));
            }
            ConversationStatus::Active => {}
            _ => self.forget_conv(&c.id),
        }
        self.upsert_conversation(c);
    }

    pub fn tidy_failed(&mut self, conv: Conversation, op: ConversationOp, error: &str, refused: bool) {
        // Téléphone sans corbeille, sans doute : une suppression définitive se redemande.
        if refused && op == ConversationOp::MoveToTrash {
            self.ask_tidy(conv, ConversationOp::DeleteForever);
            return;
        }
        let text = crate::i18n::trf("{}: the phone did not confirm ({})", &[&conv.name, &error]);
        self.show_note(&text, None);
    }

    fn undo_tidy(&mut self) {
        let conv = self.undo.take();
        self.hide_note();
        if let Some(c) = conv {
            self.tidy(c, ConversationOp::Unarchive);
        }
    }

    /// Résultat en bas de la liste, dix secondes. `undo` : avec « Annuler ».
    fn show_note(&mut self, text: &str, undo: Option<Conversation>) {
        self.main.set_note_text(text.into());
        self.main.set_note_undo(undo.is_some());
        self.undo = undo;
        self.note_timer.start(slint::TimerMode::SingleShot, Duration::from_secs(10), || {
            with(|s| s.hide_note());
        });
    }

    fn hide_note(&mut self) {
        self.note_timer.stop();
        self.undo = None;
        self.main.set_note_text("".into());
    }

    /// Conversation supprimée ou bloquée : sa fenêtre et ce que RCSTalk en gardait s'en vont.
    fn forget_conv(&mut self, id: &str) {
        if self.inline.as_deref() == Some(id) {
            self.close_inline();
        }
        if let Some(chat) = self.chats.remove(id)
            && let View::Window(w) = &chat.view
        {
            let _ = w.hide();
        }
        self.drafts.remove(id);
        self.aside.remove(id);
        self.outbox.retain(|o| o.conv.id != id);
        self.msg_cache.remove(id);
        self.cache_order.retain(|x| x != id);
        self.list_codes.remove(id);
        if self.settings.pinned_chats.remove(id).is_some() {
            self.settings.save();
        }
        if self.alert_conv.as_deref() == Some(id) {
            self.hide_alert();
        }
    }

    /// « Supprimer » confirmé sous une conversation.
    fn delete_message(&mut self, conv_id: &str, msg_id: &str) {
        let Some(chat) = self.chats.get(conv_id) else { return };
        if is_local(msg_id) || !chat.keys.iter().any(|(_, id)| id == msg_id) {
            return;
        }
        if !self.connected {
            chat.set_error(&self.main, crate::i18n::tr("Not connected to the phone."));
            return;
        }
        chat.set_error(&self.main, "");
        let _ = self.cmd.send(Cmd::DeleteMessage { conv_id: conv_id.to_string(), msg_id: msg_id.to_string() });
    }

    /// « Retour » de « Nouvelle conversation » et des Paramètres.
    fn back_to_list(&mut self) {
        self.main.set_view("list".into());
        self.contact_model.set_vec(Vec::new());
    }

    fn send_from_chat(&mut self, conv_id: &str, text: String) {
        let ready = self.connected;
        let Some(chat) = self.chats.get(conv_id) else { return };
        if !ready {
            chat.set_error(&self.main, crate::i18n::tr("Not connected to the phone: message not sent."));
            return;
        }
        chat.set_error(&self.main, "");
        chat.set_draft(&self.main, "");
        let reply_to = chat.reply_id(&self.main);
        chat.set_reply(&self.main, None);
        let conv = chat.conv.clone();
        self.send_text(conv, text, reply_to);
    }

    fn send_text(&mut self, conv: Conversation, text: String, reply_to: Option<String>) {
        self.send_as(OutgoingMessage::fresh_tmp_id(), conv, Body::Text(text), reply_to);
    }

    fn send_file(&mut self, conv: Conversation, source: Source, reply_to: Option<String>) {
        self.send_as(OutgoingMessage::fresh_tmp_id(), conv, Body::file(source), reply_to);
    }

    /// Envoie, et montre tout de suite la bulle si la conversation est ouverte.
    fn send_as(&mut self, tmp_id: String, conv: Conversation, body: Body, reply_to: Option<String>) {
        let id = conv.id.clone();
        // Sous le dernier message, même si l'horloge du PC retarde sur celle du téléphone.
        let last = self.chats.get(&id).and_then(|c| c.keys.last()).map_or(0, |k| k.0);
        let at = Timestamp::from_micros(Timestamp::now().as_micros().max(last + 1));
        let (sent_id, reply, busy) = (tmp_id.clone(), reply_to.clone(), Busy::start());
        let _ = self.cmd.send(match &body {
            Body::Text(text) => {
                Cmd::Send { tmp_id: sent_id, conv: conv.clone(), text: text.clone(), reply_to: reply, busy }
            }
            Body::File(source, _) => Cmd::SendFile {
                tmp_id: sent_id,
                conv: Box::new(conv.clone()),
                source: source.clone(),
                reply_to: reply,
                busy,
            },
        });
        self.outbox.push(Outgoing { tmp_id, conv, body, reply_to, at, accepted: false, failed: None, refused: false });
        self.show_outbox(&id);
        if let Some(chat) = self.chats.get(&id) {
            scroll_later(chat, &self.main);
        }
    }

    /// Bulles provisoires d'une conversation ouverte : ajoutées, ou mises à jour.
    fn show_outbox(&mut self, conv_id: &str) {
        let Some(chat) = self.chats.get_mut(conv_id) else { return };
        let scale = chat.window(&self.main).scale_factor();
        for o in self.outbox.iter().filter(|o| o.conv.id == conv_id) {
            upsert_in_chat(chat, &o.message(), &self.cmd, scale);
            request_local_image(chat, o, &self.cmd, scale);
        }
    }

    /// Le téléphone a enregistré un message envoyé d'ici : sa bulle provisoire s'en va.
    fn take_echo(&mut self, m: &Message) -> bool {
        let Some(i) = self.outbox.iter().position(|o| o.is(m)) else { return false };
        let o = self.outbox.remove(i);
        if let Some(chat) = self.chats.get_mut(&o.conv.id) {
            // L'image reste à l'écran en attendant celle du téléphone.
            if let Some(t) = chat.images.remove(&media_key(&o.row_id(), 0)) {
                chat.images.entry(media_key(&m.id, 0)).or_insert(t);
            }
            chat.remove_row(&o.row_id());
        }
        true
    }

    /// Message pris par le téléphone : il doit le renvoyer, enregistré, d'un instant à l'autre.
    pub fn send_accepted(&mut self, tmp_id: &str) {
        let Some(o) = self.outbox.iter_mut().find(|o| o.tmp_id == tmp_id) else { return };
        o.accepted = true;
        let wait = if matches!(o.body, Body::File(..)) { ECHO_MAX_FILE } else { ECHO_MAX };
        let tmp_id = tmp_id.to_string();
        slint::Timer::single_shot(wait, move || {
            with(|s| s.forget_echo(&tmp_id));
        });
    }

    /// Le message pris n'est jamais revenu : la conversation est relue.
    fn forget_echo(&mut self, tmp_id: &str) {
        let Some(i) = self.outbox.iter().position(|o| o.tmp_id == tmp_id && o.accepted) else { return };
        let o = self.outbox.remove(i);
        if let Some(chat) = self.chats.get_mut(&o.conv.id) {
            chat.remove_row(&o.row_id());
            let _ = self.cmd.send(Cmd::LoadMessages(o.conv.id));
        }
    }

    /// « Réessayer » sous un message pas parti.
    fn retry(&mut self, conv_id: &str, row_id: &str) {
        let connected = self.connected;
        let Some(chat) = self.chats.get_mut(conv_id) else { return };
        if !connected {
            chat.set_error(&self.main, crate::i18n::tr("Not connected to the phone: message not sent."));
            return;
        }
        chat.set_error(&self.main, "");
        let conv = chat.conv.clone();
        if let Some(tmp_id) = row_id.strip_prefix(LOCAL) {
            let Some(i) = self.outbox.iter().position(|o| o.tmp_id == tmp_id && o.failed.is_some()) else { return };
            let o = self.outbox.remove(i);
            chat.remove_row(row_id);
            // Resté sans réponse, il est peut-être parti : même identifiant, comme le fait la
            // bibliothèque entre deux essais, pour que le téléphone ne l'envoie pas deux fois.
            let tmp_id = if o.refused { OutgoingMessage::fresh_tmp_id() } else { o.tmp_id };
            self.send_as(tmp_id, conv, o.body, o.reply_to);
            return;
        }
        // Échec annoncé par le téléphone après coup : un nouveau message, l'ancien reste.
        let Some(i) = chat.keys.iter().position(|(_, id)| id == row_id) else { return };
        let Some(mut row) = chat.model.row_data(i).filter(|r| r.can_retry) else { return };
        row.can_retry = false;
        let text = row.text.to_string();
        let reply_to = (!row.quote_id.is_empty()).then(|| row.quote_id.to_string());
        let file = chat.media_at(&media_key(row_id, 0)).cloned();
        chat.model.set_row_data(i, row);
        chat.retried.insert(row_id.to_string());
        match file {
            // Repris au téléphone : le fichier d'origine n'est peut-être plus sur ce PC.
            Some(m) => self.send_file(conv, Source::Phone(Box::new(m)), reply_to),
            None => self.send_text(conv, text, reply_to),
        }
    }

    /// « Modifier » sous un message pas parti : son texte revient dans le champ, devant ce qui
    /// y est déjà. « Retirer » sous un fichier : sa bulle s'en va.
    fn edit_unsent(&mut self, conv_id: &str, row_id: &str) {
        let Some(tmp_id) = row_id.strip_prefix(LOCAL) else { return };
        let Some(chat) = self.chats.get_mut(conv_id) else { return };
        let Some(i) = self.outbox.iter().position(|o| o.tmp_id == tmp_id && o.failed.is_some()) else { return };
        let o = self.outbox.remove(i);
        chat.remove_row(row_id);
        let Body::Text(text) = o.body else {
            chat.focus_input(&self.main);
            return;
        };
        let draft = chat.draft(&self.main);
        let text = if draft.trim().is_empty() { text } else { format!("{text}\n{draft}") };
        chat.set_draft(&self.main, &text);
        match o.reply_to {
            Some(id) => self.start_reply(conv_id, &id),
            None => chat.focus_input(&self.main),
        }
    }

    /// « Répondre » : le message cité s'affiche au-dessus du champ.
    fn start_reply(&mut self, conv_id: &str, msg_id: &str) {
        let Some(chat) = self.chats.get(conv_id) else { return };
        let original = chat.model.iter().find(|r| r.id == msg_id);
        chat.set_reply(&self.main, original.as_ref());
        chat.focus_input(&self.main);
    }

    fn cancel_reply(&mut self, conv_id: &str) {
        let Some(chat) = self.chats.get(conv_id) else { return };
        chat.set_reply(&self.main, None);
        chat.focus_input(&self.main);
    }

    /// Réaction choisie dans le menu : ajoutée, changée, ou retirée si c'est déjà la nôtre. Elle
    /// s'affiche quand le téléphone renvoie le message.
    fn react(&mut self, conv_id: &str, msg_id: &str, emoji: &str) {
        let Some(chat) = self.chats.get(conv_id) else { return };
        let Some(row) = chat.model.iter().find(|r| r.id == msg_id) else { return };
        if !self.connected {
            chat.set_error(&self.main, crate::i18n::tr("Not connected to the phone."));
            return;
        }
        chat.set_error(&self.main, "");
        let op = reaction_op(&row.my_reaction, emoji);
        let _ = self.cmd.send(Cmd::React {
            conv: Box::new(chat.conv.clone()),
            msg_id: msg_id.to_string(),
            emoji: emoji.to_string(),
            op,
        });
    }

    /// Le téléphone a refusé le marquage « lu » : il sera redemandé à la prochaine occasion.
    pub fn mark_read_failed(&mut self, conv_id: &str, msg_id: &str) {
        if self.read_sent.get(conv_id).is_some_and(|m| m == msg_id) {
            self.read_sent.remove(conv_id);
        }
        // Montrée lue un peu vite (sauf si le téléphone a donné son état depuis).
        if self.read_ahead.get(conv_id).is_some_and(|m| m == msg_id) {
            self.read_ahead.remove(conv_id);
            if let Some(c) = self.convs.iter_mut().find(|c| c.id == conv_id) {
                c.unread = true;
                self.refresh_list();
            }
        }
    }

    /// Message pas parti : sa bulle le dit, avec « Réessayer » et « Modifier ». Si la personne ne
    /// l'a pas sous les yeux, une alerte la prévient ; aucune fenêtre ne s'ouvre ni ne change de
    /// conversation d'office : la suite de sa frappe partirait à quelqu'un d'autre. `refused` :
    /// refusé pour de bon, et non sans réponse.
    pub fn send_failed(&mut self, tmp_id: &str, error: &str, refused: bool) {
        // (Absent : le message est finalement arrivé.)
        let Some(o) = self.outbox.iter_mut().find(|o| o.tmp_id == tmp_id) else { return };
        o.failed = Some(error.to_string());
        o.refused = refused;
        let conv = o.conv.clone();
        self.show_outbox(&conv.id);
        if let Some(chat) = self.chats.get(&conv.id) {
            follow_later(chat, &self.main);
            if chat.looked_at(&self.main) {
                return;
            }
        }
        // (Une note « Annuler » en cours garde sa place.)
        if self.undo.is_none() {
            self.show_note(&crate::i18n::trf("Message to {} not sent", &[&conv.name]), None);
        }
        match self.chats.get(&conv.id).map(|c| &c.view) {
            Some(View::Window(w)) if w.window().is_visible() => win::flash(w.window()),
            _ if self.main.window().is_visible() => win::flash(self.main.window()),
            _ => {}
        }
        self.unsent.retain(|(c, _)| c.id != conv.id);
        self.unsent.push((conv, error.to_string()));
        self.tell_unsent();
    }

    /// Alerte du plus ancien échec d'envoi pas encore dit, si aucune autre n'est à l'écran (sinon à
    /// sa fermeture). Même en « Ne pas déranger » : c'est la suite d'un geste de la personne.
    /// Cliquer l'alerte ouvre la conversation, où attend la bulle.
    fn tell_unsent(&mut self) {
        if self.alert.as_ref().is_some_and(|a| a.window().is_visible()) {
            return;
        }
        while !self.unsent.is_empty() {
            let (conv, error) = self.unsent.remove(0);
            // Réessayé, modifié, arrivé ou vu entre-temps.
            if !self.outbox.iter().any(|o| o.conv.id == conv.id && o.failed.is_some())
                || self.chats.get(&conv.id).is_some_and(|c| c.looked_at(&self.main))
            {
                continue;
            }
            let id = Some(conv.id.clone());
            if self.settings.hide_notification_content {
                self.show_alert(id, "RCSTalk", crate::i18n::tr("Message not sent"), false, "");
            } else {
                let title = crate::i18n::trf("Message to {} not sent", &[&conv.name]);
                self.show_alert(id, &title, &error, false, "");
            }
            self.alert_unsent = Some((conv, error));
            return;
        }
    }

    /// Après une nouvelle connexion : recharge les conversations ouvertes.
    pub fn reload_open_chats(&mut self) {
        for (id, chat) in &mut self.chats {
            chat.page_asked();
            let _ = self.cmd.send(Cmd::LoadMessages(id.clone()));
        }
    }

    /// Garde la page en mémoire (elle remplace la précédente) ; la plus ancienne
    /// conversation en sort au-delà de `MSG_CACHE_MAX`.
    fn cache_page(&mut self, conv_id: &str, msgs: &[Message], older: &Option<Cursor>) {
        self.cache_order.retain(|x| x != conv_id);
        self.cache_order.push_back(conv_id.to_string());
        self.msg_cache.insert(conv_id.to_string(), CachedPage { msgs: msgs.to_vec(), older: older.clone() });
        while self.cache_order.len() > MSG_CACHE_MAX {
            if let Some(old) = self.cache_order.pop_front() {
                self.msg_cache.remove(&old);
            }
        }
    }

    /// Conversation qui vient de s'ouvrir : les messages gardés en mémoire s'affichent tout
    /// de suite, le téléphone complète ensuite.
    fn fill_from_cache(&mut self, conv_id: &str) {
        let Some(page) = self.msg_cache.get(conv_id) else { return };
        let Some(chat) = self.chats.get_mut(conv_id) else { return };
        let scale = chat.window(&self.main).scale_factor();
        upsert_batch(chat, &page.msgs, &self.cmd, scale);
        chat.from_cache = true;
        chat.page_asked();
        chat.loaded = true;
        chat.older = page.older.clone();
        chat.show_older(&self.main);
        scroll_later(chat, &self.main);
    }

    /// Chargement impossible : l'erreur s'affiche dans la conversation, qui ne reste pas
    /// cachée (elle attendait de défiler en bas).
    pub fn messages_failed(&mut self, conv_id: &str, error: &str) {
        let Some(chat) = self.chats.get(conv_id) else {
            self.set_footer(error);
            return;
        };
        chat.set_error(&self.main, error);
        follow_later(chat, &self.main);
    }

    /// Page chargée à l'avance : gardée en mémoire, ou affichée si la conversation s'est
    /// ouverte entre-temps sans rien en mémoire.
    pub fn messages_prefetched(&mut self, conv_id: &str, msgs: Vec<Message>, older: Option<Cursor>) {
        if self.chats.contains_key(conv_id) {
            self.messages_loaded(conv_id, msgs, older);
        } else {
            for m in &msgs {
                self.take_echo(m);
            }
            self.cache_page(conv_id, &msgs, &older);
        }
    }

    pub fn messages_loaded(&mut self, conv_id: &str, msgs: Vec<Message>, older: Option<Cursor>) {
        for m in &msgs {
            self.take_echo(m);
        }
        // Vue remplie depuis la mémoire : seulement les messages nouveaux ou modifiés.
        let diff: Option<Vec<Message>> = match (self.chats.get(conv_id), self.msg_cache.get(conv_id)) {
            (Some(chat), Some(page)) if chat.from_cache => {
                Some(msgs.iter().filter(|m| !page.msgs.contains(m)).cloned().collect())
            }
            _ => None,
        };
        self.cache_page(conv_id, &msgs, &older);
        // Supprimés sur le téléphone sans que RCSTalk l'ait su (coupure, conversation fermée).
        if let Some(chat) = self.chats.get_mut(conv_id) {
            for id in gone(&chat.keys, &msgs, older.is_none(), chat.asked) {
                chat.remove_row(&id);
            }
        }
        if let Some(changed) = diff {
            let Some(chat) = self.chats.get_mut(conv_id) else { return };
            let scale = chat.window(&self.main).scale_factor();
            let mut at_end = false;
            for m in &changed {
                at_end |= upsert_in_chat(chat, m, &self.cmd, scale);
            }
            // La vue suit désormais le téléphone : curseur à jour, plus de comparaison.
            chat.from_cache = false;
            chat.older = older;
            chat.show_older(&self.main);
            if at_end {
                chat.set_unseen(&self.main);
                follow_later(chat, &self.main);
            }
            self.mark_read_looked_at();
            return;
        }
        let Some(chat) = self.chats.get_mut(conv_id) else { return };
        let scale = chat.window(&self.main).scale_factor();
        let last = chat.keys.last().map(|k| k.0);
        upsert_batch(chat, &msgs, &self.cmd, scale);
        if !chat.loaded {
            chat.loaded = true;
            chat.older = older;
            chat.show_older(&self.main);
            scroll_later(chat, &self.main);
        } else {
            // Rechargée après une reconnexion : la lecture en cours n'est pas dérangée.
            if chat.keys.last().map(|k| k.0) > last {
                chat.set_unseen(&self.main);
            }
            follow_later(chat, &self.main);
        }
        self.mark_read_looked_at();
    }

    /// « Charger plus » : la page qui précède le plus ancien message affiché.
    fn load_older(&mut self, conv_id: &str) {
        let connected = self.connected;
        let Some(chat) = self.chats.get_mut(conv_id) else { return };
        let Some(cursor) = chat.older.clone() else { return };
        if chat.loading_older {
            return;
        }
        if !connected {
            chat.set_error(&self.main, crate::i18n::tr("Not connected to the phone."));
            return;
        }
        chat.set_error(&self.main, "");
        chat.loading_older = true;
        chat.show_older(&self.main);
        let _ = self.cmd.send(Cmd::LoadOlder {
            conv_id: conv_id.to_string(),
            cursor,
        });
    }

    /// Réponse à « Charger plus » ; en cas d'erreur, le curseur reste pour réessayer.
    pub fn older_loaded(&mut self, conv_id: &str, msgs: Vec<Message>, older: Option<Cursor>, error: Option<&str>) {
        let Some(chat) = self.chats.get_mut(conv_id) else { return };
        chat.loading_older = false;
        chat.older = older;
        let scale = chat.window(&self.main).scale_factor();
        upsert_batch(chat, &msgs, &self.cmd, scale);
        chat.show_older(&self.main);
        let seeking = chat.search.as_ref().is_some_and(|s| s.seeking);
        if let Some(e) = error {
            chat.set_error(&self.main, e);
            if let Some(s) = chat.search.as_mut() {
                s.seeking = false;
            }
        } else if !seeking {
            chat.keep_position_later(&self.main);
        }
        if chat.search.is_some() {
            self.search_after_older(conv_id);
        }
    }

    /// Conversation non lue et regardée (fenêtre au premier plan) : lue sur le téléphone,
    /// jusqu'à son message le plus récent. Appelé par la minuterie.
    fn mark_read_looked_at(&mut self) {
        // Hors connexion, la demande serait perdue alors que `read_sent` la croirait faite.
        if !self.connected {
            return;
        }
        for (id, chat) in &self.chats {
            let unread = self.convs.iter().any(|c| c.id == *id && c.unread);
            if !unread || !chat.looked_at(&self.main) {
                continue;
            }
            let Some(last) = chat.last_id() else { continue };
            if self.read_sent.get(id) == Some(last) {
                continue;
            }
            self.read_sent.insert(id.clone(), last.clone());
            let _ = self.cmd.send(Cmd::MarkRead {
                conv_id: id.clone(),
                msg_id: last.clone(),
            });
        }
    }

    /// « Tout marquer comme lu » (menu de l'icône) : chaque conversation non lue, jusqu'à
    /// son message le plus récent ; la liste et la pastille se mettent à jour tout de suite.
    fn mark_all_read(&mut self) {
        if !self.connected {
            return;
        }
        for c in self.convs.iter_mut().filter(|c| c.unread) {
            let last = self
                .chats
                .get(&c.id)
                .and_then(|chat| chat.last_id().cloned())
                .unwrap_or_else(|| c.latest_message_id.clone());
            if last.is_empty() {
                continue;
            }
            c.unread = false;
            self.read_ahead.insert(c.id.clone(), last.clone());
            self.read_sent.insert(c.id.clone(), last.clone());
            let _ = self.cmd.send(Cmd::MarkRead { conv_id: c.id.clone(), msg_id: last });
        }
        self.refresh_list();
    }

    /// Clic droit « Marquer comme lu » : jusqu'au message le plus récent, sans ouvrir la
    /// conversation ; son alerte se ferme.
    fn mark_conv_read(&mut self, id: &str) {
        let Some(c) = self.convs.iter().find(|c| c.id == id && c.unread) else { return };
        let last = self
            .chats
            .get(id)
            .and_then(|chat| chat.last_id().cloned())
            .unwrap_or_else(|| c.latest_message_id.clone());
        if last.is_empty() || !self.connected {
            return;
        }
        self.code_read(id, &last);
        if self.alert_conv.as_deref() == Some(id) {
            self.hide_alert();
        }
    }

    // ------------------------------------------------------------ transfert

    /// « Transférer… » : la liste s'affiche, et la conversation choisie reçoit le texte dans
    /// son champ. Rien ne part sans Entrée.
    fn start_forward(&mut self, text: &str) {
        let text = clean_text(text);
        if text.is_empty() {
            return;
        }
        self.main.set_forward_text(one_line(&text).into());
        self.main.set_forwarding(true);
        self.forward = Some(text);
        self.filter.clear();
        self.main.set_filter("".into());
        self.main.set_unread_only(false);
        self.close_inline();
        self.refresh_list();
        self.show_main();
    }

    /// Fin du transfert (conversation choisie, ou « Annuler ») : le texte, s'il y en avait un.
    fn take_forward(&mut self) -> Option<String> {
        let text = self.forward.take()?;
        self.main.set_forwarding(false);
        self.main.set_forward_text("".into());
        self.refresh_list();
        Some(text)
    }

    /// Met le texte transféré dans le champ de la conversation, après un brouillon commencé.
    fn forward_into(&mut self, conv_id: &str, text: Option<String>) {
        let Some(text) = text else { return };
        let Some(chat) = self.chats.get(conv_id) else { return };
        let draft = chat.draft(&self.main);
        if draft.trim().is_empty() {
            chat.set_draft(&self.main, &text);
        } else {
            chat.set_draft(&self.main, &format!("{draft}\n{text}"));
        }
    }

    /// Supprimé sur le téléphone : il disparaît de la conversation, de la mémoire, de la réponse
    /// en cours, de l'alerte et du code à copier.
    pub fn message_deleted(&mut self, conv_id: &str, msg_id: &str) {
        if let Some(page) = self.msg_cache.get_mut(conv_id) {
            page.msgs.retain(|x| x.id != msg_id);
        }
        self.forget_alert(conv_id, msg_id);
        if let Some(a) = self.aside.get_mut(conv_id) {
            a.reply.take_if(|r| r.0 == msg_id);
        }
        let Some(chat) = self.chats.get_mut(conv_id) else { return };
        if chat.reply_id(&self.main).as_deref() == Some(msg_id) {
            chat.set_reply(&self.main, None);
        }
        chat.remove_row(msg_id);
        if chat.search.is_some() {
            chat.show_search_status(&self.main);
        }
        follow_later(chat, &self.main);
    }

    /// Son code n'est plus proposé et son alerte se ferme (sauf si une réponse y est commencée).
    fn forget_alert(&mut self, conv_id: &str, msg_id: &str) {
        if self.list_codes.get(conv_id).is_some_and(|v| v.0 == msg_id) {
            self.list_codes.remove(conv_id);
            self.refresh_list();
        }
        if self.alert_msg.as_deref() == Some(msg_id) && self.alert.as_ref().is_some_and(|a| a.get_draft().is_empty()) {
            self.hide_alert();
        }
    }

    pub fn message_upserted(&mut self, m: Message, old: bool) {
        if m.status == MessageStatus::DELETED {
            self.message_deleted(&m.conversation_id, &m.id);
            return;
        }
        // Retiré par son auteur : la bulle reste, vide, comme sur le téléphone.
        if m.is_deleted() {
            self.forget_alert(&m.conversation_id, &m.id);
        }
        let replaced = self.take_echo(&m);
        let ts = m.timestamp.as_micros();
        let shown = self.chats.get(&m.conversation_id).is_some_and(|c| c.keys.iter().any(|(_, id)| *id == m.id));
        let known = shown || self.msg_cache.get(&m.conversation_id).is_some_and(|p| p.msgs.iter().any(|x| x.id == m.id));
        let changed = known && Timestamp::now().as_micros() - ts > KNOWN_QUIET_MICROS;
        let fresh = m.is_incoming() && !m.is_deleted() && !old && !changed;
        if let Some(page) = self.msg_cache.get_mut(&m.conversation_id) {
            // Plus ancien que la page gardée (réaction à un vieux message) : il laisserait un
            // trou entre lui et elle.
            let oldest = page.msgs.iter().map(|x| x.timestamp.as_micros()).min();
            let too_old = page.older.is_some() && oldest.is_some_and(|t| ts < t);
            match page.msgs.iter_mut().find(|x| x.id == m.id) {
                Some(x) => *x = m.clone(),
                None if too_old => {}
                None => page.msgs.push(m.clone()),
            }
            // Bornée : les plus anciens sortent, le curseur repart du plus ancien gardé.
            if page.msgs.len() > MSG_CACHE_PER_CONV {
                page.msgs.sort_by_key(|x| x.timestamp.as_micros());
                page.msgs.drain(..page.msgs.len() - MSG_CACHE_PER_CONV);
                page.older = page.msgs.first().map(|x| Cursor {
                    last_id: x.id.clone(),
                    timestamp: x.timestamp.as_micros(),
                });
            }
        }
        if fresh && let Some(code) = crate::codes::find_code(&m.text()) {
            let now = Timestamp::now().as_micros();
            self.list_codes.retain(|_, v| now - v.2 < LIST_CODE_FOR);
            self.list_codes.insert(m.conversation_id.clone(), (m.id.clone(), code, m.timestamp.as_micros()));
            self.refresh_list();
        }
        let mut looked_at = false;
        if let Some(chat) = self.chats.get_mut(&m.conversation_id) {
            let scale = chat.window(&self.main).scale_factor();
            // Plus ancien que les messages chargés : « Charger plus » l'amènera à sa place.
            let too_old = !shown && chat.older.is_some() && chat.keys.first().is_some_and(|(t, _)| ts < *t);
            if !too_old {
                let at_end = upsert_in_chat(chat, &m, &self.cmd, scale);
                if at_end && !shown && m.is_ours() && !replaced {
                    // Message envoyé à l'instant d'un autre appareil (ceux d'ici se montrent dès
                    // l'envoi) : on le voit partir.
                    scroll_later(chat, &self.main);
                } else {
                    if at_end && !shown {
                        chat.set_unseen(&self.main);
                    }
                    follow_later(chat, &self.main);
                }
            }
            looked_at = chat.looked_at(&self.main);
        }
        if fresh && !looked_at && self.notified.insert(m.id.clone()) {
            if self.notified.len() > 1000 {
                self.notified.clear();
                self.notified.insert(m.id.clone());
            }
            self.notify(&m);
        }
        if looked_at {
            self.mark_read_looked_at();
        }
    }

    pub fn set_typing(&mut self, conv_id: &str, typing: bool) {
        if typing {
            self.typing.insert(conv_id.to_string(), Instant::now());
            if !self.typing_timer.running() {
                self.typing_timer.start(slint::TimerMode::Repeated, Duration::from_secs(5), || {
                    with(|s| s.expire_typing());
                });
            }
        } else {
            self.typing.remove(conv_id);
            if self.typing.is_empty() {
                self.typing_timer.stop();
            }
        }
        if let Some(chat) = self.chats.get(conv_id) {
            chat.set_typing(&self.main, typing);
        }
        // Seule la ligne de cette conversation change.
        for i in 0..self.conv_model.row_count() {
            if let Some(mut row) = self.conv_model.row_data(i) {
                if row.id == conv_id {
                    if row.typing != typing {
                        row.typing = typing;
                        self.conv_model.set_row_data(i, row);
                    }
                    break;
                }
            }
        }
    }

    fn expire_typing(&mut self) {
        let stale: Vec<String> = self
            .typing
            .iter()
            .filter(|(_, t)| t.elapsed() > TYPING_TIMEOUT)
            .map(|(id, _)| id.clone())
            .collect();
        for id in stale {
            self.set_typing(&id, false);
        }
    }

    // ------------------------------------------------------------ pièces jointes

    /// « Ouvrir » (ou un clic sur l'image) et « Enregistrer ».
    fn open_media(&mut self, conv_id: &str, key: &str, save: bool) {
        let connected = self.connected;
        let Some(chat) = self.chats.get(conv_id) else { return };
        let Some(m) = chat.media_at(key).cloned() else { return };
        if !connected {
            chat.set_error(&self.main, crate::i18n::tr("Not connected to the phone."));
            return;
        }
        chat.set_error(&self.main, "");
        let conv_id = conv_id.to_string();
        let cmd = if save {
            Cmd::SaveMedia { conv_id, media: Box::new(m), parent: chat.parent(&self.main), busy: Busy::start() }
        } else {
            Cmd::OpenMedia { conv_id, media: Box::new(m) }
        };
        let _ = self.cmd.send(cmd);
    }

    /// Clic droit « Copier l'image » : l'image entière, téléchargée du téléphone.
    fn copy_image(&mut self, conv_id: &str, key: &str) {
        let connected = self.connected;
        let Some(chat) = self.chats.get(conv_id) else { return };
        let Some(m) = chat.media_at(key).cloned() else { return };
        if !connected {
            chat.set_error(&self.main, crate::i18n::tr("Not connected to the phone."));
            return;
        }
        chat.set_error(&self.main, "");
        let _ = self.cmd.send(Cmd::CopyImage { conv_id: conv_id.to_string(), media: Box::new(m) });
    }

    /// Image dans le presse-papiers : dit deux secondes sous la conversation.
    pub fn image_copied(&mut self, conv_id: &str) {
        let text = crate::i18n::tr("Image copied");
        self.chat_info(conv_id, text);
        let id = conv_id.to_string();
        slint::Timer::single_shot(Duration::from_secs(2), move || {
            with(|s| s.clear_info_if(&id, text));
        });
    }

    /// Trombone : choisir un fichier et l'envoyer.
    fn attach(&mut self, conv_id: &str) {
        let connected = self.connected;
        let Some(chat) = self.chats.get(conv_id) else { return };
        if !connected {
            chat.set_error(&self.main, crate::i18n::tr("Not connected to the phone: message not sent."));
            return;
        }
        chat.set_error(&self.main, "");
        let _ = self.cmd.send(Cmd::PickFile {
            conv: Box::new(chat.conv.clone()),
            parent: chat.parent(&self.main),
            busy: Busy::start(),
        });
    }

    /// Fichier choisi : il part, sauf s'il est trop gros.
    pub fn file_picked(&mut self, conv: Conversation, path: PathBuf) {
        match media::cannot_send(&path) {
            Some(e) => self.chat_error(&conv.id, &e),
            None => self.send_file(conv, Source::Path(path), None),
        }
    }

    /// Ctrl+V : une image seule dans le presse-papiers est envoyée ; du texte (même
    /// accompagné d'une image, copié d'une page web par exemple) se colle comme d'habitude.
    fn paste_image(&mut self, conv_id: &str) -> bool {
        if media::clipboard_has_text() || !media::clipboard_has_image() {
            return false;
        }
        let Some((width, height, rgba)) = media::clipboard_image() else { return false };
        let Some(chat) = self.chats.get_mut(conv_id) else { return false };
        // Rien ne part tout de suite : un Ctrl+V de trop enverrait une capture d'écran.
        chat.pending = Some(Pending::Image(Arc::new(Pasted { width, height, rgba })));
        chat.set_error(&self.main, "");
        chat.show_pending(&self.main);
        true
    }

    /// Conversation affichée à la place de la liste.
    fn shown_inline(&self) -> Option<String> {
        self.inline.clone().filter(|_| self.main.get_view() == "chat")
    }

    /// Fichiers tenus au-dessus de la conversation, ou repartis.
    fn files_over(&mut self, conv_id: &str, over: bool) {
        let Some(chat) = self.chats.get(conv_id) else { return };
        if chat.conv.read_only {
            return;
        }
        chat.set_drop_hint(&self.main, over);
        if over {
            chat.set_error(&self.main, "");
        }
    }

    /// Fichier déposé (appelé pour chacun) : ils attendent une confirmation, comme une image
    /// collée. En déposer d'autres les ajoute.
    fn file_dropped(&mut self, conv_id: &str, path: PathBuf) {
        let Some(chat) = self.chats.get_mut(conv_id) else { return };
        chat.set_drop_hint(&self.main, false);
        if chat.conv.read_only {
            return;
        }
        if let Some(e) = media::cannot_send(&path) {
            chat.set_error(&self.main, &e);
            return;
        }
        let mut files = match chat.pending.take() {
            Some(Pending::Files(f)) => f,
            _ => Vec::new(),
        };
        if !files.contains(&path) {
            files.push(path);
        }
        chat.pending = Some(Pending::Files(files));
        chat.show_pending(&self.main);
    }

    /// Texte de recherche changé : les résultats sont marqués, le plus récent est montré.
    fn search_changed(&mut self, conv_id: &str, text: &str) {
        let Some(chat) = self.chats.get_mut(conv_id) else { return };
        chat.search = Some(Search {
            query: fold(text.trim()),
            cur: None,
            seeking: false,
            pages: 0,
            before: 0,
        });
        chat.apply_search();
        let newest = chat.search_hits().last().and_then(|&i| chat.model.row_data(i)).map(|r| r.id.to_string());
        chat.show_hit(newest);
        chat.show_search_status(&self.main);
    }

    /// Résultat précédent (plus ancien) ou suivant (plus récent). Au plus ancien chargé,
    /// « précédent » remonte dans les messages plus anciens.
    fn search_step(&mut self, conv_id: &str, older: bool) {
        let Some(chat) = self.chats.get_mut(conv_id) else { return };
        let Some(s) = &chat.search else { return };
        if s.query.is_empty() || s.seeking {
            return;
        }
        let hits = chat.search_hits();
        let ids: Vec<String> = hits.iter().filter_map(|&i| chat.model.row_data(i)).map(|r| r.id.to_string()).collect();
        let pos = s.cur.as_ref().and_then(|c| ids.iter().position(|x| x == c));
        let next = if older {
            match pos {
                Some(p) if p > 0 => Some(ids[p - 1].clone()),
                None if !ids.is_empty() => ids.last().cloned(),
                _ => None,
            }
        } else {
            match pos {
                Some(p) if p + 1 < ids.len() => Some(ids[p + 1].clone()),
                None if !ids.is_empty() => ids.last().cloned(),
                _ => return,
            }
        };
        match next {
            Some(id) => {
                chat.show_hit(Some(id));
                chat.show_search_status(&self.main);
            }
            // Plus rien de plus ancien dans ce qui est chargé : on remonte.
            None => self.search_seek(conv_id),
        }
    }

    /// Remonte dans les messages plus anciens jusqu'à un nouveau résultat (au plus
    /// `SEARCH_PAGES_MAX` pages d'un coup).
    fn search_seek(&mut self, conv_id: &str) {
        let Some(chat) = self.chats.get_mut(conv_id) else { return };
        if chat.older.is_none() {
            return;
        }
        let before = chat.search_hits().len();
        let Some(s) = chat.search.as_mut() else { return };
        if s.query.is_empty() || s.seeking {
            return;
        }
        s.seeking = true;
        s.pages = 0;
        s.before = before;
        chat.show_search_status(&self.main);
        self.load_older(conv_id);
        // Pas lancé (hors connexion, déjà en cours) : la remontée s'arrête là.
        if let Some(chat) = self.chats.get_mut(conv_id)
            && !chat.loading_older
            && let Some(s) = chat.search.as_mut()
        {
            s.seeking = false;
            chat.show_search_status(&self.main);
        }
    }

    /// Une page plus ancienne est arrivée pendant une remontée : nouveau résultat montré, ou
    /// page suivante.
    fn search_after_older(&mut self, conv_id: &str) {
        let Some(chat) = self.chats.get_mut(conv_id) else { return };
        let Some(s) = &chat.search else { return };
        if !s.seeking {
            chat.show_search_status(&self.main);
            return;
        }
        let hits = chat.search_hits();
        let found = hits.len().saturating_sub(s.before);
        let pages = s.pages + 1;
        if found > 0 {
            // Les nouveaux sont les plus anciens, en tête : le plus récent d'entre eux.
            let id = chat.model.row_data(hits[found - 1]).map(|r| r.id.to_string());
            if let Some(s) = chat.search.as_mut() {
                s.seeking = false;
            }
            chat.show_hit(id);
            chat.show_search_status(&self.main);
            return;
        }
        if chat.older.is_some() && pages < SEARCH_PAGES_MAX {
            if let Some(s) = chat.search.as_mut() {
                s.pages = pages;
            }
            self.load_older(conv_id);
            return;
        }
        if let Some(s) = chat.search.as_mut() {
            s.seeking = false;
        }
        chat.show_search_status(&self.main);
    }

    /// « Ajouter à l'agenda » : Google Agenda prérempli, ou un fichier .ics ouvert par
    /// l'application d'agenda de Windows. Rien n'est ajouté sans une validation là-bas.
    fn add_to_calendar(&mut self, conv_id: &str, msg_id: &str) {
        let Some(chat) = self.chats.get(conv_id) else { return };
        let Some(i) = chat.keys.iter().position(|(_, id)| id == msg_id) else { return };
        let (Some(row), Some(at)) = (chat.model.row_data(i), local_time(chat.keys[i].0)) else { return };
        let Some(e) = crate::events::find_event(&row.text, at.naive_local()) else { return };
        let Some(entry) = crate::events::entry(&e, &chat.conv.name, &row.text) else { return };
        chat.set_error(&self.main, "");
        if self.settings.calendar == 0 {
            if let Some(url) = entry.google_url() {
                let _ = self.cmd.send(Cmd::OpenUrl(url));
            }
            return;
        }
        let ics = entry.ics(msg_id, chrono::Utc::now());
        let conv_id = conv_id.to_string();
        // Hors du fil de l'interface : l'application d'agenda peut mettre du temps à répondre.
        std::thread::spawn(move || {
            let path = media::free_temp_path("rcstalk.ics");
            let written = std::fs::create_dir_all(media::temp_dir()).and_then(|()| std::fs::write(&path, ics));
            let error = match written {
                Err(e) => e.to_string(),
                Ok(()) if win::open(&path.to_string_lossy()) => return,
                Ok(()) => crate::i18n::tr("No app opens calendar files (.ics). You can choose Google Calendar in Settings.").into(),
            };
            post(move |s| s.chat_error(&conv_id, &error));
        });
    }

    /// Clic sur la citation d'une réponse : la vue remonte au message cité, entouré un moment.
    fn show_message(&mut self, conv_id: &str, msg_id: &str) {
        let Some(chat) = self.chats.get_mut(conv_id) else { return };
        let Some(i) = chat.keys.iter().position(|(_, id)| id == msg_id) else { return };
        let Some(mut row) = chat.model.row_data(i) else { return };
        // (L'interface fait défiler quand `current` passe à vrai.)
        row.current = true;
        chat.model.set_row_data(i, row);
        let conv_id = conv_id.to_string();
        slint::Timer::single_shot(SHOW_QUOTED, move || {
            with(|s| {
                if let Some(chat) = s.chats.get_mut(&conv_id) {
                    // Il ne reste que le résultat d'une recherche ouverte.
                    chat.apply_search();
                }
            });
        });
    }

    /// Recherche fermée : plus rien de marqué.
    fn search_close(&mut self, conv_id: &str) {
        let Some(chat) = self.chats.get_mut(conv_id) else { return };
        chat.search = None;
        chat.apply_search();
        chat.show_search_status(&self.main);
    }

    /// « Envoyer » sous l'image collée ou les fichiers déposés.
    fn send_pending(&mut self, conv_id: &str) {
        let connected = self.connected;
        let Some(chat) = self.chats.get_mut(conv_id) else { return };
        if !connected {
            chat.set_error(&self.main, crate::i18n::tr("Not connected to the phone: message not sent."));
            return;
        }
        let Some(pending) = chat.pending.take() else { return };
        chat.set_pending_view(&self.main, None);
        chat.set_error(&self.main, "");
        // La réponse en cours part avec le premier fichier.
        let mut reply_to = chat.reply_id(&self.main);
        chat.set_reply(&self.main, None);
        let conv = chat.conv.clone();
        match pending {
            Pending::Image(i) => self.send_file(conv, Source::Pasted(i), reply_to),
            Pending::Files(paths) => {
                for p in paths {
                    self.send_file(conv.clone(), Source::Path(p), reply_to.take());
                }
            }
        }
    }

    /// « Annuler » : l'image collée ou les fichiers déposés sont oubliés.
    fn cancel_pending(&mut self, conv_id: &str) {
        let Some(chat) = self.chats.get_mut(conv_id) else { return };
        chat.pending = None;
        chat.set_pending_view(&self.main, None);
    }

    /// Texte discret sous la conversation (téléchargement en cours) ; vide : effacé.
    pub fn chat_info(&mut self, conv_id: &str, text: &str) {
        if let Some(chat) = self.chats.get(conv_id) {
            chat.set_info(&self.main, text);
        }
    }

    /// Efface la ligne d'information si elle dit encore `text` (rien d'autre ne l'a remplacée).
    fn clear_info_if(&mut self, conv_id: &str, text: &str) {
        let Some(chat) = self.chats.get(conv_id) else { return };
        let now = match &chat.view {
            View::Window(w) => w.get_info(),
            View::Main => self.main.get_chat_info(),
        };
        if now == text {
            chat.set_info(&self.main, "");
        }
    }

    pub fn chat_error(&mut self, conv_id: &str, text: &str) {
        match self.chats.get(conv_id) {
            Some(chat) => {
                chat.set_info(&self.main, "");
                chat.set_error(&self.main, text);
            }
            None => self.set_footer(text),
        }
    }

    /// Vignette décodée par le côté réseau.
    pub fn image_loaded(&mut self, conv_id: &str, key: &str, t: media::Thumbnail) {
        let Some(chat) = self.chats.get_mut(conv_id) else { return };
        let Some((msg_id, n)) = split_media_key(key) else { return };
        // Le petit aperçu en clair ne sert plus.
        match chat.media.get_mut(msg_id).and_then(|a| a.media.get_mut(n)) {
            Some(m) => m.inline_preview = Vec::new(),
            // Pièce jointe disparue entre-temps (message supprimé).
            None => return,
        }
        chat.images.insert(key.to_string(), Thumb { src: t.pixels, w: t.width, h: t.height, shown: None });
        let Some(i) = chat.keys.iter().position(|(_, id)| id == msg_id) else { return };
        let Some(mut item) = chat.model.row_data(i) else { return };
        decorate(chat, &mut item);
        chat.model.set_row_data(i, item);
        // La bulle a pu grandir : on reste en bas si on y était.
        follow_later(chat, &self.main);
    }

    /// La vue a changé de largeur : les images plus larges qu'elle sont refaites à sa taille.
    fn image_width(&mut self, conv_id: &str, max: f32) {
        let Some(chat) = self.chats.get_mut(conv_id) else { return };
        if max <= 0.0 || (max - chat.img_max).abs() < 1.0 {
            return;
        }
        chat.img_max = max;
        for i in 0..chat.model.row_count() {
            let Some(mut item) = chat.model.row_data(i) else { continue };
            if !chat.media.contains_key(item.id.as_str()) {
                continue;
            }
            // Les lignes des pièces jointes changent sur place ; celle du message, seulement si
            // l'heure change d'endroit.
            let below = item.time_below;
            decorate(chat, &mut item);
            if item.time_below != below {
                chat.model.set_row_data(i, item);
            }
        }
    }

    /// Vignette impossible à obtenir maintenant : redemandée à la prochaine mise à jour.
    pub fn image_failed(&mut self, conv_id: &str, key: &str) {
        if let Some(chat) = self.chats.get_mut(conv_id) {
            chat.requested.remove(key);
        }
    }

    // ------------------------------------------------------------ nouvelle conversation

    fn open_new(&mut self) {
        self.opening = None;
        self.main.set_new_query("".into());
        self.main.set_view("new".into());
        if !self.contacts_done && !self.contacts_requested && self.connected {
            self.contacts_requested = true;
            self.contacts = Some(Vec::new());
            let _ = self.cmd.send(Cmd::LoadContacts);
        }
        self.contacts_status();
        self.filter_contacts("");
    }

    /// Une page de contacts de plus ; `done` : c'était la dernière.
    pub fn add_contacts(&mut self, v: Vec<Contact>, done: bool) {
        let list = self.contacts.get_or_insert_with(Vec::new);
        list.extend(v);
        list.sort_by_cached_key(|c| fold(&c.name));
        list.dedup_by(|a, b| a.number == b.number && a.name == b.name);
        if done {
            self.contacts_done = true;
            self.contacts_requested = false;
        }
        self.contacts_status();
        let q = self.main.get_new_query().to_string();
        self.filter_contacts(&q);
    }

    fn contacts_status(&self) {
        let n = self.contacts.as_ref().map_or(0, Vec::len);
        let text = if self.contacts_done || !self.contacts_requested {
            String::new()
        } else if n == 0 {
            crate::i18n::tr("Loading contacts…").to_string()
        } else {
            crate::i18n::trf("Loading contacts… ({})", &[&n])
        };
        self.main.set_new_status(text.into());
    }

    pub fn contacts_failed(&mut self, error: &str) {
        self.contacts_requested = false;
        self.main
            .set_new_status(crate::i18n::trf("{} You can still type a number.", &[&error]).into());
    }

    fn filter_contacts(&mut self, q: &str) {
        let ql = fold(q.trim());
        let digits: String = q.chars().filter(char::is_ascii_digit).collect();
        let mut items = Vec::new();
        if looks_like_number(q) {
            items.push(ContactItem {
                name: crate::i18n::trf("Write to {}", &[&q.trim()]).into(),
                initials: "#".into(),
                number: clean_number(q).into(),
                label: "".into(),
            });
        }
        for c in self.contacts.iter().flatten() {
            if c.number.is_empty() {
                continue;
            }
            let matches = ql.is_empty()
                || fold(&c.name).contains(&ql)
                || (digits.len() >= 2
                    && c.number.chars().filter(char::is_ascii_digit).collect::<String>().contains(&digits))
                || number_matches(&c.number, q);
            if !matches {
                continue;
            }
            let label = c.formatted_number.clone().unwrap_or_else(|| c.number.clone());
            let name = if c.name.is_empty() { label.clone() } else { c.name.clone() };
            items.push(ContactItem {
                initials: initials(&name, false).into(),
                name: name.into(),
                number: c.number.as_str().into(),
                label: label.into(),
            });
            if items.len() >= 1000 {
                break;
            }
        }
        self.contact_model.set_vec(items);
    }

    /// Entrée dans « Nom ou numéro » : la première ligne proposée.
    fn start_first_contact(&mut self) {
        if let Some(row) = self.contact_model.row_data(0) {
            self.start_conversation(row.number.as_str());
        }
    }

    fn start_conversation(&mut self, number: &str) {
        self.opening = None;
        if !self.connected {
            self.main
                .set_new_status(crate::i18n::tr("Not connected to the phone.").into());
            return;
        }
        self.main.set_new_status(crate::i18n::tr("Opening the conversation…").into());
        self.last_opening += 1;
        self.opening = Some(self.last_opening);
        let _ = self.cmd.send(Cmd::NewConversation(self.last_opening, number.to_string()));
    }

    /// Conversation trouvée ou créée par le téléphone.
    pub fn conversation_opened(&mut self, request: u64, conv: Conversation) {
        let id = conv.id.clone();
        if !conv.is_deleted() {
            self.convs.retain(|x| x.id != conv.id);
            self.convs.push(conv.clone());
            self.refresh_list();
        }
        // Abandonnée, ou une autre demandée depuis : elle est dans la liste, sans prendre la place
        // de ce que fait la personne.
        if !self.still_opening(request) {
            return;
        }
        self.main.set_new_status("".into());
        self.contact_model.set_vec(Vec::new());
        self.main.set_view("list".into());
        let text = self.take_forward();
        if self.chats.contains_key(&id) {
            self.open_chat(&id);
        } else {
            self.open_conv(conv);
        }
        self.forward_into(&id, text);
    }

    pub fn conversation_failed(&mut self, request: u64, error: &str) {
        if self.still_opening(request) {
            self.main.set_new_status(error.into());
        }
    }

    /// La personne attend-elle encore la réponse à cette demande ? (Une seule fois.)
    fn still_opening(&mut self, request: u64) -> bool {
        let wanted = self.opening == Some(request);
        if wanted {
            self.opening = None;
        }
        wanted && self.main.get_view() == "new" && self.main.get_state() == "ready"
    }

    // ------------------------------------------------------------ alerte

    fn notify(&mut self, m: &Message) {
        if self.settings.muted_chats.contains(&m.conversation_id) || self.quiet() {
            return;
        }
        if self.settings.sound {
            win::play_message_sound();
        }
        if self.settings.taskbar_flash {
            match self.chats.get(&m.conversation_id).map(|c| &c.view) {
                Some(View::Window(w)) => win::flash(w.window()),
                _ if self.main.window().is_visible() => win::flash(self.main.window()),
                _ => {}
            }
        }
        if !self.settings.popup_enabled {
            return;
        }
        let conv = self.convs.iter().find(|c| c.id == m.conversation_id);
        if self.settings.hide_notification_content {
            self.show_alert(Some(m.conversation_id.clone()), "RCSTalk", crate::i18n::tr("New message"), false, "");
            return;
        }
        let mut name = conv.map(|c| c.name.clone()).unwrap_or_else(|| crate::i18n::tr("New message").into());
        if conv.is_some_and(|c| c.is_group) {
            if let Some(p) = conv
                .and_then(|c| c.participants.iter().find(|p| p.id == m.sender_id))
            {
                name = format!("{} ({name})", p.display_name());
            }
        }
        let mut text = one_line(&m.text());
        if text.is_empty() {
            text = match subject(m) {
                s if !s.is_empty() => one_line(s),
                _ if m.media().next().is_some() || m.status.is_awaiting_download() => crate::i18n::tr("[attachment]").into(),
                _ => note(m).into(),
            };
        }
        let can_reply = conv.is_some_and(|c| !c.read_only);
        let code = if m.is_ours() { None } else { crate::codes::find_code(&m.text()) };
        self.show_alert(Some(m.conversation_id.clone()), &name, &text, can_reply, code.as_deref().unwrap_or(""));
        // (L'alerte a pu être gardée pour une réponse en cours dans une autre conversation.)
        if self.alert_conv.as_deref() == Some(m.conversation_id.as_str()) {
            self.alert_msg = Some(m.id.clone());
        }
    }

    fn show_alert(&mut self, conv_id: Option<String>, name: &str, text: &str, can_reply: bool, code: &str) {
        if let Some(a) = &self.alert {
            // Réponse commencée, ou sur le point de l'être (champ cliqué, encore vide) : si l'alerte
            // changeait de conversation, la réponse partirait à quelqu'un d'autre.
            let answering = !a.get_draft().is_empty() || win::is_foreground(a.window());
            if a.window().is_visible() && self.alert_conv != conv_id && answering {
                return;
            }
            // Un échec d'envoi remplacé avant d'avoir été lu : redit ensuite.
            if let Some(u) = self.alert_unsent.take() {
                self.unsent.insert(0, u);
            }
        }
        if self.alert.is_none() {
            let Ok(a) = win::without_focus(AlertWindow::new) else { return };
            if let Some(dark) = self.theme_dark(false) {
                a.invoke_set_dark(dark);
            }
            a.on_open(|| {
                with(|s| s.alert_open());
            });
            a.on_dismiss(|| {
                with(|s| s.hide_alert());
            });
            a.on_reply(|t| {
                with(|s| s.alert_reply(t.trim()));
            });
            a.on_copy_code(|c| {
                media::copy_code(c.as_str());
                with(|s| s.alert_code_copied());
            });
            self.alert = Some(a);
        }
        let Some(a) = self.alert.as_ref().map(|a| a.clone_strong()) else { return };
        // Sans champ de réponse, un texte resté là ne se verrait plus, et bloquerait la suite.
        if self.alert_conv != conv_id || !can_reply {
            a.set_draft("".into());
        }
        a.set_name(name.into());
        a.set_text(text.into());
        a.set_can_reply(can_reply);
        a.set_code(code.into());
        self.alert_conv = conv_id;
        self.alert_msg = None;
        self.arm_alert_timer(Duration::from_secs(self.settings.popup_seconds.clamp(3, 60) as u64));

        // Sous Linux, seule une fenêtre déjà créée peut annoncer, avant de se montrer, qu'elle ne veut
        // pas du focus. Slint crée la première au tour suivant de la boucle d'événements.
        #[cfg(target_os = "linux")]
        if win::hwnd(a.window()).is_none() {
            self.reveal_alert_soon(20);
            return;
        }
        self.reveal_alert();
    }

    /// Montre l'alerte dès que sa fenêtre est créée (`tries` essais).
    #[cfg(target_os = "linux")]
    fn reveal_alert_soon(&mut self, tries: u32) {
        slint::Timer::single_shot(Duration::from_millis(50), move || {
            with(|s| {
                // Refermée entre-temps : son minuteur est arrêté.
                if !s.alert_timer.running() {
                    return;
                }
                match &s.alert {
                    Some(a) if tries > 0 && win::hwnd(a.window()).is_none() => s.reveal_alert_soon(tries - 1),
                    _ => s.reveal_alert(),
                }
            });
        });
    }

    fn reveal_alert(&mut self) {
        let Some(a) = self.alert.as_ref().map(|a| a.clone_strong()) else { return };
        #[cfg(target_os = "linux")]
        win::set_tool_window(a.window());
        show_window(&a);
        self.place_alert();
        win::set_tool_window(a.window());
        // La hauteur n'est connue qu'après la mise en page, et la première fois la fenêtre
        // elle-même n'est créée qu'au tour suivant de la boucle d'événements.
        slint::Timer::single_shot(Duration::from_millis(60), || {
            with(|s| {
                s.place_alert();
                if let Some(a) = &s.alert {
                    win::set_tool_window(a.window());
                }
            });
        });
    }

    /// En bas à droite de la zone de travail.
    fn place_alert(&mut self) {
        let Some(a) = &self.alert else { return };
        let w = a.window();
        let size = w.size();
        let margin = (12.0 * w.scale_factor()) as i32;
        let (_, _, right, bottom) = win::work_area();
        w.set_position(PhysicalPosition::new(
            right - size.width as i32 - margin,
            bottom - size.height as i32 - margin,
        ));
    }

    /// Code copié depuis l'alerte : on en a fini avec ce message. Il est marqué lu (sur le
    /// téléphone aussi) et l'alerte se ferme, après avoir montré « Copié » un instant.
    fn alert_code_copied(&mut self) {
        let (Some(conv_id), Some(msg_id)) = (self.alert_conv.clone(), self.alert_msg.clone()) else { return };
        self.code_read(&conv_id, &msg_id);
        slint::Timer::single_shot(Duration::from_millis(700), move || {
            with(|s| {
                // Une autre alerte a pu arriver entre-temps : celle-là reste.
                let writing = s.alert.as_ref().is_some_and(|a| !a.get_draft().is_empty());
                if s.alert_msg.as_deref() == Some(msg_id.as_str()) && !writing {
                    s.hide_alert();
                }
            });
        });
    }

    /// Code copié depuis la liste : comme depuis l'alerte, le message est marqué lu, et son
    /// alerte se ferme si elle est encore là.
    fn list_code_copied(&mut self, conv_id: &str) {
        let Some(c) = self.convs.iter().find(|c| c.id == conv_id) else { return };
        let (unread, msg_id) = (c.unread, c.latest_message_id.clone());
        if unread && !msg_id.is_empty() {
            self.code_read(conv_id, &msg_id);
        }
        if !msg_id.is_empty() && self.alert_msg.as_deref() == Some(msg_id.as_str()) {
            self.hide_alert();
        }
    }

    fn code_read(&mut self, conv_id: &str, msg_id: &str) {
        if !self.connected {
            return;
        }
        self.read_sent.insert(conv_id.to_string(), msg_id.to_string());
        let _ = self.cmd.send(Cmd::MarkRead { conv_id: conv_id.to_string(), msg_id: msg_id.to_string() });
        if let Some(c) = self.convs.iter_mut().find(|c| c.id == conv_id && c.unread) {
            c.unread = false;
            self.read_ahead.insert(conv_id.to_string(), msg_id.to_string());
        }
        self.refresh_list();
    }

    fn hide_alert(&mut self) {
        if let Some(a) = &self.alert {
            let _ = a.hide();
            // Sinon il reviendrait avec la prochaine alerte de la même conversation.
            a.set_draft("".into());
        }
        self.alert_unsent = None;
        self.alert_timer.stop();
        if !self.unsent.is_empty() {
            post(|s| s.tell_unsent());
        }
    }

    /// L'alerte se ferme au bout de `delay`, sauf si la souris est dessus, une réponse
    /// est en cours ou elle a le focus : nouvel essai 2 s plus tard.
    fn arm_alert_timer(&mut self, delay: Duration) {
        self.alert_timer.start(slint::TimerMode::SingleShot, delay, || {
            with(|s| {
                let keep = s.alert.as_ref().is_some_and(|a| a.get_busy() || win::is_foreground(a.window()));
                if keep {
                    s.arm_alert_timer(Duration::from_secs(2));
                } else {
                    s.hide_alert();
                }
            });
        });
    }

    fn alert_open(&mut self) {
        let conv = self.alert_conv.clone();
        // Réponse commencée : elle suit dans la conversation.
        let draft = self.alert.as_ref().map(|a| a.get_draft().to_string()).filter(|t| !t.trim().is_empty());
        self.hide_alert();
        match conv {
            Some(id) if self.chats.contains_key(&id) || self.convs.iter().any(|c| c.id == id) => {
                self.open_chat(&id);
                if draft.is_some() {
                    self.forward_into(&id, draft);
                }
            }
            // Absente de la liste (archivée entre-temps…), avec un message pas parti.
            Some(id) if self.outbox.iter().any(|o| o.conv.id == id) => {
                if let Some(c) = self.outbox.iter().find(|o| o.conv.id == id).map(|o| o.conv.clone()) {
                    self.open_conv(c);
                }
            }
            _ => self.show_main(),
        }
    }

    fn alert_reply(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        let Some(id) = self.alert_conv.clone() else { return };
        let Some(conv) = self.convs.iter().find(|c| c.id == id).cloned() else { return };
        if !self.connected {
            if let Some(a) = &self.alert {
                a.set_text(crate::i18n::tr("Not connected to the phone: message not sent.").into());
            }
            return;
        }
        self.send_text(conv, text.to_string(), None);
        if let Some(a) = &self.alert {
            a.set_draft("".into());
        }
        self.hide_alert();
    }

    // ------------------------------------------------------------ icône, minuterie

    /// Clic gauche sur l'icône : montre ou cache la fenêtre principale. Le clic donne le
    /// premier plan à la barre des tâches : « au premier plan » veut donc dire « l'était
    /// encore il y a moins de 700 ms ».
    fn tray_clicked(&mut self) {
        let w = self.main.window();
        let recent = self.main_fg_at.is_some_and(|t| t.elapsed() < Duration::from_millis(700));
        if w.is_visible() && !w.is_minimized() && (recent || win::is_foreground(w)) {
            self.save_main_geometry();
            let _ = self.main.hide();
        } else {
            self.show_main();
        }
    }

    /// Pas d'alerte en ce moment : « Ne pas déranger », ou un programme en plein écran.
    fn quiet(&self) -> bool {
        Local::now().timestamp() < self.settings.dnd_until
            || self.settings.quiet_fullscreen && win::full_screen()
    }

    /// « Ne pas déranger » jusqu'à `until` (voir `Settings::dnd_until`).
    fn set_dnd(&mut self, until: i64) {
        self.settings.dnd_until = until;
        self.settings.save();
        self.dnd_changed();
    }

    /// Montre « Ne pas déranger » dans les Paramètres et le menu de l'icône, et prévoit sa fin.
    fn dnd_changed(&mut self) {
        let now = Local::now().timestamp();
        if self.settings.dnd_until != 0 && self.settings.dnd_until <= now {
            self.settings.dnd_until = 0;
            self.settings.save();
        }
        let until = self.settings.dnd_until;
        if until == 0 || until == DND_FOREVER {
            self.dnd_timer.stop();
        } else {
            let left = Duration::from_secs((until - now) as u64 + 1);
            self.dnd_timer.start(slint::TimerMode::SingleShot, left, || {
                with(|s| s.dnd_changed());
            });
        }
        fill_dnd(&self.main.global::<Prefs>(), &self.settings);
        if let Some(w) = &self.settings_win {
            fill_dnd(&w.global::<Prefs>(), &self.settings);
        }
        self.refresh_tray(false);
    }

    /// Coupe ou rétablit les alertes d'une conversation (sur ce PC seulement).
    fn toggle_mute(&mut self, id: &str) {
        if !self.settings.muted_chats.remove(id) {
            self.settings.muted_chats.insert(id.to_string());
            if self.alert_conv.as_deref() == Some(id) {
                self.hide_alert();
            }
        }
        self.settings.save();
        self.refresh_list();
    }

    /// Messages a été ouvert dans un autre navigateur, ou la main est revenue à RCSTalk.
    pub fn set_elsewhere(&mut self, on: bool) {
        if self.elsewhere == on {
            return;
        }
        self.elsewhere = on;
        self.main.global::<Takeover>().set_active(on);
        for chat in self.chats.values() {
            if let View::Window(w) = &chat.view {
                w.global::<Takeover>().set_active(on);
            }
        }
        self.refresh_tray(false);
        if !on {
            if self.alert_conv.is_none() {
                self.hide_alert();
            }
        } else if self.settings.popup_enabled && !self.quiet() {
            // Les messages n'arrivent plus ici : à dire même si la fenêtre est cachée.
            self.show_alert(
                None,
                crate::i18n::tr("RCSTalk is paused"),
                crate::i18n::tr("Messages is open in another browser: new messages no longer arrive here."),
                false,
                "",
            );
        }
    }

    /// « Utiliser ici ».
    fn use_here(&mut self) {
        self.set_elsewhere(false);
        self.set_link(crate::i18n::tr("Connecting to the phone…"));
        let _ = self.cmd.send(Cmd::UseHere);
    }

    /// Sortie de veille : la connexion se refait (`Cmd::Wake`).
    fn woke(&mut self) {
        self.dnd_changed();
        if self.connected && !self.elsewhere {
            self.set_link(crate::i18n::tr("Connection lost, reconnecting…"));
        }
    }

    /// Flux rétabli après une coupure : les lectures signalées pendant ce temps, peut-être
    /// perdues, sont refaites.
    pub fn back_online(&mut self, link: &str) {
        self.read_sent.clear();
        self.set_link(link);
        self.mark_read_looked_at();
    }

    /// Liste et conversations ouvertes redemandées au téléphone, comme à la connexion.
    pub fn reloading(&mut self) {
        self.live.clear();
        self.read_sent.clear();
        self.set_link("");
        self.set_footer(crate::i18n::tr("Loading conversations…"));
        self.reload_open_chats();
    }

    fn menu_chosen(&mut self, id: &str) {
        match id {
            tray::MENU_OPEN => self.show_main(),
            tray::MENU_SETTINGS => self.open_settings(),
            tray::MENU_UPDATE => {
                self.show_main();
                self.update_clicked();
            }
            tray::MENU_READ_ALL => self.mark_all_read(),
            tray::MENU_DND_HOUR => self.set_dnd(Local::now().timestamp() + 3600),
            tray::MENU_DND_MORNING => self.set_dnd(next_morning(Local::now())),
            tray::MENU_DND_ON => self.set_dnd(DND_FOREVER),
            tray::MENU_DND_OFF => self.set_dnd(0),
            tray::MENU_QUIT => self.quit(),
            _ => {
                if let Some(conv) = id.strip_prefix(tray::MENU_CONV) {
                    let conv = conv.to_string();
                    self.open_chat(&conv);
                }
            }
        }
    }

    /// Une autre fenêtre (de RCSTalk ou non) passe au premier plan.
    fn foreground_changed(&mut self, hwnd: isize) {
        let main = win::hwnd(self.main.window()).map_or(0, |h| h as isize);
        if main != 0 && self.last_foreground == main && hwnd != main {
            self.main_fg_at = Some(Instant::now());
        }
        self.last_foreground = hwnd;
        // La barre des tâches a pu changer de couleur (Paramètres de Windows).
        if self.settings.monochrome_icon {
            self.refresh_tray(false);
        }
        self.mark_read_looked_at();
    }

    fn update_tray(&mut self) {
        self.refresh_tray(false);
    }

    /// `force` : menu reconstruit même sans changement (langue).
    fn refresh_tray(&mut self, force: bool) {
        let dnd = (self.settings.dnd_until != 0).then(|| match dnd_end(self.settings.dnd_until) {
            Some(end) => crate::i18n::trf("Do not disturb until {}", &[&end]),
            None => crate::i18n::tr("Do not disturb").to_string(),
        });
        let Some(tray) = &mut self.tray else { return };
        let unread = self.convs.iter().filter(|c| c.unread).count();
        tray.set_look(
            self.settings.monochrome_icon,
            self.settings.unread_dot && unread > 0,
            unread,
            if self.elsewhere { Some(crate::i18n::tr("RCSTalk is paused")) } else { dnd.as_deref() },
        );
        // « Cacher expéditeur et contenu » : pas de noms dans le menu non plus.
        let recent = if self.settings.hide_notification_content { 0 } else { TRAY_RECENT };
        // Les dernières actives, pas les épinglées.
        let mut convs: Vec<&Conversation> = self.convs.iter().collect();
        convs.sort_by_key(|c| std::cmp::Reverse(c.last_activity.as_micros()));
        let entries = convs
            .into_iter()
            .take(recent)
            .map(|c| {
                let name = one_line(&c.name);
                let label = if c.unread { crate::i18n::trf("{} (unread)", &[&name]) } else { name };
                (c.id.clone(), label)
            })
            .collect();
        tray.set_menu(entries, self.update.clone(), dnd, force);
    }

    // ------------------------------------------------------------ nouvelle version

    /// GitHub annonce une version plus récente. Le réglage a pu être décoché entre-temps ; une
    /// version en cours d'installation passe d'abord.
    pub fn update_available(&mut self, version: &str) {
        let installing = matches!(self.update_step, UpdateStep::Downloading(_) | UpdateStep::Ready);
        if self.settings.check_updates && !installing {
            self.update = Some(version.to_string());
            self.update_check = "";
            self.update_step = UpdateStep::Offered;
            self.show_update();
        }
    }

    /// « Vérifier maintenant » dans les Paramètres.
    fn check_updates_now(&mut self) {
        if self.update_check != "checking" {
            self.update_check = "checking";
            self.fill_update();
            updates::check_now();
        }
    }

    /// Réponse à « Vérifier maintenant ». `None` : GitHub n'a pas répondu ; `Some(None)` : rien de
    /// plus récent. Demandée par la personne, la version est montrée même si elle l'avait fermée.
    pub fn update_checked(&mut self, newer: Option<Option<String>>) {
        self.update_check = match newer {
            // Trouvée entre-temps par la vérification quotidienne.
            None | Some(None) if self.update.is_some() => "",
            None => "failed",
            Some(None) => "current",
            Some(Some(v)) => {
                let installing = matches!(self.update_step, UpdateStep::Downloading(_) | UpdateStep::Ready);
                if !installing {
                    if self.settings.dismissed_update == v {
                        self.settings.dismissed_update.clear();
                        self.settings.save();
                    }
                    self.update = Some(v);
                    self.update_step = UpdateStep::Offered;
                    self.show_update();
                }
                ""
            }
        };
        self.fill_update();
    }

    /// Mise à jour, au bas des Paramètres (vue de la fenêtre principale et fenêtre à part).
    fn fill_update(&self) {
        let (step, percent) = match self.update_step {
            UpdateStep::Offered => ("offered", 0),
            UpdateStep::Downloading(percent) => ("downloading", percent),
            UpdateStep::Ready => ("ready", 100),
            UpdateStep::Failed => ("failed", 0),
        };
        let fill = |p: Prefs| {
            p.set_update_check(self.update_check.into());
            p.set_update_version(self.update.as_deref().unwrap_or_default().into());
            p.set_update_step(step.into());
            p.set_update_percent(percent);
        };
        fill(self.main.global::<Prefs>());
        if let Some(w) = &self.settings_win {
            fill(w.global::<Prefs>());
        }
    }

    /// Ligne en haut de la liste (sauf si elle a été fermée pour cette version) et menu.
    fn show_update(&mut self) {
        let offered = self.update_step == UpdateStep::Offered;
        let shown = self.update.as_deref().filter(|v| !offered || *v != self.settings.dismissed_update);
        let step = match self.update_step {
            UpdateStep::Offered => "offered",
            UpdateStep::Downloading(percent) => {
                self.main.set_update_percent(percent);
                "downloading"
            }
            UpdateStep::Ready => "ready",
            UpdateStep::Failed => "failed",
        };
        self.main.set_update_step(step.into());
        self.main.set_update_version(shown.unwrap_or_default().into());
        self.fill_update();
        self.refresh_tray(false);
    }

    /// Bouton de la ligne, ou menu de l'icône : télécharge la nouvelle version, puis RCSTalk
    /// redémarre seul. Après un échec : sa page sur GitHub, pour la prendre à la main.
    fn update_clicked(&mut self) {
        let Some(version) = self.update.clone() else { return };
        match self.update_step {
            UpdateStep::Offered => {
                self.update_step = UpdateStep::Downloading(0);
                self.show_update();
                updates::install(&version);
            }
            UpdateStep::Downloading(_) => {}
            UpdateStep::Ready => self.restart_updated(),
            UpdateStep::Failed => self.open_update(),
        }
    }

    pub fn update_progress(&mut self, percent: i32) {
        self.update_step = UpdateStep::Downloading(percent);
        self.main.set_update_percent(percent);
        self.fill_update();
    }

    /// La nouvelle version est prête : elle démarre, sauf si cela coupait quelque chose. Le
    /// bouton « Redémarrer » attend alors.
    pub fn update_ready(&mut self) {
        self.update_step = UpdateStep::Ready;
        if self.restart_would_lose() {
            self.show_update();
        } else {
            self.restart_updated();
        }
    }

    pub fn update_failed(&mut self, error: &str) {
        updates::log_failure(error);
        self.update_step = UpdateStep::Failed;
        self.show_update();
    }

    fn restart_updated(&mut self) {
        match updates::replace_and_start() {
            Ok(()) => self.quit(),
            Err(e) => self.update_failed(&e.to_string()),
        }
    }

    /// Un envoi est en cours, ou un message est commencé ou pas parti quelque part.
    fn restart_would_lose(&self) -> bool {
        let written = |t: &str| !t.trim().is_empty();
        backend::busy()
            || !self.outbox.is_empty()
            || self.drafts.values().any(|t| written(t))
            // (Disparue de la liste, elle ne peut plus être rouverte.)
            || self.convs.iter().any(|c| self.aside.get(&c.id).is_some_and(|a| a.pending.is_some()))
            || self.chats.values().any(|c| c.pending.is_some() || written(&c.draft(&self.main)))
            || self.alert.as_ref().is_some_and(|a| a.window().is_visible() && written(&a.get_draft()))
    }

    fn open_update(&mut self) {
        if let Some(url) = self.update.as_deref().and_then(updates::page) {
            win::open(&url);
        }
    }

    fn dismiss_update(&mut self) {
        if let Some(v) = &self.update {
            self.settings.dismissed_update = v.clone();
            self.settings.save();
            self.update_step = UpdateStep::Offered;
        }
        self.show_update();
    }

    /// Thème choisi, appliqué à une fenêtre (0 : celui de Windows, laissé tel quel à
    /// la création ; `now` : appliqué même à 0, après un changement de réglage).
    fn theme_dark(&self, now: bool) -> Option<bool> {
        match self.settings.theme {
            1 => Some(false),
            2 => Some(true),
            _ if now => Some(win::system_dark()),
            _ => None,
        }
    }

    fn apply_theme(&self, now: bool) {
        win::set_menu_theme(self.settings.theme);
        let Some(dark) = self.theme_dark(now) else { return };
        self.main.invoke_set_dark(dark);
        for chat in self.chats.values() {
            if let View::Window(w) = &chat.view {
                w.invoke_set_dark(dark);
            }
        }
        if let Some(w) = &self.settings_win {
            w.invoke_set_dark(dark);
        }
        if let Some(a) = &self.alert {
            a.invoke_set_dark(dark);
        }
    }

    // ------------------------------------------------------------ paramètres

    /// Dans la fenêtre principale, ou dans une fenêtre à part si les conversations
    /// s'ouvrent chacune dans la leur.
    fn open_settings(&mut self) {
        let paired = self.main.get_state() == "ready";
        // La réponse d'une ancienne vérification ne vaut plus rien.
        if self.update_check != "checking" {
            self.update_check = "";
        }
        if self.settings.conversations_in_windows {
            if self.settings_win.is_none() {
                let Ok(w) = SettingsWindow::new() else { return };
                if let Some(dark) = self.theme_dark(false) {
                    w.invoke_set_dark(dark);
                }
                let p = w.global::<Prefs>();
                p.on_changed(|| {
                    with(|s| s.settings_changed(true));
                });
                p.on_unpair(|| {
                    with(|s| s.unpair());
                });
                p.on_check_now(|| {
                    with(|s| s.check_updates_now());
                });
                p.on_install_update(|| {
                    with(|s| s.update_clicked());
                });
                self.settings_win = Some(w);
            }
            let Some(w) = &self.settings_win else { return };
            fill_prefs(&w.global::<Prefs>(), &self.settings, paired);
            show_window(w);
            win::bring_to_front(w.window());
        } else {
            fill_prefs(&self.main.global::<Prefs>(), &self.settings, paired);
            self.main.set_view("settings".into());
            self.show_main();
        }
        self.fill_update();
    }

    /// Un réglage a changé, dans la fenêtre à part (`in_window`) ou dans la principale.
    fn settings_changed(&mut self, in_window: bool) {
        let checked = self.settings.check_updates;
        let (old_lang, old_theme) = (self.settings.language.clone(), self.settings.theme);
        match (&self.settings_win, in_window) {
            (Some(w), true) => read_prefs(&w.global::<Prefs>(), &mut self.settings),
            _ => read_prefs(&self.main.global::<Prefs>(), &mut self.settings),
        }
        let st = &self.settings;
        if st.start_with_windows != win::starts_with_windows() {
            win::set_start_with_windows(st.start_with_windows);
        }
        if st.tray_enabled && self.tray.is_none() {
            self.tray = Tray::new(st.monochrome_icon, false);
        } else if !st.tray_enabled {
            self.tray = None;
        }
        updates::set_enabled(self.settings.check_updates);
        // Une mise à jour déjà demandée va au bout.
        // (Seulement quand le réglage vient d'être coupé : « Vérifier maintenant » marche sans lui.)
        if checked && !self.settings.check_updates && matches!(self.update_step, UpdateStep::Offered | UpdateStep::Failed) {
            self.update = None;
            self.update_check = "";
            self.main.set_update_version("".into());
            self.fill_update();
        }
        self.settings.save();
        // L'autre affichage des réglages reste à jour.
        let paired = self.main.get_state() == "ready";
        if in_window {
            fill_prefs(&self.main.global::<Prefs>(), &self.settings, paired);
        } else if let Some(w) = &self.settings_win {
            fill_prefs(&w.global::<Prefs>(), &self.settings, paired);
        }
        let lang_changed = self.settings.language != old_lang;
        if lang_changed {
            crate::i18n::set(&self.settings.language);
            self.refresh_list();
            for chat in self.chats.values() {
                label_rows(chat, 0..chat.keys.len());
            }
        }
        // Plus d'icône ni de fenêtre : l'application serait injoignable.
        if self.tray.is_none() && !self.main.window().is_visible() {
            self.show_main();
        }
        if self.settings.theme != old_theme {
            self.apply_theme(true);
        }
        self.refresh_tray(lang_changed);
        self.dnd_changed();
        if self.main.window().is_visible() {
            let hide = self.off_taskbar();
            win::set_in_taskbar(self.main.window(), !hide);
        }
        self.main_on_top_menu();
        if lang_changed {
            for chat in self.chats.values() {
                if let View::Window(w) = &chat.view {
                    win::set_on_top_menu(w.window(), w.get_pinned(), crate::i18n::tr("Always on top"));
                }
            }
        }
    }

    fn set_paired(&self, paired: bool) {
        self.main.global::<Prefs>().set_paired(paired);
        if let Some(w) = &self.settings_win {
            w.global::<Prefs>().set_paired(paired);
        }
    }

    fn unpair(&mut self) {
        if let Some(w) = &self.settings_win {
            let _ = w.hide();
        }
        self.main.set_view("list".into());
        let _ = self.cmd.send(Cmd::Unpair);
    }
}

/// « Ne pas déranger » dans les Paramètres, avec sa fin s'il en a une.
fn fill_dnd(p: &Prefs, st: &Settings) {
    let on = st.dnd_until != 0;
    let end = if on { dnd_end(st.dnd_until) } else { None };
    p.set_do_not_disturb(on);
    p.set_dnd_note(end.map(|end| crate::i18n::trf("Until {}", &[&end])).unwrap_or_default().into());
}

/// Heure de fin de « Ne pas déranger » (`None` : sans fin prévue).
fn dnd_end(until: i64) -> Option<String> {
    if until == DND_FOREVER {
        return None;
    }
    Local.timestamp_opt(until, 0).single().map(|t| t.format("%H:%M").to_string())
}

/// Le prochain 8 h du matin après `now`, en secondes Unix.
fn next_morning(now: chrono::DateTime<Local>) -> i64 {
    let eight = chrono::NaiveTime::from_hms_opt(8, 0, 0).unwrap_or_default();
    let mut day = now.date_naive();
    if now.time() >= eight {
        day = day.succ_opt().unwrap_or(day);
    }
    let at = day.and_time(eight).and_local_timezone(Local).earliest();
    at.map_or(now.timestamp() + 8 * 3600, |t| t.timestamp())
}

fn fill_prefs(p: &Prefs, st: &Settings, paired: bool) {
    p.set_version(concat!("v", env!("CARGO_PKG_VERSION")).into());
    p.set_on_windows(cfg!(windows));
    p.set_conversations_in_windows(st.conversations_in_windows);
    p.set_main_on_top(st.main_on_top);
    p.set_start_with_windows(win::starts_with_windows());
    p.set_start_in_tray(st.start_in_tray);
    p.set_tray_enabled(st.tray_enabled);
    p.set_monochrome_icon(st.monochrome_icon);
    p.set_unread_dot(st.unread_dot);
    p.set_hide_from_taskbar(st.hide_from_taskbar);
    p.set_popup_enabled(st.popup_enabled);
    p.set_popup_seconds(st.popup_seconds as i32);
    p.set_hide_notification_content(st.hide_notification_content);
    p.set_sound(st.sound);
    p.set_taskbar_flash(st.taskbar_flash);
    p.set_quiet_fullscreen(st.quiet_fullscreen);
    fill_dnd(p, st);
    p.set_check_updates(st.check_updates);
    p.set_paired(paired);
    p.set_confirm_unpair(false);
    p.set_language(crate::i18n::index(&st.language) as i32);
    p.set_theme(st.theme);
    p.set_calendar(st.calendar);
}

fn read_prefs(p: &Prefs, st: &mut Settings) {
    st.conversations_in_windows = p.get_conversations_in_windows();
    st.main_on_top = p.get_main_on_top();
    st.start_with_windows = p.get_start_with_windows();
    st.start_in_tray = p.get_start_in_tray();
    st.tray_enabled = p.get_tray_enabled();
    st.monochrome_icon = p.get_monochrome_icon();
    st.unread_dot = p.get_unread_dot();
    st.hide_from_taskbar = p.get_hide_from_taskbar();
    st.popup_enabled = p.get_popup_enabled();
    st.popup_seconds = p.get_popup_seconds().clamp(3, 60) as u32;
    st.hide_notification_content = p.get_hide_notification_content();
    st.sound = p.get_sound();
    st.taskbar_flash = p.get_taskbar_flash();
    st.quiet_fullscreen = p.get_quiet_fullscreen();
    // Coché ou décoché ici ; sinon, une pause choisie dans le menu de l'icône garde sa fin.
    let dnd = p.get_do_not_disturb();
    if dnd != (st.dnd_until != 0) {
        st.dnd_until = if dnd { DND_FOREVER } else { 0 };
    }
    st.check_updates = p.get_check_updates();
    let i = (p.get_language().max(0) as usize).min(crate::i18n::LANGUAGES.len() - 1);
    st.language = crate::i18n::LANGUAGES[i].to_string();
    st.theme = p.get_theme().clamp(0, 2);
    st.calendar = p.get_calendar().clamp(0, 1);
}

/// Ajoute ou met à jour un message ; vrai s'il a été ajouté en bas.
fn upsert_in_chat(chat: &mut Chat, m: &Message, cmd: &UnboundedSender<Cmd>, scale: f32) -> bool {
    if hidden(m) {
        chat.remove_row(&m.id);
        return false;
    }
    let mut item = prepare_item(chat, m, cmd, scale);
    if !item.quote_id.is_empty() {
        let original = chat.model.iter().find(|r| r.id == item.quote_id);
        fill_quote(&mut item, original.as_ref(), &chat.conv);
    }
    let ts = m.timestamp.as_micros();
    if let Some(i) = chat.keys.iter().position(|(_, id)| *id == m.id) {
        if chat.keys[i].0 == ts {
            chat.model.set_row_data(i, item);
            label_rows(chat, i.saturating_sub(1)..i + 2);
            return false;
        }
        // L'horodatage a changé (envoi confirmé) : le message change de place.
        chat.keys.remove(i);
        chat.model.remove(i);
        label_rows(chat, i.saturating_sub(1)..i + 1);
    }
    let pos = chat.keys.partition_point(|(t, _)| *t <= ts);
    chat.keys.insert(pos, (ts, m.id.clone()));
    chat.model.insert(pos, item);
    label_rows(chat, pos.saturating_sub(1)..pos + 2);
    pos + 1 == chat.keys.len()
}

/// Ligne d'un message, pièces jointes mémorisées et vignettes demandées.
fn prepare_item(chat: &mut Chat, m: &Message, cmd: &UnboundedSender<Cmd>, scale: f32) -> MsgItem {
    // Rien à montrer : pas de « Réception… » pour une pièce jointe que personne ne reçoit.
    let media: Vec<Media> =
        if note(m).is_empty() { m.media().map(|(_, x)| x.clone()).collect() } else { Vec::new() };
    let n = media.len();
    chat.forget_media(&m.id, n);
    if n > 0 {
        match chat.media.get_mut(&m.id) {
            Some(a) => a.media = media,
            None => {
                chat.media.insert(m.id.clone(), Attached { media, rows: Rc::new(VecModel::default()) });
            }
        }
        for i in 0..n {
            request_image(chat, &media_key(&m.id, i), cmd, scale);
        }
    }
    let mut item = msg_item(m, &chat.conv);
    item.can_retry &= !chat.retried.contains(&m.id);
    decorate(chat, &mut item);
    if let Some(s) = &chat.search
        && !s.query.is_empty()
    {
        item.hit = fold(&item.text).contains(&s.query);
        item.current = item.hit && s.cur.as_deref() == Some(item.id.as_str());
    }
    item
}

/// Page de messages (ouverture, « Charger plus », reconnexion) : fusionnée avec les lignes
/// déjà affichées, triée, datée en une passe, puis donnée au modèle d'un coup.
fn upsert_batch(chat: &mut Chat, msgs: &[Message], cmd: &UnboundedSender<Cmd>, scale: f32) {
    if msgs.is_empty() {
        return;
    }
    let hide: HashSet<&str> = msgs.iter().filter(|m| hidden(m)).map(|m| m.id.as_str()).collect();
    for id in &hide {
        chat.forget_media(id, 0);
    }
    let mut rows: Vec<(i64, String, MsgItem)> = chat
        .keys
        .iter()
        .cloned()
        .zip(chat.model.iter())
        .map(|((t, id), item)| (t, id, item))
        .filter(|r| !hide.contains(r.1.as_str()))
        .collect();
    let mut index: HashMap<String, usize> = rows.iter().enumerate().map(|(i, r)| (r.1.clone(), i)).collect();
    for m in msgs.iter().filter(|m| !hide.contains(m.id.as_str())) {
        let item = prepare_item(chat, m, cmd, scale);
        let ts = m.timestamp.as_micros();
        match index.get(&m.id) {
            Some(&i) => rows[i] = (ts, m.id.clone(), item),
            None => {
                index.insert(m.id.clone(), rows.len());
                rows.push((ts, m.id.clone(), item));
            }
        }
    }
    // Tri stable : à horodatage égal, l'ordre d'arrivée est gardé.
    rows.sort_by_key(|r| r.0);
    chat.keys = rows.iter().map(|r| (r.0, r.1.clone())).collect();
    let mut items: Vec<MsgItem> = rows.into_iter().map(|r| r.2).collect();
    // Réponses : le message cité vient peut-être d'arriver (« Charger plus »).
    for i in 0..items.len() {
        if items[i].quote_id.is_empty() {
            continue;
        }
        let original = items.iter().find(|o| o.id == items[i].quote_id).cloned();
        fill_quote(&mut items[i], original.as_ref(), &chat.conv);
    }
    let today = Local::now().date_naive();
    for i in 0..items.len() {
        let prev = i.checked_sub(1).map(|p| chat.keys[p].0);
        let next = items.get(i + 1).map(|nx| (chat.keys[i + 1].0, nx));
        let (day, time) = labels(chat.keys[i].0, &items[i], prev, next, today);
        set_labels(&mut items[i], day, time);
    }
    chat.model.set_vec(items);
}

/// Demande la vignette d'une image reçue, une fois par état du média.
fn request_image(chat: &mut Chat, key: &str, cmd: &UnboundedSender<Cmd>, scale: f32) {
    let Some(m) = chat.media_at(key) else { return };
    if !m.mime_type().starts_with("image/") || m.availability() == MediaAvailability::Pending {
        return;
    }
    let print = format!("{}|{}|{}", m.media_id, m.preview_id, m.inline_preview.len());
    if chat.requested.get(key) == Some(&print) {
        return;
    }
    let media = Box::new(m.clone());
    chat.requested.insert(key.to_string(), print);
    let _ = cmd.send(Cmd::FetchImage { conv_id: chat.conv.id.clone(), key: key.to_string(), media, scale });
}

/// Question posée avant de ranger une conversation, et le bouton qui le confirme.
fn tidy_question(name: &str, op: ConversationOp) -> (String, &'static str) {
    use crate::i18n::{tr, trf};
    match op {
        ConversationOp::Block => (
            trf("Block {}? You will no longer receive their messages. Only your phone can unblock them.", &[&name]),
            tr("Block"),
        ),
        ConversationOp::DeleteForever => (
            trf("Your phone refused to move it to the trash. Delete the conversation with {} for good?", &[&name]),
            tr("Delete"),
        ),
        _ => (
            trf("Delete the conversation with {}? It goes to the trash on your phone.", &[&name]),
            tr("Delete"),
        ),
    }
}

/// État d'une conversation une fois rangée.
fn tidied_status(op: ConversationOp) -> ConversationStatus {
    match op {
        ConversationOp::Archive => ConversationStatus::Archived,
        ConversationOp::Unarchive | ConversationOp::Unblock => ConversationStatus::Active,
        ConversationOp::MoveToTrash => ConversationStatus::Trash,
        ConversationOp::DeleteForever => ConversationStatus::Deleted,
        ConversationOp::Block | ConversationOp::BlockAndReport => ConversationStatus::Blocked,
    }
}

/// Demande la vignette d'une image en partance qui vient de ce PC, une fois.
fn request_local_image(chat: &mut Chat, o: &Outgoing, cmd: &UnboundedSender<Cmd>, scale: f32) {
    let Body::File(source, m) = &o.body else { return };
    if matches!(source, Source::Phone(_)) || !m.mime_type().starts_with("image/") {
        return;
    }
    let key = media_key(&o.row_id(), 0);
    if chat.requested.insert(key.clone(), String::new()).is_none() {
        let _ = cmd.send(Cmd::LocalImage { conv_id: o.conv.id.clone(), key, source: source.clone(), scale });
    }
}

/// Image trop étroite pour porter l'heure (en points) : elle va dessous.
const TIME_ON_IMAGE_MIN: f32 = 110.0;
/// Largeur en plus avec le cadenas (3 + 12).
const LOCK_WIDTH: f32 = 15.0;

/// Pièces jointes d'une ligne, d'après la mémoire de la conversation.
fn decorate(chat: &mut Chat, item: &mut MsgItem) {
    // Sans texte, l'heure va sur la dernière pièce jointe, ou dessous si elle n'y tient pas.
    item.time_below = item.text.is_empty();
    let Some(a) = chat.media.get(item.id.as_str()) else {
        item.media = ModelRc::default();
        return;
    };
    for (n, m) in a.media.iter().enumerate() {
        let key = media_key(item.id.as_str(), n);
        let mime = m.mime_type();
        let pending = m.availability() == MediaAvailability::Pending;
        // Un fichier qui part d'ici n'est pas « en réception ».
        let coming = pending && !is_local(item.id.as_str());
        let mut row = MediaItem {
            can_open: !pending && media::can_open(mime),
            last: n + 1 == a.media.len(),
            ..Default::default()
        };
        if mime.starts_with("image/") {
            row.kind = "image".into();
            let (w, h) = match chat.images.get_mut(&key) {
                Some(t) => {
                    let (img, w, h) = t.fit(chat.img_max);
                    row.image = img;
                    row.has_image = true;
                    (w, h)
                }
                None => {
                    let d = m.dimensions.as_ref();
                    media::display_size(d.map_or(0.0, |d| d.width as f32), d.map_or(0.0, |d| d.height as f32))
                }
            };
            row.img_w = w;
            row.img_h = h;
            row.file = if coming { crate::i18n::tr("Receiving…") } else { crate::i18n::tr("Image") }.into();
        } else {
            row.kind = "file".into();
            row.file = media::file_label(m, coming).into();
        }
        if row.last {
            let min = TIME_ON_IMAGE_MIN + if item.encrypted { LOCK_WIDTH } else { 0.0 };
            item.time_below = item.text.is_empty() && row.kind == "image" && row.img_w < min;
        }
        row.key = key.into();
        if n >= a.rows.row_count() {
            a.rows.push(row);
        } else if a.rows.row_data(n).as_ref() != Some(&row) {
            a.rows.set_row_data(n, row);
        }
    }
    while a.rows.row_count() > a.media.len() {
        a.rows.remove(a.rows.row_count() - 1);
    }
    item.media = ModelRc::from(a.rows.clone());
}

/// Lien cliqué dans une bulle : une adresse web s'ouvre, un e-mail ou un numéro se copie
/// (« Copié : … » deux secondes sous la conversation).
fn media_open_link(conv: Option<String>, link: &str) {
    if let Some(msg_id) = link.strip_prefix(EVENT_LINK) {
        if let Some(id) = conv {
            with(|s| s.add_to_calendar(&id, msg_id));
        }
        return;
    }
    if let Some(value) = link.strip_prefix(media::COPY_LINK) {
        media::copy_text(value);
        if let Some(id) = conv {
            let text = crate::i18n::trf("Copied: {}", &[&value]);
            with(|s| s.chat_info(&id, &text));
            slint::Timer::single_shot(Duration::from_secs(2), move || {
                with(|s| s.clear_info_if(&id, &text));
            });
        }
        return;
    }
    if let Some(url) = media::web_url(link) {
        with(|s| {
            let _ = s.cmd.send(Cmd::OpenUrl(url));
        });
    }
}

/// Appelle la conversation affichée dans la fenêtre principale, une fois le clic en cours
/// terminé : le menu se referme d'abord (il rend le clavier à ce qui l'avait), et l'état n'est
/// jamais emprunté deux fois.
fn later_inline(f: impl FnOnce(&mut State, &str) + 'static) {
    slint::Timer::single_shot(Duration::ZERO, move || {
        with(|s| {
            if let Some(id) = s.inline.clone() {
                f(s, &id);
            }
        });
    });
}

/// Pareil, pour une conversation dans sa propre fenêtre.
fn later_in(conv_id: &str, f: impl FnOnce(&mut State, &str) + 'static) {
    let id = conv_id.to_string();
    slint::Timer::single_shot(Duration::ZERO, move || {
        with(|s| f(s, &id));
    });
}

/// Événements de Windows pris avant Slint, pour une fenêtre de conversation (`None` : la
/// principale, pour celle qu'elle affiche) : fichiers glissés, que Slint ne transmet pas encore
/// (un événement par fichier), et touches qui valent où que soit le curseur, même nulle part.
fn watch_window(w: &slint::Window, conv_id: Option<String>) {
    use slint::winit_030::winit::event::{ElementState, WindowEvent};
    use slint::winit_030::winit::keyboard::{Key, ModifiersState, NamedKey};
    use slint::winit_030::{EventResult, WinitWindowAccessor};
    let mut mods = ModifiersState::empty();
    w.on_winit_window_event(move |_, e| {
        let (over, file) = match e {
            WindowEvent::HoveredFile(_) => (true, None),
            WindowEvent::HoveredFileCancelled => (false, None),
            WindowEvent::DroppedFile(p) => (false, Some(p.clone())),
            WindowEvent::ModifiersChanged(m) => {
                mods = m.state();
                return EventResult::Propagate;
            }
            WindowEvent::KeyboardInput { event, is_synthetic: false, .. }
                if event.state == ElementState::Pressed && !event.repeat =>
            {
                let taken = match &event.logical_key {
                    Key::Named(NamedKey::Escape) if mods.is_empty() => try_with(|s| s.escape(conv_id.as_deref())),
                    Key::Character(c) if mods == ModifiersState::CONTROL && c.eq_ignore_ascii_case("n") => {
                        try_with(|s| s.new_asked())
                    }
                    _ => None,
                };
                return if taken == Some(true) { EventResult::PreventDefault } else { EventResult::Propagate };
            }
            _ => return EventResult::Propagate,
        };
        // La conversation affichée au moment du dépôt, pas à celui, un peu plus tard, du traitement.
        let shown = match &conv_id {
            Some(id) => Some(Some(id.clone())),
            None => try_with(|s| s.shown_inline()),
        };
        slint::Timer::single_shot(Duration::ZERO, move || {
            with(|s| {
                let Some(id) = shown.unwrap_or_else(|| s.shown_inline()) else { return };
                match file {
                    Some(p) => s.file_dropped(&id, p),
                    None => s.files_over(&id, over),
                }
            });
        });
        EventResult::Propagate
    });
}

/// « Transférer… » choisi : traité une fois le menu refermé, car la conversation affichée
/// laisse la place à la liste.
fn forward_later(text: slint::SharedString) {
    slint::Timer::single_shot(Duration::ZERO, move || {
        with(|s| s.start_forward(&text));
    });
}

/// « Rechercher sur le Web » : Slint ne donne le texte sélectionné que par le presse-papiers.
/// Appelé avant la copie (`copied` faux : ce qui s'y trouve est mis de côté, puis effacé) et après
/// (le texte est lu, puis l'ancien contenu est remis). Faux : contenu qu'on ne saurait pas
/// remettre, ou presse-papiers impossible à vider. Rien n'est alors copié ni cherché.
#[cfg(windows)]
fn web_search(copied: bool) -> bool {
    thread_local! {
        static KEPT: RefCell<Option<media::Kept>> = const { RefCell::new(None) };
    }
    if !copied {
        let kept = media::keep_clipboard().filter(|_| media::clear_clipboard());
        let ready = kept.is_some();
        KEPT.set(kept);
        return ready;
    }
    let Some(old) = KEPT.take() else { return false };
    let text = media::clipboard_text().unwrap_or_default();
    media::restore_clipboard(old);
    if let Some(url) = media::search_url(&text) {
        with(|s| {
            let _ = s.cmd.send(Cmd::OpenUrl(url));
        });
    }
    true
}

/// Sous Linux, le texte sélectionné se lit directement : rien n'est jamais copié (toujours faux).
/// Il doit se trouver dans un message affiché : la dernière sélection peut venir d'un autre
/// programme, et n'a alors rien à faire chez Google.
#[cfg(target_os = "linux")]
fn web_search(_copied: bool) -> bool {
    let text = media::selected_text().unwrap_or_default();
    with(|s| {
        let ours = s.chats.values().any(|c| c.model.iter().any(|m| m.text.contains(text.as_str())));
        if let Some(url) = media::search_url(&text).filter(|_| ours) {
            let _ = s.cmd.send(Cmd::OpenUrl(url));
        }
    });
    false
}

/// « Copier » : un code à usage unique ne reste pas dans l'historique du presse-papiers.
fn copy(text: &str) {
    if media::only_a_code(text) {
        media::copy_code(text);
    } else {
        media::copy_text(text);
    }
}

/// Deux messages plus proches que ce délai, du même côté, forment une suite : l'heure
/// ne s'affiche que dans le dernier.
const TIME_RUN_MICROS: i64 = 5 * 60 * 1_000_000;

/// Recalcule l'heure et la date des lignes données (elles dépendent des voisines).
fn label_rows(chat: &Chat, rows: std::ops::Range<usize>) {
    let n = chat.keys.len();
    let today = Local::now().date_naive();
    for i in rows.start..rows.end.min(n) {
        let Some(mut item) = chat.model.row_data(i) else { continue };
        let prev = i.checked_sub(1).map(|p| chat.keys[p].0);
        let next = chat.model.row_data(i + 1).map(|nx| (chat.keys[i + 1].0, nx));
        let (day, time) = labels(chat.keys[i].0, &item, prev, next.as_ref().map(|(t, nx)| (*t, nx)), today);
        if item.day != day.as_str() || item.time != time.as_str() {
            set_labels(&mut item, day, time);
            chat.model.set_row_data(i, item);
        }
    }
}

/// Place de l'heure au bout du texte, en lettres (jamais dessinées ni copiées) : « 21:54 »
/// seule, ou avec les coches. Des lettres et non des espaces, qui ne comptent pas en fin de
/// ligne, ni des chiffres, qui allongeraient un numéro de téléphone. Largeurs pour le texte
/// de 12 px (taille par défaut) : 35 et 58 px, soit l'heure (26), les coches (3 + 20) et 8 à
/// 9 px d'écart avec le texte. Le cadenas (3 + 12) prend deux lettres de plus.
const TIME_ROOM: &str = " nnnnr";
const TIME_ROOM_RECEIPT: &str = " nnnnnnnn";
const TIME_ROOM_LOCK: &str = "nn";

/// Pose la date et l'heure d'une ligne, avec la place de l'heure dans la bulle.
fn set_labels(item: &mut MsgItem, day: String, time: String) {
    item.room = if time.is_empty() || item.text.is_empty() {
        Default::default()
    } else {
        let room = if item.receipt.is_empty() { TIME_ROOM } else { TIME_ROOM_RECEIPT };
        let lock = if item.encrypted { TIME_ROOM_LOCK } else { "" };
        media::styled_body(&format!("{}{room}{lock}", item.text))
    };
    item.day = day.into();
    item.time = time.into();
}

/// Date (au-dessus du premier message du jour) et heure (dans le dernier d'une suite)
/// d'un message, d'après l'horodatage du précédent et le suivant.
fn labels(
    ts: i64,
    item: &MsgItem,
    prev: Option<i64>,
    next: Option<(i64, &MsgItem)>,
    today: chrono::NaiveDate,
) -> (String, String) {
    let day_of = |t: i64| local_time(t).map(|d| d.date_naive());
    let day = if prev.is_none_or(|p| day_of(p) != day_of(ts)) {
        local_time(ts).map(|d| day_label(d.date_naive(), today)).unwrap_or_default()
    } else {
        String::new()
    };
    let run_ends = match next {
        None => true,
        Some((nts, nx)) => {
            nx.ours != item.ours
                || nx.notice
                || nts - ts > TIME_RUN_MICROS
                || day_of(nts) != day_of(ts)
                // Groupes : le nom de l'auteur change.
                || nx.meta != item.meta
                // Le cadenas suit l'heure : il ne doit pas parler pour un message qui n'en a pas.
                || nx.encrypted != item.encrypted
        }
    };
    let time = if item.notice || !run_ends {
        String::new()
    } else {
        local_time(ts).map(|d| d.format("%H:%M").to_string()).unwrap_or_default()
    };
    (day, time)
}

fn local_time(micros: i64) -> Option<chrono::DateTime<Local>> {
    if micros <= 0 {
        return None;
    }
    Local.timestamp_micros(micros).single()
}

/// « Aujourd'hui », « Hier », « Lundi 14 décembre », « Lundi 14 décembre 2025 ».
fn day_label(d: chrono::NaiveDate, today: chrono::NaiveDate) -> String {
    use chrono::Datelike;
    use crate::i18n::tr;
    if d == today {
        return tr("Today").into();
    }
    if Some(d) == today.pred_opt() {
        return tr("Yesterday").into();
    }
    const WEEKDAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
    const MONTHS: [&str; 12] = [
        "January", "February", "March", "April", "May", "June", "July", "August", "September", "October",
        "November", "December",
    ];
    let template = if d.year() == today.year() {
        tr("{weekday}, {month} {day}")
    } else {
        tr("{weekday}, {month} {day}, {year}")
    };
    let s = template
        .replace("{weekday}", tr(WEEKDAYS[d.weekday().num_days_from_monday() as usize]))
        .replace("{month}", tr(MONTHS[d.month0() as usize]))
        .replace("{day}", &d.day().to_string())
        .replace("{year}", &d.year().to_string());
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => s,
    }
}

/// Fait défiler la conversation jusqu'en bas, une fois la mise en page refaite.
fn scroll_later(chat: &Chat, main: &MainWindow) {
    tick_later(chat, main, true);
}

/// Pareil, sauf si on est en train de lire plus haut : la vue ne bouge alors pas. Une
/// conversation cachée ou réduite n'est pas lue : elle se retrouvera en bas.
fn follow_later(chat: &Chat, main: &MainWindow) {
    tick_later(chat, main, !chat.shown(main));
}

/// La fenêtre principale montre-t-elle toujours cette conversation ? Elle a pu en changer pendant
/// le court délai d'un défilement.
fn still_inline(id: &str) -> bool {
    try_with(|s| s.inline.as_deref() == Some(id)).unwrap_or(false)
}

fn tick_later(chat: &Chat, main: &MainWindow, force: bool) {
    let delay = Duration::from_millis(40);
    match &chat.view {
        View::Window(w) => {
            let weak = w.as_weak();
            slint::Timer::single_shot(delay, move || {
                let Some(w) = weak.upgrade() else { return };
                if force {
                    w.set_scroll_tick(w.get_scroll_tick().wrapping_add(1));
                } else {
                    w.set_follow_tick(w.get_follow_tick().wrapping_add(1));
                }
            });
        }
        View::Main => {
            let (weak, id) = (main.as_weak(), chat.conv.id.clone());
            slint::Timer::single_shot(delay, move || {
                let Some(m) = weak.upgrade() else { return };
                if !still_inline(&id) {
                    return;
                }
                if force {
                    m.set_chat_scroll_tick(m.get_chat_scroll_tick().wrapping_add(1));
                } else {
                    m.set_chat_follow_tick(m.get_chat_follow_tick().wrapping_add(1));
                }
            });
        }
    }
}

/// Coches d'un de nos messages : envoyé, distribué ou lu (rien tant qu'il part ou s'il a
/// échoué). Le « lu » n'arrive que si le destinataire a laissé les confirmations de lecture
/// (RCS) ; en SMS, la distribution dépend de l'opérateur.
fn receipt(m: &Message) -> &'static str {
    if !m.is_ours() {
        return "";
    }
    match m.status {
        MessageStatus::READ => "read",
        MessageStatus::DELIVERED => "delivered",
        MessageStatus::SENT | MessageStatus::NOT_DELIVERED_YET => "sent",
        _ => "",
    }
}

/// Minuscules sans accents, pour chercher « lena » dans « Léna ».
fn fold(s: &str) -> String {
    s.to_lowercase()
        .chars()
        .map(|c| match c {
            'à' | 'â' | 'ä' | 'á' | 'ã' | 'å' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'î' | 'ï' | 'í' | 'ì' => 'i',
            'ô' | 'ö' | 'ó' | 'ò' | 'õ' => 'o',
            'ù' | 'û' | 'ü' | 'ú' => 'u',
            'ç' => 'c',
            'ÿ' => 'y',
            'ñ' => 'n',
            c => c,
        })
        .collect()
}

fn looks_like_number(q: &str) -> bool {
    let q = q.trim();
    let digits = q.chars().filter(char::is_ascii_digit).count();
    digits >= 3 && q.chars().all(|c| c.is_ascii_digit() || " +.-()/".contains(c))
}

/// Le numéro contient les chiffres cherchés, quelle que soit leur écriture : « 06 12 » trouve
/// « +33 6 12 34 56 78 », où le 0 de tête n'est pas.
fn number_matches(number: &str, q: &str) -> bool {
    if !looks_like_number(q) {
        return false;
    }
    let digits = |s: &str| s.chars().filter(char::is_ascii_digit).collect::<String>();
    let (number, q) = (digits(number), digits(q));
    let short = q.strip_prefix("00").or_else(|| q.strip_prefix('0'));
    number.contains(&q) || short.is_some_and(|s| s.len() >= 2 && number.contains(s))
}

/// La conversation répond à la recherche de la liste (déjà passée par [`fold`]) : nom,
/// dernier message ou numéro.
/// Ordre de la liste, celui du téléphone : les épinglées, puis les plus récentes.
fn list_order(c: &Conversation) -> (bool, std::cmp::Reverse<i64>) {
    (!c.pinned, std::cmp::Reverse(c.last_activity.as_micros()))
}

fn conv_matches(c: &Conversation, q: &str) -> bool {
    q.is_empty()
        || fold(&c.name).contains(q)
        || c.preview.as_ref().is_some_and(|p| fold(&p.text).contains(q))
        || c.other_number().is_some_and(|n| number_matches(n, q))
}

/// Chiffres seulement, avec le « + » de tête s'il y en a un.
fn clean_number(q: &str) -> String {
    let q = q.trim();
    let digits: String = q.chars().filter(char::is_ascii_digit).collect();
    if q.starts_with('+') { format!("+{digits}") } else { digits }
}

fn typing_label(c: &Conversation) -> String {
    if c.is_group {
        crate::i18n::tr("Someone is typing…").into()
    } else {
        crate::i18n::trf("{} is typing…", &[&c.name])
    }
}

/// Messages que le téléphone n'a plus : absents de la page reçue alors qu'elle couvre leur heure.
/// `whole` : la page remonte au début de la conversation. `asked` : heure de la dernière ligne
/// au moment de la demande ; un message arrivé depuis manque à la réponse sans être supprimé.
fn gone(keys: &[(i64, String)], page: &[Message], whole: bool, asked: i64) -> Vec<String> {
    let times = || page.iter().map(|m| m.timestamp.as_micros());
    let (Some(first), Some(last)) = (times().min(), times().max()) else { return Vec::new() };
    let until = last.max(asked);
    keys.iter()
        .filter(|(t, id)| (whole || *t > first) && *t <= until && !is_local(id) && !page.iter().any(|m| m.id == *id))
        .map(|(_, id)| id.clone())
        .collect()
}

/// Texte d'une bulle ou d'un avis. Un MMS sans texte peut n'avoir qu'un objet.
fn message_text(m: &Message) -> String {
    if m.is_deleted() {
        return String::new();
    }
    if m.is_system_notice() && !m.status_text.is_empty() {
        return clean_text(&m.status_text);
    }
    match clean_text(&m.text()) {
        t if t.is_empty() => clean_text(subject(m)),
        t => t,
    }
}

fn subject(m: &Message) -> &str {
    m.subject.as_deref().unwrap_or_default()
}

/// Aucune ligne pour ce message : supprimé sur le téléphone, ou avis système sans texte.
fn hidden(m: &Message) -> bool {
    m.status == MessageStatus::DELETED || (m.is_system_notice() && message_text(m).is_empty())
}

/// Message sans contenu à montrer : la phrase qui dit pourquoi ("" : il en a un, ou il arrive).
fn note(m: &Message) -> &'static str {
    use crate::i18n::tr;
    if m.is_deleted() {
        return tr("Message deleted");
    }
    let received = m.media().any(|(_, x)| x.availability() != MediaAvailability::Pending);
    if m.is_system_notice() || m.is_pending() || received || !clean_text(&m.text()).is_empty() {
        return "";
    }
    let coming = m.media().next().is_some();
    match m.status.0 {
        // Téléchargement automatique des MMS désactivé.
        101 => tr("MMS waiting on your phone. Open Google Messages there to download it."),
        102..=105 | 115 if !coming => tr("Receiving…"),
        // Échec, annulé, trop gros, pas de données mobiles, interdit.
        106 | 110..=112 | 118 => tr("The phone could not download this message."),
        107 => tr("This message is no longer available."),
        113 | 114 => tr("This message could not be decrypted."),
        // Pièce jointe annoncée : sa ligne dit déjà « Réception… ».
        _ if coming || !subject(m).is_empty() => "",
        _ => tr("This message cannot be shown here. Open it on your phone."),
    }
}

/// Lien du pied « Ajouter à l'agenda », suivi de l'identifiant du message (voir app.slint). Le
/// texte d'un message ne peut pas en contenir : ses liens sont des adresses web ou des copies.
const EVENT_LINK: &str = "agenda:";

/// Rendez-vous annoncé par un message, tel qu'affiché : « Sam. 26/12, 17:00 ». Vide s'il n'y en
/// a pas, ou s'il est passé.
fn event_label(text: &str, received: i64) -> String {
    use chrono::Datelike;
    let Some(at) = local_time(received) else { return String::new() };
    let now = Local::now().naive_local();
    let Some(e) = crate::events::find_event(text, at.naive_local()).filter(|e| e.start > now) else {
        return String::new();
    };
    let day = e.start.date();
    const WEEKDAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
    let short: String = crate::i18n::tr(WEEKDAYS[day.weekday().num_days_from_monday() as usize]).chars().take(3).collect();
    let mut c = short.chars();
    let short: String = c.next().into_iter().flat_map(char::to_uppercase).chain(c).collect();
    let end = e.end.map(|d| d.format(" – %H:%M").to_string()).unwrap_or_default();
    format!("{short}. {}, {}{end}", short_date(day, now.date()), e.start.format("%H:%M"))
}

fn msg_item(m: &Message, conv: &Conversation) -> MsgItem {
    let notice = m.is_system_notice();
    let text = message_text(m);
    let note = note(m);
    let ours = m.is_ours();
    // Code à usage unique, seulement dans les messages reçus.
    let code = if ours || notice { None } else { crate::codes::find_code(&text) };
    let event = if ours || notice { String::new() } else { event_label(&text, m.timestamp.as_micros()) };
    let meta = if ours {
        if m.is_pending() {
            crate::i18n::tr("Sending…").to_string()
        } else {
            String::new()
        }
    } else if conv.is_group && !notice {
        conv.participants
            .iter()
            .find(|p| p.id == m.sender_id)
            .map(|p| p.display_name().to_string())
            .unwrap_or_default()
    } else {
        String::new()
    };
    let links = if notice { Vec::new() } else { media::web_links(&text) };
    let local = is_local(&m.id);
    let failure = failure(m);
    // Un texte seul, ou une seule pièce jointe : encore ici, ou à reprendre au téléphone.
    let mut files = m.media().map(|(_, x)| x);
    let resend = match (files.next(), files.next()) {
        (None, _) => !text.is_empty(),
        (Some(x), None) => {
            text.is_empty()
                && (local
                    || x.availability() == MediaAvailability::Full && m.status != MessageStatus::FAILED_TOO_LARGE)
        }
        _ => false,
    };
    MsgItem {
        can_retry: !failure.is_empty() && resend,
        unsent: local,
        // Le reste (SMS) n'a ni réponse ni réaction : elles partiraient en message ordinaire.
        can_answer: conv.kind == ConversationType::Rcs
            && !conv.read_only
            && !notice
            && !local
            && note.is_empty()
            && failure.is_empty()
            && !m.is_pending(),
        failure: failure.into(),
        id: m.id.as_str().into(),
        many_links: links.len() > 1,
        link: links.join("\n").into(),
        body: media::styled_body(&text),
        text: text.into(),
        note: note.into(),
        // Remplis par decorate, d'après la mémoire des pièces jointes.
        media: Default::default(),
        time_below: false,
        // Remplis par fill_quote, d'après le message cité.
        quote_id: m.reply_to.as_deref().unwrap_or_default().into(),
        quote: Default::default(),
        quote_author: Default::default(),
        quote_loaded: false,
        reactions: ModelRc::new(VecModel::from(reactions(m))),
        my_reaction: my_reaction(m, conv).into(),
        ours,
        notice,
        meta: meta.into(),
        // Remplis par label_rows, d'après les messages voisins.
        time: Default::default(),
        day: Default::default(),
        room: Default::default(),
        code_shown: crate::codes::group(code.as_deref().unwrap_or_default()).into(),
        code: code.unwrap_or_default().into(),
        event: event.into(),
        hit: false,
        current: false,
        receipt: receipt(m).into(),
        // Pas avant que le téléphone l'ait confirmé, ni sur un message pas parti.
        encrypted: m.encrypted && !notice && !local && !m.is_pending() && !m.status.is_not_sent(),
    }
}

/// Réactions à un message, avec leur nombre à partir de deux personnes.
fn reactions(m: &Message) -> Vec<ReactionItem> {
    m.reactions
        .iter()
        // Réaction par une image (photomoji, autocollant) : pas d'emoji, ou l'identifiant de l'image à
        // sa place (un emoji n'est jamais fait que de lettres et de chiffres simples). L'image reste
        // dans le téléphone (adresse « content:// ») : rien à montrer, comme Messages pour le web.
        .filter(|g| !g.participant_ids.is_empty() && g.custom_id.is_none() && !g.emoji.is_ascii())
        .map(|g| ReactionItem {
            emoji: g.emoji.as_str().into(),
            count: match g.participant_ids.len() {
                1 => Default::default(),
                n => n.to_string().into(),
            },
        })
        .collect()
}

/// Notre réaction à un message (vide : aucune).
fn my_reaction(m: &Message, conv: &Conversation) -> String {
    let me = |id: &String| *id == conv.our_participant_id || conv.participants.iter().any(|p| p.is_me && p.id == *id);
    m.reactions.iter().find(|g| g.participant_ids.iter().any(me)).map(|g| g.emoji.clone()).unwrap_or_default()
}

/// Ce que fait l'emoji choisi, d'après notre réaction actuelle. Le téléphone peut écrire « ❤ »
/// sans le caractère qui le met en couleurs.
fn reaction_op(mine: &str, emoji: &str) -> ReactionOp {
    let bare = |e: &str| e.trim_end_matches('\u{fe0f}').to_string();
    if mine.is_empty() {
        ReactionOp::Add
    } else if bare(mine) == bare(emoji) {
        ReactionOp::Remove
    } else {
        ReactionOp::Replace
    }
}

/// Un de nos messages n'est pas parti : la phrase à montrer (vide : il est parti, ou il part).
fn failure(m: &Message) -> String {
    use crate::i18n::{tr, trf};
    if !m.status.is_not_sent() {
        String::new()
    } else if is_local(&m.id) {
        m.status_error.clone()
    } else if m.status == MessageStatus::FAILED_TOO_LARGE {
        tr("Not sent: too large.").into()
    } else if m.status_error.trim().is_empty() {
        tr("Not sent").into()
    } else {
        trf("Not sent: {}", &[&one_line(&m.status_error)])
    }
}

/// Longueur maximale du texte cité au-dessus d'une réponse, en caractères.
const QUOTE_MAX: usize = 80;

/// Message auquel répond `item` : auteur et début du texte, s'il est chargé (`original`).
fn fill_quote(item: &mut MsgItem, original: Option<&MsgItem>, conv: &Conversation) {
    use crate::i18n::tr;
    if item.quote_id.is_empty() {
        return;
    }
    let Some(o) = original else {
        item.quote_loaded = false;
        item.quote_author = Default::default();
        item.quote = tr("Earlier message").into();
        return;
    };
    item.quote_loaded = true;
    (item.quote_author, item.quote) = quoted(o, conv);
}

/// Message cité : son auteur et le début de son texte (ou le nom de sa pièce jointe).
fn quoted(o: &MsgItem, conv: &Conversation) -> (slint::SharedString, slint::SharedString) {
    use crate::i18n::tr;
    let author = if o.ours {
        tr("You").into()
    } else if conv.is_group {
        // L'auteur, sous ses messages dans un groupe.
        o.meta.clone()
    } else {
        conv.name.as_str().into()
    };
    let text = one_line(&o.text);
    let text = if text.is_empty() {
        match o.media.row_data(0) {
            Some(p) => p.file,
            None if !o.note.is_empty() => o.note.clone(),
            None => tr("Message").into(),
        }
    } else if text.chars().count() > QUOTE_MAX {
        format!("{}…", text.chars().take(QUOTE_MAX).collect::<String>().trim_end()).into()
    } else {
        text.into()
    };
    (author, text)
}

/// Texte d'une bulle : fins de ligne Windows ou anciennes (\r) ramenées à \n, blancs et
/// lignes vides retirés au début et à la fin (les SMS envoyés par une passerelle en
/// ajoutent souvent, d'où un grand vide sous le texte).
fn clean_text(s: &str) -> String {
    s.replace("\r\n", "\n")
        .replace('\r', "\n")
        .lines()
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n")
        // Blancs, y compris insécables et caractères de largeur nulle.
        .trim_matches(|c: char| c.is_whitespace() || matches!(c, '\u{200b}' | '\u{200c}' | '\u{200d}' | '\u{2060}' | '\u{feff}'))
        .to_string()
}

fn initials(name: &str, group: bool) -> String {
    if group {
        return "G".into();
    }
    let first = name.chars().next();
    if first.is_none_or(|c| c.is_ascii_digit() || c == '+') {
        return "#".into();
    }
    name.split_whitespace()
        .filter_map(|w| w.chars().next())
        .take(2)
        .flat_map(char::to_uppercase)
        .collect()
}

fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// « 14:05 » pour aujourd'hui, « 12/03 » sinon.
fn short_time(t: Timestamp, today: chrono::NaiveDate) -> String {
    if t.is_zero() {
        return String::new();
    }
    let Some(dt) = Local.timestamp_millis_opt(t.as_millis()).single() else {
        return String::new();
    };
    let d = dt.date_naive();
    if d == today {
        return dt.format("%H:%M").to_string();
    }
    short_date(d, today)
}

/// Date courte de la liste, à la manière de la langue : « Dec 17 » en anglais, « 17/12 »
/// en français et en espagnol ; avec l'année si ce n'est pas l'année en cours.
fn short_date(d: chrono::NaiveDate, today: chrono::NaiveDate) -> String {
    use chrono::Datelike;
    use crate::i18n::tr;
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let template = if d.year() == today.year() {
        tr("{mon} {day}")
    } else {
        tr("{mon} {day}, {year}")
    };
    template
        .replace("{mon}", MONTHS[d.month0() as usize])
        .replace("{day}", &d.day().to_string())
        .replace("{dd}", &format!("{:02}", d.day()))
        .replace("{mm}", &format!("{:02}", d.month()))
        .replace("{year}", &d.year().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_dans_la_liste() {
        let min = 60 * 1_000_000;
        let conv = |text: &str, from_me: bool| Conversation {
            id: "c".into(),
            latest_message_id: "m2".into(),
            last_activity: Timestamp::from_micros(100 * min),
            preview: Some(gmessages_proto::Preview { text: text.into(), from_me, ..Default::default() }),
            ..Default::default()
        };
        let mut codes = HashMap::new();
        let none = HashMap::new();
        let code = |c: &Conversation, now: i64| list_code(c, &none, now * min).map(|x| x.0);
        let c = conv("Your sign-in code is 482913.", false);
        assert_eq!(code(&c, 101).as_deref(), Some("482913"));
        // Téléphone un peu en avance ; trop vieux ; envoyé par nous ; sans code.
        assert_eq!(code(&c, 99).as_deref(), Some("482913"));
        assert_eq!(code(&c, 130), None);
        assert_eq!(code(&conv("Your sign-in code is 482913.", true), 101), None);
        assert_eq!(code(&conv("See you at 7!", false), 101), None);
        // Aperçu raccourci au milieu du code : rien, plutôt qu'un code faux.
        let cut = conv("Northwind Bank: never share this with anyone. Your sign-in code is 4829", false);
        assert_eq!(code(&cut, 101), None);
        // Le message entier l'emporte, mais seulement si c'est le dernier.
        codes.insert("c".to_string(), ("m2".to_string(), "482913".to_string(), 100 * min));
        assert_eq!(list_code(&cut, &codes, 101 * min).map(|x| x.0).as_deref(), Some("482913"));
        codes.insert("c".to_string(), ("m1".to_string(), "111222".to_string(), 99 * min));
        assert_eq!(list_code(&cut, &codes, 101 * min), None);
    }

    #[test]
    fn pause_jusqu_au_matin() {
        let at = |d, h, m| Local.with_ymd_and_hms(2026, 12, d, h, m, 0).unwrap();
        assert_eq!(next_morning(at(24, 22, 30)), at(25, 8, 0).timestamp());
        assert_eq!(next_morning(at(25, 2, 0)), at(25, 8, 0).timestamp());
        assert_eq!(next_morning(at(25, 8, 0)), at(26, 8, 0).timestamp());
        assert_eq!(dnd_end(at(25, 8, 0).timestamp()).as_deref(), Some("08:00"));
        assert_eq!(dnd_end(DND_FOREVER), None);
    }

    #[test]
    fn rangement() {
        use ConversationOp::*;
        let _langue = crate::i18n::test_lock();
        // Rangée : hors de la liste. Annulée : elle y revient.
        for op in [Archive, MoveToTrash, DeleteForever, Block] {
            let c = Conversation { status: tidied_status(op), ..Default::default() };
            assert_ne!(c.folder(), Some(Folder::Inbox), "{op:?}");
        }
        assert_eq!(tidied_status(Unarchive).folder(), Some(Folder::Inbox));
        // Chaque question dit de qui il s'agit ; la suppression définitive le dit aussi.
        for op in [MoveToTrash, DeleteForever, Block] {
            assert!(tidy_question("Emma", op).0.contains("Emma"), "{op:?}");
        }
        assert!(tidy_question("Emma", DeleteForever).0.contains("for good"));
        assert_eq!(tidy_question("Emma", Block).1, "Block");
    }

    #[test]
    fn epinglees_en_haut() {
        let conv = |id: &str, at: i64, pinned: bool| Conversation {
            id: id.into(),
            last_activity: Timestamp::from_micros(at),
            pinned,
            ..Default::default()
        };
        let mut v = vec![conv("a", 1, false), conv("b", 2, true), conv("c", 9, false), conv("d", 5, true)];
        v.sort_by_key(list_order);
        assert_eq!(v.iter().map(|c| c.id.as_str()).collect::<String>(), "dbca");
    }

    #[test]
    fn messages_disparus() {
        let page = |at: &[i64]| -> Vec<Message> {
            at.iter()
                .map(|t| Message { id: t.to_string(), timestamp: Timestamp::from_micros(*t), ..Default::default() })
                .collect()
        };
        let keys: Vec<(i64, String)> = [10, 20, 30, 40, 50].iter().map(|t| (*t, t.to_string())).collect();
        let gone = |at: &[i64], whole, asked| gone(&keys, &page(at), whole, asked).join(" ");
        // Rien avant le début de la page, sauf si elle remonte au début de la conversation.
        assert_eq!(gone(&[20, 40, 50], false, 50), "30");
        assert_eq!(gone(&[20, 40, 50], true, 50), "10 30");
        // Le dernier : supprimé s'il était là à la demande, arrivé depuis sinon.
        assert_eq!(gone(&[30, 40], false, 50), "50");
        assert_eq!(gone(&[30, 40], false, 40), "");
        // Réponse vide : on ne touche à rien.
        assert_eq!(gone(&[], true, 50), "");
    }

    #[test]
    fn messages_sans_contenu() {
        let _langue = crate::i18n::test_lock();
        let part = |content| MessagePart { part_id: None, content };
        let text = || part(PartContent::Text("Hi".into()));
        let file = |id: &str| part(PartContent::Media(Media { media_id: id.into(), ..Default::default() }));
        let m = |status: i32, parts: Vec<MessagePart>| Message { id: "9".into(), status: MessageStatus(status), parts, ..Default::default() };
        // Contenu présent, ou qui arrive : rien à dire.
        for (status, parts) in [
            (100, vec![text()]),
            (100, vec![file("x")]),
            (105, vec![file("")]),
            (100, vec![file("")]),
            (101, vec![text()]),
            (5, vec![]),
        ] {
            assert_eq!(note(&m(status, parts)), "", "{status}");
        }
        for (status, wanted) in [(101, "MMS waiting"), (105, "Receiving"), (106, "could not download"), (107, "no longer"), (113, "decrypted"), (100, "cannot be shown"), (117, "deleted")] {
            assert!(note(&m(status, vec![])).contains(wanted), "{status}");
        }
        // MMS à télécharger : la pièce jointe annoncée ne compte pas ; contenu inconnu.
        assert!(!note(&m(101, vec![file("")])).is_empty());
        assert!(!note(&m(100, vec![part(PartContent::Empty)])).is_empty());
        // Objet seul : c'est le texte ; il n'efface pas « à télécharger ».
        let with_subject = |status| Message { subject: Some("Holidays".into()), ..m(status, vec![]) };
        assert_eq!((message_text(&with_subject(100)).as_str(), note(&with_subject(100))), ("Holidays", ""));
        assert!(!note(&with_subject(101)).is_empty());
        // Supprimé par son auteur : ni texte ni réponse. Supprimé sur le téléphone, avis vide : pas de ligne.
        let rcs = Conversation { kind: ConversationType::Rcs, ..Default::default() };
        let row = msg_item(&m(117, vec![text()]), &rcs);
        assert!(row.text.is_empty() && !row.note.is_empty() && !row.can_answer);
        assert!(hidden(&m(300, vec![text()])) && hidden(&m(210, vec![])));
        assert!(!hidden(&m(117, vec![])) && !hidden(&m(210, vec![text()])));
    }

    #[test]
    fn liste_par_difference() {
        let row = |id: &str, preview: &str| ConvItem { id: id.into(), preview: preview.into(), ..Default::default() };
        let rows = |s: &str| s.chars().map(|c| row(&c.to_string(), "")).collect::<Vec<_>>();
        let model = VecModel::default();
        // Remplissage, conversation qui remonte, retrait, ajout, inversion, filtre, liste vide.
        for wanted in ["abcdef", "dabcef", "dabef", "xdabef", "febadx", "b", "febadx", ""] {
            sync_rows(&model, rows(wanted));
            assert_eq!(model.iter().collect::<Vec<_>>(), rows(wanted), "{wanted}");
        }
        // Bien plus de différences que MOVES_MAX, dans les deux sens.
        let many: Vec<_> = (0..300).map(|n| row(&n.to_string(), "")).collect();
        sync_rows(&model, many.clone());
        assert_eq!(model.iter().collect::<Vec<_>>(), many);
        let mut reversed = many.clone();
        reversed.reverse();
        sync_rows(&model, reversed.clone());
        assert_eq!(model.iter().collect::<Vec<_>>(), reversed);
        // Même ordre, texte changé.
        reversed[3].preview = "neuf".into();
        sync_rows(&model, reversed.clone());
        assert_eq!(model.row_data(3), Some(row("296", "neuf")));
    }

    #[test]
    fn place_de_l_heure() {
        let mut item = MsgItem { text: "Hi".into(), ..Default::default() };
        set_labels(&mut item, String::new(), "21:54".into());
        assert_eq!(item.room, media::styled_body("Hi nnnnr"));
        // Nos messages : place des coches en plus.
        item.receipt = "sent".into();
        set_labels(&mut item, String::new(), "21:54".into());
        assert_eq!(item.room, media::styled_body("Hi nnnnnnnn"));
        // Et celle du cadenas.
        item.encrypted = true;
        set_labels(&mut item, String::new(), "21:54".into());
        assert_eq!(item.room, media::styled_body("Hi nnnnnnnnnn"));
        // Sans heure, ou sans texte (image seule) : rien.
        set_labels(&mut item, String::new(), String::new());
        assert_eq!(item.room, slint::StyledText::default());
        let mut image = MsgItem::default();
        set_labels(&mut image, String::new(), "21:54".into());
        assert_eq!(image.room, slint::StyledText::default());
    }

    #[test]
    fn dates_courtes() {
        let _langue = crate::i18n::test_lock();
        let d = |y, m, j| chrono::NaiveDate::from_ymd_opt(y, m, j).unwrap();
        crate::i18n::set_rust("en");
        assert_eq!(short_date(d(2026, 12, 17), d(2026, 12, 18)), "Dec 17");
        assert_eq!(short_date(d(2025, 3, 5), d(2026, 12, 18)), "Mar 5, 2025");
        crate::i18n::set_rust("fr");
        assert_eq!(short_date(d(2026, 3, 5), d(2026, 12, 18)), "05/03");
        assert_eq!(short_date(d(2025, 3, 5), d(2026, 12, 18)), "05/03/2025");
        crate::i18n::set_rust("en");
    }

    #[test]
    fn numeros() {
        assert!(looks_like_number("06 12 34 56 78"));
        assert!(looks_like_number("+33 6 12"));
        assert!(!looks_like_number("Marie"));
        assert!(!looks_like_number("12"));
        assert_eq!(clean_number(" +33 6.12-34 "), "+3361234");
        assert_eq!(clean_number("06 12"), "0612");
        assert_eq!(fold("Léna Çà"), "lena ca");
    }

    #[test]
    fn recherche_dans_la_liste() {
        let c = Conversation {
            name: "Léna Noël".into(),
            preview: Some(gmessages_proto::Preview { text: "À bientôt".into(), ..Default::default() }),
            ..Default::default()
        };
        for q in ["", "lena", "NOËL", "noel", " bientot"] {
            assert!(conv_matches(&c, &fold(q.trim())), "{q}");
        }
        assert!(!conv_matches(&c, "marie"));
        // Numéros : écriture française ou internationale, avec ou sans espaces.
        for q in ["0612", "06 12 34", "+33 6 12", "0033612", "345"] {
            assert!(number_matches("+33 6 12 34 56 78", q), "{q}");
        }
        assert!(!number_matches("+33 6 12 34 56 78", "0713"));
        // Pas un numéro : trop court, ou du texte.
        assert!(!number_matches("+33 6 12 34 56 78", "12"));
        assert!(!number_matches("+33 6 12 34 56 78", "rdv 12h34"));
    }

    #[test]
    fn reactions_et_citations() {
        let _langue = crate::i18n::test_lock();
        let group = |emoji: &str, n: usize| gmessages_proto::ReactionGroup {
            emoji: emoji.into(),
            participant_ids: (0..n).map(|i| i.to_string()).collect(),
            ..Default::default()
        };
        // Réaction retirée (plus personne) : rien.
        let m = Message { reactions: vec![group("👍", 2), group("❤️", 1), group("😮", 0)], ..Default::default() };
        let item = |emoji: &str, count: &str| ReactionItem { emoji: emoji.into(), count: count.into() };
        assert_eq!(reactions(&m), [item("👍", "2"), item("❤️", "")]);
        assert_eq!(reactions(&Message::default()), []);
        // Photomoji : l'identifiant de l'image arrive à la place de l'emoji.
        let m = Message { reactions: vec![group("01234567-89ab-cdef-0123-456789abcdef", 1), group("1️⃣", 1)], ..Default::default() };
        assert_eq!(reactions(&m), [item("1️⃣", "")]);
        let m = Message { reactions: vec![group("01234567-89ab-cdef-0123-456789abcdef", 1)], ..Default::default() };
        assert_eq!(reactions(&m), []);

        let conv = Conversation { name: "Emma".into(), ..Default::default() };
        let reply = || MsgItem { quote_id: "m1".into(), ..Default::default() };
        let mut item = reply();
        fill_quote(&mut item, None, &conv);
        assert_eq!((item.quote.as_str(), item.quote_author.as_str(), item.quote_loaded), ("Earlier message", "", false));
        let mut item = reply();
        fill_quote(&mut item, Some(&MsgItem { text: "Hi\nthere".into(), ..Default::default() }), &conv);
        assert_eq!((item.quote.as_str(), item.quote_author.as_str(), item.quote_loaded), ("Hi there", "Emma", true));
        // Image seule, de nous ; long texte raccourci.
        let photo = Rc::new(VecModel::from(vec![MediaItem { file: "Image".into(), ..Default::default() }]));
        let mut item = reply();
        fill_quote(&mut item, Some(&MsgItem { ours: true, media: ModelRc::from(photo), ..Default::default() }), &conv);
        assert_eq!((item.quote.as_str(), item.quote_author.as_str()), ("Image", "You"));
        let mut item = reply();
        fill_quote(&mut item, Some(&MsgItem { text: "é".repeat(200).as_str().into(), ..Default::default() }), &conv);
        assert_eq!(item.quote.chars().count(), QUOTE_MAX + 1);
    }

    #[test]
    fn notre_reaction() {
        let group = |emoji: &str, who: &str| gmessages_proto::ReactionGroup {
            emoji: emoji.into(),
            participant_ids: vec![who.into()],
            ..Default::default()
        };
        let conv = Conversation { our_participant_id: "1".into(), ..Default::default() };
        let m = Message { reactions: vec![group("👍", "2"), group("❤️", "1")], ..Default::default() };
        assert_eq!(my_reaction(&m, &conv), "❤️");
        assert_eq!(my_reaction(&Message::default(), &conv), "");
        // Première réaction, la même (avec ou sans le caractère de mise en couleurs), une autre.
        assert_eq!(reaction_op("", "👍"), ReactionOp::Add);
        assert_eq!(reaction_op("❤", "❤️"), ReactionOp::Remove);
        assert_eq!(reaction_op("❤️", "👍"), ReactionOp::Replace);
    }

    #[test]
    fn message_en_partance() {
        let _langue = crate::i18n::test_lock();
        let conv = Conversation { id: "c".into(), kind: ConversationType::Rcs, ..Default::default() };
        let mut o = Outgoing {
            tmp_id: "t1".into(),
            conv: conv.clone(),
            body: Body::Text("Hi\nthere".into()),
            reply_to: Some("m1".into()),
            at: Timestamp::from_micros(1_000_000_000),
            accepted: false,
            failed: None,
            refused: false,
        };
        let row = msg_item(&o.message(), &conv);
        assert!(row.ours && row.unsent && is_local(&row.id));
        assert_eq!((row.meta.as_str(), row.failure.as_str(), row.quote_id.as_str()), ("Sending…", "", "m1"));
        assert!(!row.can_retry && !row.can_answer);

        o.failed = Some("No network".into());
        let row = msg_item(&o.message(), &conv);
        assert_eq!((row.meta.as_str(), row.failure.as_str(), row.can_retry), ("", "No network", true));

        // Reconnu par l'identifiant d'envoi ; sans lui, par le texte, une fois pris.
        let back = |tmp: Option<&str>, at: i64, text: &str| Message {
            id: "9".into(),
            conversation_id: "c".into(),
            timestamp: Timestamp::from_micros(at),
            status: MessageStatus::SENT,
            tmp_id: tmp.map(String::from),
            parts: vec![MessagePart { part_id: None, content: PartContent::Text(text.into()) }],
            ..Default::default()
        };
        assert!(o.is(&back(Some("t1"), 0, "")));
        assert!(!o.is(&back(Some("t2"), 1_000_000_000, "Hi\nthere")));
        assert!(!o.is(&back(None, 1_000_000_000, "Hi\nthere")));
        o.accepted = true;
        assert!(o.is(&back(None, 1_000_000_000, "Hi\nthere")));
        assert!(!o.is(&back(None, 1_000_000_000, "Hi")));
        assert!(!o.is(&back(None, 500_000_000, "Hi\nthere")));
    }

    #[test]
    fn fichier_en_partance() {
        let _langue = crate::i18n::test_lock();
        let conv = Conversation { id: "c".into(), kind: ConversationType::Rcs, ..Default::default() };
        let mut o = Outgoing {
            tmp_id: "t1".into(),
            conv: conv.clone(),
            body: Body::file(Source::Path(PathBuf::from("absent").join("Map.pdf"))),
            reply_to: None,
            at: Timestamp::from_micros(1_000_000_000),
            accepted: false,
            failed: None,
            refused: false,
        };
        let row = msg_item(&o.message(), &conv);
        assert!(row.unsent && row.text.is_empty() && !row.can_retry);
        assert_eq!((row.meta.as_str(), row.note.as_str()), ("Sending…", ""));
        // Sa bulle donne son nom, sans dire qu'il est en réception.
        let mut chat = Chat::new(View::Main, conv.clone(), Rc::new(VecModel::default()));
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let row = prepare_item(&mut chat, &o.message(), &tx, 1.0);
        let shown = row.media.row_data(0).unwrap();
        assert_eq!((shown.file.as_str(), shown.kind.as_str(), shown.can_open), ("Map.pdf", "file", false));
        request_local_image(&mut chat, &o, &tx, 1.0);
        assert!(rx.try_recv().is_err());

        o.failed = Some("No network".into());
        let row = msg_item(&o.message(), &conv);
        assert_eq!((row.meta.as_str(), row.failure.as_str(), row.can_retry), ("", "No network", true));

        // Revenu du téléphone sans l'identifiant d'envoi : reconnu par son nom ou sa taille.
        let back = |name: &str, size: i64| Message {
            id: "9".into(),
            conversation_id: "c".into(),
            timestamp: Timestamp::from_micros(1_000_000_000),
            status: MessageStatus::SENT,
            parts: vec![MessagePart {
                part_id: None,
                content: PartContent::Media(Media { file_name: name.into(), size, ..Default::default() }),
            }],
            ..Default::default()
        };
        assert!(!o.is(&back("Map.pdf", 5)));
        o.accepted = true;
        assert!(o.is(&back("Map.pdf", 5)));
        assert!(!o.is(&back("Other.pdf", 5)) && !o.is(&back("", 0)));

        // Image : sa vignette est demandée une seule fois, à ce PC.
        o.body = Body::file(Source::Pasted(Arc::new(Pasted { width: 2, height: 1, rgba: vec![0; 8] })));
        request_local_image(&mut chat, &o, &tx, 1.0);
        request_local_image(&mut chat, &o, &tx, 1.0);
        assert!(matches!(rx.try_recv(), Ok(Cmd::LocalImage { .. })) && rx.try_recv().is_err());
    }

    #[test]
    fn message_pas_parti() {
        let _langue = crate::i18n::test_lock();
        let conv = Conversation { kind: ConversationType::Rcs, ..Default::default() };
        let m = |status: MessageStatus, error: &str| Message {
            id: "9".into(),
            status,
            status_error: error.into(),
            parts: vec![MessagePart { part_id: None, content: PartContent::Text("Hi".into()) }],
            ..Default::default()
        };
        assert_eq!(failure(&m(MessageStatus::FAILED, "")), "Not sent");
        assert_eq!(failure(&m(MessageStatus::FAILED, "No\nservice")), "Not sent: No service");
        assert_eq!(failure(&m(MessageStatus::FAILED_TOO_LARGE, "")), "Not sent: too large.");
        // Renvoyé d'ici comme un nouveau message : il ne revient pas dans le champ.
        let row = msg_item(&m(MessageStatus::FAILED, ""), &conv);
        assert!(row.can_retry && !row.unsent && !row.can_answer);
        // Pièce jointe : renvoyée si le téléphone l'a encore, sauf trop grosse ou à plusieurs.
        let file = |status: MessageStatus, id: &str, n: usize| {
            let x = Media { media_id: id.into(), ..Default::default() };
            let part = MessagePart { part_id: None, content: PartContent::Media(x) };
            msg_item(&Message { parts: vec![part; n], ..m(status, "") }, &conv).can_retry
        };
        assert!(file(MessageStatus::FAILED, "x", 1) && !file(MessageStatus::FAILED, "", 1));
        assert!(!file(MessageStatus::FAILED, "x", 2) && !file(MessageStatus::FAILED_TOO_LARGE, "x", 1));
        // Parti ou reçu : rien à dire, on peut y répondre (en RCS seulement).
        for status in [MessageStatus::SENT, MessageStatus::RECEIVED] {
            assert_eq!(failure(&m(status, "x")), "");
            assert!(msg_item(&m(status, ""), &conv).can_answer);
            assert!(!msg_item(&m(status, ""), &Conversation::default()).can_answer);
        }
    }

    #[test]
    fn reperes_des_pieces_jointes() {
        assert_eq!(split_media_key(&media_key("a#b", 3)), Some(("a#b", 3)));
        assert_eq!(split_media_key("sans rang"), None);
    }

    #[test]
    fn texte_nettoye() {
        assert_eq!(clean_text("Code 1234\r\n\r\n\r\n"), "Code 1234");
        assert_eq!(clean_text("\n\u{200b}\nA  \r\nB\n\u{a0}\n"), "A\nB");
        assert_eq!(clean_text("a\n\nb"), "a\n\nb");
    }

    #[test]
    fn dates() {
        let _langue = crate::i18n::test_lock();
        let d = |y, m, j| chrono::NaiveDate::from_ymd_opt(y, m, j).unwrap();
        let today = d(2026, 12, 18);
        assert_eq!(day_label(today, today), "Today");
        assert_eq!(day_label(d(2026, 12, 17), today), "Yesterday");
        assert_eq!(day_label(d(2026, 12, 14), today), "Monday, December 14");
        assert_eq!(day_label(d(2025, 3, 1), today), "Saturday, March 1, 2025");
    }
}
