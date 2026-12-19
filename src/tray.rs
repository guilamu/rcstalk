//! Icône près de l'horloge : celle de l'application (couleur ou blanche), pastille des
//! non-lus, menu des conversations récentes.

use tray_icon::menu::{Menu, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

pub const MENU_OPEN: &str = "ouvrir";
pub const MENU_SETTINGS: &str = "parametres";
pub const MENU_QUIT: &str = "quitter";
pub const MENU_UPDATE: &str = "mise-a-jour";
pub const MENU_READ_ALL: &str = "tout-lu";
/// Préfixe des entrées de conversation, suivi de l'identifiant.
pub const MENU_CONV: &str = "conv:";

pub struct Tray {
    icon: TrayIcon,
    look: (bool, bool),
    entries: Vec<(String, String)>,
    /// Nouvelle version annoncée dans le menu.
    update: Option<String>,
    /// Info-bulle affichée (Windows n'est appelé que si elle change).
    tip: String,
}

/// Icône de l'application (ui/icons/app.svg) à 32 px ; en blanc uni si `monochrome` ;
/// pastille rouge en haut à droite s'il y a des non-lus.
fn draw(monochrome: bool, dot: bool) -> Icon {
    const N: u32 = 32;
    let mut rgba = render_app_icon(N);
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

/// L'icône SVG de l'application, en RVBA non prémultiplié, `n`×`n` pixels.
fn render_app_icon(n: u32) -> Vec<u8> {
    let tree = resvg::usvg::Tree::from_data(
        include_bytes!("../ui/icons/app.svg"),
        &resvg::usvg::Options::default(),
    )
    .expect("icône SVG");
    let mut pixmap = resvg::tiny_skia::Pixmap::new(n, n).expect("image");
    let s = n as f32 / tree.size().width().max(tree.size().height());
    resvg::render(&tree, resvg::tiny_skia::Transform::from_scale(s, s), &mut pixmap.as_mut());
    pixmap
        .pixels()
        .iter()
        .flat_map(|p| {
            let c = p.demultiply();
            [c.red(), c.green(), c.blue(), c.alpha()]
        })
        .collect()
}

impl Tray {
    pub fn new(monochrome: bool, dot: bool) -> Option<Tray> {
        let icon = TrayIconBuilder::new()
            .with_icon(draw(monochrome, dot))
            .with_tooltip("RCSTalk")
            .with_menu_on_left_click(false)
            .build()
            .map_err(|e| tracing::warn!(%e, "icône près de l'horloge impossible"))
            .ok()?;
        let mut t = Tray {
            icon,
            look: (monochrome, dot),
            entries: Vec::new(),
            update: None,
            tip: String::new(),
        };
        t.set_menu(Vec::new(), None, true);
        Some(t)
    }

    /// Change l'icône si l'aspect a changé.
    pub fn set_look(&mut self, monochrome: bool, dot: bool, unread: usize) {
        if self.look != (monochrome, dot) {
            self.look = (monochrome, dot);
            let _ = self.icon.set_icon(Some(draw(monochrome, dot)));
        }
        let tip = match unread {
            0 => "RCSTalk".to_string(),
            1 => crate::i18n::tr("RCSTalk: 1 unread conversation").to_string(),
            n => crate::i18n::trf("RCSTalk: {} unread conversations", &[&n]),
        };
        if tip != self.tip {
            let _ = self.icon.set_tooltip(Some(tip.as_str()));
            self.tip = tip;
        }
    }

    /// Menu : nouvelle version s'il y en a une, ouvrir, conversations récentes (id, libellé), paramètres, quitter.
    pub fn set_menu(&mut self, entries: Vec<(String, String)>, update: Option<String>, force: bool) {
        if !force && entries == self.entries && update == self.update {
            return;
        }
        let menu = Menu::new();
        // Numéro de version, en tête et grisé.
        let _ = menu.append(&MenuItem::new(concat!("RCSTalk v", env!("CARGO_PKG_VERSION")), false, None));
        if let Some(v) = &update {
            let label = crate::i18n::trf("Version {} is available", &[v]);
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
        let _ = menu.append(&MenuItem::with_id(MENU_READ_ALL, crate::i18n::tr("Mark all as read"), true, None));
        let _ = menu.append(&MenuItem::with_id(MENU_SETTINGS, crate::i18n::tr("Settings…"), true, None));
        let _ = menu.append(&MenuItem::with_id(MENU_QUIT, crate::i18n::tr("Quit"), true, None));
        self.icon.set_menu(Some(Box::new(menu)));
        self.entries = entries;
        self.update = update;
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn icone_dessinee() {
        let px = super::render_app_icon(32);
        assert_eq!(px.len(), 32 * 32 * 4);
        let opaques = px.chunks_exact(4).filter(|p| p[3] > 200).count();
        assert!(opaques > 200, "icône presque vide : {opaques} pixels opaques");
    }
}
