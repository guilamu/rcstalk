//! Icône près de l'horloge : celle de l'application (couleur ou blanche), pastille des
//! non-lus, menu des conversations récentes.

use tray_icon::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem, Submenu};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

pub const MENU_OPEN: &str = "ouvrir";
pub const MENU_SETTINGS: &str = "parametres";
pub const MENU_QUIT: &str = "quitter";
pub const MENU_UPDATE: &str = "mise-a-jour";
pub const MENU_READ_ALL: &str = "tout-lu";
/// « Ne pas déranger » : une heure, jusqu'au matin, sans fin prévue, arrêt.
pub const MENU_DND_HOUR: &str = "silence-heure";
pub const MENU_DND_MORNING: &str = "silence-matin";
pub const MENU_DND_ON: &str = "silence";
pub const MENU_DND_OFF: &str = "silence-fin";
/// Préfixe des entrées de conversation, suivi de l'identifiant.
pub const MENU_CONV: &str = "conv:";

pub struct Tray {
    icon: TrayIcon,
    /// Monochrome, pastille, barre des tâches claire (si monochrome).
    look: (bool, bool, bool),
    entries: Vec<(String, String)>,
    /// Nouvelle version annoncée dans le menu.
    update: Option<String>,
    /// « Ne pas déranger » en cours : le libellé du menu.
    dnd: Option<String>,
    /// Info-bulle affichée (Windows n'est appelé que si elle change).
    tip: String,
}

/// Icône de l'application (ui/icons/app.svg) à 32 px ; en blanc uni si `monochrome` ;
/// pastille rouge en haut à droite s'il y a des non-lus.
fn draw(monochrome: bool, dot: bool) -> Icon {
    const N: u32 = 32;
    let mut rgba = APP_ICON.to_vec();
    if monochrome {
        // Foncée sur une barre des tâches claire, blanche sur une barre sombre.
        let v = if crate::win::taskbar_light() { 32 } else { 255 };
        for px in rgba.chunks_exact_mut(4) {
            px[0] = v;
            px[1] = v;
            px[2] = v;
        }
    }
    if dot {
        // Pastille de 13 px de diamètre, entourée d'un liseré transparent, lissée.
        const SS: u32 = 4;
        let (cx, cy, r, ring) = (25.0f32, 7.0f32, 6.5f32, 8.5f32);
        for y in 0..N {
            for x in 0..N {
                let (mut inside, mut gap) = (0u32, 0u32);
                for sy in 0..SS {
                    for sx in 0..SS {
                        let px = x as f32 + (sx as f32 + 0.5) / SS as f32;
                        let py = y as f32 + (sy as f32 + 0.5) / SS as f32;
                        let d2 = (px - cx).powi(2) + (py - cy).powi(2);
                        if d2 <= r * r {
                            inside += 1;
                        } else if d2 <= ring * ring {
                            gap += 1;
                        }
                    }
                }
                let total = SS * SS;
                let i = ((y * N + x) * 4) as usize;
                if inside + gap == 0 {
                    continue;
                }
                // Le liseré efface l'icône ; la pastille la remplace.
                let keep = (total - inside - gap) as f32 / total as f32;
                let a = rgba[i + 3] as f32 * keep;
                let red = inside as f32 / total as f32 * 255.0;
                let out_a = (a + red).min(255.0);
                if out_a > 0.0 {
                    for (c, v) in [217.0f32, 48.0, 37.0].iter().enumerate() {
                        rgba[i + c] = ((rgba[i + c] as f32 * a + v * red) / out_a) as u8;
                    }
                }
                rgba[i + 3] = out_a as u8;
            }
        }
    }
    Icon::from_rgba(rgba, N, N).expect("icône")
}

/// L'icône de l'application, en RVBA non prémultiplié, 32×32 (dessinée par build.rs).
const APP_ICON: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/tray.rgba"));

impl Tray {
    pub fn new(monochrome: bool, dot: bool) -> Option<Tray> {
        // Linux : certains bureaux montrent au survol le titre, ou l'identifiant, qui vaut sinon
        // le numéro du processus.
        let icon = TrayIconBuilder::new()
            .with_id("rcstalk")
            .with_title("RCSTalk")
            .with_icon(draw(monochrome, dot))
            .with_tooltip("RCSTalk")
            .with_menu_on_left_click(false)
            .build()
            .map_err(|e| tracing::warn!(%e, "icône près de l'horloge impossible"))
            .ok()?;
        let mut t = Tray {
            icon,
            look: (monochrome, dot, monochrome && crate::win::taskbar_light()),
            entries: Vec::new(),
            update: None,
            dnd: None,
            tip: String::new(),
        };
        t.set_menu(Vec::new(), None, None, true);
        Some(t)
    }

    /// Change l'icône si l'aspect a changé. `note` : seconde ligne de l'info-bulle.
    pub fn set_look(&mut self, monochrome: bool, dot: bool, unread: usize, note: Option<&str>) {
        // L'icône monochrome dépend aussi de la couleur de la barre des tâches.
        let look = (monochrome, dot, monochrome && crate::win::taskbar_light());
        if self.look != look {
            self.look = look;
            let _ = self.icon.set_icon(Some(draw(monochrome, dot)));
        }
        let mut tip = match unread {
            0 => "RCSTalk".to_string(),
            1 => crate::i18n::tr("RCSTalk: 1 unread conversation").to_string(),
            n => crate::i18n::trf("RCSTalk: {} unread conversations", &[&n]),
        };
        if let Some(note) = note {
            tip.push('\n');
            tip.push_str(note);
        }
        if tip != self.tip {
            let _ = self.icon.set_tooltip(Some(tip.as_str()));
            self.tip = tip;
        }
    }

    /// Menu : nouvelle version s'il y en a une, ouvrir, conversations récentes (id, libellé), paramètres, quitter.
    /// `dnd` : libellé de « Ne pas déranger » s'il est en cours (un clic l'arrête).
    pub fn set_menu(&mut self, entries: Vec<(String, String)>, update: Option<String>, dnd: Option<String>, force: bool) {
        if !force && entries == self.entries && update == self.update && dnd == self.dnd {
            return;
        }
        let menu = Menu::new();
        // Numéro de version, en tête et grisé.
        let _ = menu.append(&MenuItem::new(concat!("RCSTalk v", env!("CARGO_PKG_VERSION")), false, None));
        if let Some(v) = &update {
            let label = crate::i18n::trf("Update to version {}", &[v]);
            let _ = menu.append(&MenuItem::with_id(MENU_UPDATE, label, true, None));
        }
        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&MenuItem::with_id(MENU_OPEN, crate::i18n::tr("Open RCSTalk"), true, None));
        if !entries.is_empty() {
            let _ = menu.append(&PredefinedMenuItem::separator());
            for (id, label) in &entries {
                let _ = menu.append(&MenuItem::with_id(format!("{MENU_CONV}{id}"), label, true, None));
            }
        }
        let _ = menu.append(&PredefinedMenuItem::separator());
        if let Some(label) = &dnd {
            let _ = menu.append(&CheckMenuItem::with_id(MENU_DND_OFF, label, true, true, None));
        } else {
            let sub = Submenu::new(crate::i18n::tr("Do not disturb"), true);
            let _ = sub.append(&MenuItem::with_id(MENU_DND_HOUR, crate::i18n::tr("For 1 hour"), true, None));
            let _ = sub.append(&MenuItem::with_id(MENU_DND_MORNING, crate::i18n::tr("Until 8 AM"), true, None));
            let _ = sub.append(&MenuItem::with_id(MENU_DND_ON, crate::i18n::tr("Until I turn it off"), true, None));
            let _ = menu.append(&sub);
        }
        let _ = menu.append(&MenuItem::with_id(MENU_READ_ALL, crate::i18n::tr("Mark all as read"), true, None));
        let _ = menu.append(&MenuItem::with_id(MENU_SETTINGS, crate::i18n::tr("Settings…"), true, None));
        let _ = menu.append(&MenuItem::with_id(MENU_QUIT, crate::i18n::tr("Quit"), true, None));
        self.icon.set_menu(Some(Box::new(menu)));
        self.entries = entries;
        self.update = update;
        self.dnd = dnd;
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn icone_dessinee() {
        let px = super::APP_ICON;
        assert_eq!(px.len(), 32 * 32 * 4);
        let opaques = px.chunks_exact(4).filter(|p| p[3] > 200).count();
        assert!(opaques > 200, "icône presque vide : {opaques} pixels opaques");
    }
}
