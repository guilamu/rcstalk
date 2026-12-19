//! Textes côté Rust : clé anglaise -> français ou espagnol, d'après i18n/textes.json
//! (le même fichier sert à produire les .po de l'interface Slint).

use std::collections::HashMap;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, Ordering};

/// Langues proposées, dans l'ordre de la liste des Paramètres.
pub const LANGUAGES: [&str; 3] = ["en", "fr", "es"];

static LANG: AtomicU8 = AtomicU8::new(0);

fn table() -> &'static HashMap<&'static str, [&'static str; 2]> {
    static T: OnceLock<HashMap<&'static str, [&'static str; 2]>> = OnceLock::new();
    T.get_or_init(|| {
        let v: Vec<HashMap<String, String>> =
            serde_json::from_str(include_str!("../i18n/textes.json")).expect("i18n/textes.json");
        let leak = |s: &String| -> &'static str { Box::leak(s.clone().into_boxed_str()) };
        v.iter()
            .filter_map(|e| {
                Some((leak(e.get("en")?), [leak(e.get("fr")?), leak(e.get("es")?)]))
            })
            .collect()
    })
}

/// Rang de `code` dans [`LANGUAGES`] (anglais si inconnu).
pub fn index(code: &str) -> usize {
    LANGUAGES.iter().position(|l| *l == code).unwrap_or(0)
}

/// Change la langue des textes Rust et de l'interface Slint (à appeler après la
/// création de la première fenêtre).
pub fn set(code: &str) {
    let i = set_rust(code);
    let slint_code = if i == 0 { "" } else { LANGUAGES[i] };
    if let Err(e) = slint::select_bundled_translation(slint_code) {
        tracing::warn!(?e, "langue de l'interface");
    }
}

/// Langue des seuls textes Rust (fenêtre de connexion, sans Slint) ; rend son rang.
pub fn set_rust(code: &str) -> usize {
    let i = index(code);
    LANG.store(i as u8, Ordering::Relaxed);
    i
}

/// Texte traduit ; la clé anglaise si la langue est l'anglais ou la clé est absente.
pub fn tr(en: &'static str) -> &'static str {
    match LANG.load(Ordering::Relaxed) {
        0 => en,
        i => table().get(en).map(|t| t[i as usize - 1]).unwrap_or(en),
    }
}

/// Comme [`tr`], chaque `{}` étant remplacé, dans l'ordre, par un argument.
pub fn trf(en: &'static str, args: &[&dyn std::fmt::Display]) -> String {
    let mut out = String::new();
    let mut parts = tr(en).split("{}");
    out.push_str(parts.next().unwrap_or(""));
    for (k, p) in parts.enumerate() {
        if let Some(a) = args.get(k) {
            out.push_str(&a.to_string());
        }
        out.push_str(p);
    }
    out
}

/// La langue est commune à tout le programme : les tests qui en dépendent prennent ce
/// verrou, pour ne pas se gêner (ils tournent en parallèle). Remet l'anglais.
#[cfg(test)]
pub fn test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    set_rust("en");
    guard
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn traductions() {
        let _langue = test_lock();
        // Toutes les entrées ont les trois langues et le même nombre de {}.
        for (en, [fr, es]) in table() {
            let n = en.matches("{}").count();
            assert_eq!(fr.matches("{}").count(), n, "{en}");
            assert_eq!(es.matches("{}").count(), n, "{en}");
        }
        LANG.store(1, Ordering::Relaxed);
        assert_eq!(trf("Write to {}", &[&"0612"]), "Écrire au 0612");
        LANG.store(0, Ordering::Relaxed);
        assert_eq!(tr("Quit"), "Quit");
    }
}
