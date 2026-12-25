//! Réglages, gardés dans `%APPDATA%\RCSTalk\settings.json` (rien de secret).

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Geometry {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// Fenêtre de conversation gardée au premier plan : sa place, et si elle était ouverte
/// (elle se rouvre alors au lancement suivant).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PinnedChat {
    pub geometry: Geometry,
    pub open: bool,
}

/// `Settings::dnd_until` sans fin prévue.
pub const DND_FOREVER: i64 = i64::MAX;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Ouvrir chaque conversation dans sa propre fenêtre (sinon : dans la fenêtre principale).
    pub conversations_in_windows: bool,
    /// Fenêtre principale toujours au premier plan.
    pub main_on_top: bool,
    /// Conversations épinglées (fenêtre à part gardée au premier plan), par identifiant.
    pub pinned_chats: BTreeMap<String, PinnedChat>,
    /// Icône près de l'horloge ; fermer la fenêtre principale la cache au lieu de quitter.
    pub tray_enabled: bool,
    /// Démarrer caché près de l'horloge.
    pub start_in_tray: bool,
    /// La fenêtre principale n'apparaît pas dans la barre des tâches.
    pub hide_from_taskbar: bool,
    /// Icône blanche (sinon en couleur).
    pub monochrome_icon: bool,
    /// Pastille rouge sur l'icône quand il y a des non-lus.
    pub unread_dot: bool,
    /// Lancer RCSTalk à l'ouverture de la session Windows.
    pub start_with_windows: bool,
    /// Alerte dans le coin de l'écran à la réception d'un message.
    pub popup_enabled: bool,
    /// Durée d'affichage de l'alerte, en secondes.
    pub popup_seconds: u32,
    /// Alerte sans le nom ni le texte.
    pub hide_notification_content: bool,
    /// Son à la réception d'un message.
    pub sound: bool,
    /// Clignotement dans la barre des tâches à la réception d'un message.
    pub taskbar_flash: bool,
    /// « Ne pas déranger » jusqu'à cette heure (secondes Unix) ; 0 : non, `DND_FOREVER` :
    /// jusqu'à ce qu'on l'arrête.
    pub dnd_until: i64,
    /// Pas d'alerte pendant qu'un programme est en plein écran.
    pub quiet_fullscreen: bool,
    /// Conversations sans alerte, par identifiant.
    pub muted_chats: BTreeSet<String>,
    /// Position et taille de la fenêtre principale.
    pub main_window: Option<Geometry>,
    /// Taille des fenêtres de conversation.
    pub chat_window: Option<Geometry>,
    /// L'info « RCSTalk reste près de l'horloge » a déjà été montrée.
    pub seen_tray_hint: bool,
    /// Demander à GitHub, une fois par jour, s'il existe une nouvelle version.
    pub check_updates: bool,
    /// Version dont l'annonce a été fermée dans la liste (elle reste dans le menu de l'icône).
    pub dismissed_update: String,
    /// Langue de l'interface : "en", "fr" ou "es".
    pub language: String,
    /// 0 : comme Windows, 1 : clair, 2 : sombre.
    pub theme: i32,
    /// Bouton « Ajouter à l'agenda » : 0 ouvre Google Agenda, 1 un fichier .ics.
    pub calendar: i32,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            conversations_in_windows: false,
            main_on_top: false,
            pinned_chats: BTreeMap::new(),
            tray_enabled: true,
            start_in_tray: false,
            hide_from_taskbar: false,
            monochrome_icon: false,
            unread_dot: true,
            start_with_windows: false,
            popup_enabled: true,
            popup_seconds: 8,
            hide_notification_content: false,
            sound: true,
            taskbar_flash: true,
            dnd_until: 0,
            quiet_fullscreen: true,
            muted_chats: BTreeSet::new(),
            main_window: None,
            chat_window: None,
            seen_tray_hint: false,
            check_updates: true,
            dismissed_update: String::new(),
            language: "en".into(),
            theme: 0,
            calendar: 0,
        }
    }
}

static DEMO: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Mode démonstration : rien n'est lu ni écrit.
pub fn set_demo() {
    DEMO.store(true, std::sync::atomic::Ordering::Relaxed);
}

pub fn demo() -> bool {
    DEMO.load(std::sync::atomic::Ordering::Relaxed)
}

fn path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("RCSTalk")
        .join("settings.json")
}

impl Settings {
    pub fn load() -> Settings {
        std::fs::read_to_string(path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        if demo() {
            return;
        }
        let p = path();
        if let Some(d) = p.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let tmp = p.with_extension("json.tmp");
            let _ = std::fs::write(&tmp, json).and_then(|()| std::fs::rename(&tmp, &p));
        }
    }
}
