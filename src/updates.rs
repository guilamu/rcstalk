//! Annonce des nouvelles versions : une demande à GitHub après le démarrage, puis une par
//! jour. Rien n'est téléchargé ni installé ; seul le numéro de version est lu.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tokio::sync::Notify;

const RELEASES: &str = "https://github.com/guilamu/rcstalk/releases";
/// Laisse d'abord la connexion au téléphone se faire.
const FIRST: Duration = Duration::from_secs(20);
const EVERY: Duration = Duration::from_secs(24 * 3600);
/// Après un échec (hors ligne, GitHub indisponible).
const RETRY: Duration = Duration::from_secs(3600);

static ENABLED: AtomicBool = AtomicBool::new(false);
static CHANGED: Notify = Notify::const_new();

/// Réglage « Vérifier les mises à jour » : réactivé, il relance une vérification.
pub fn set_enabled(on: bool) {
    if ENABLED.swap(on, Ordering::Relaxed) != on {
        CHANGED.notify_one();
    }
}

/// Tourne tant que RCSTalk est ouvert ; dort entre deux vérifications.
pub async fn watch() {
    tokio::time::sleep(FIRST).await;
    loop {
        // Un changement déjà signalé (lecture des réglages au démarrage) ne compte plus.
        let _ = tokio::time::timeout(Duration::ZERO, CHANGED.notified()).await;
        if !ENABLED.load(Ordering::Relaxed) {
            CHANGED.notified().await;
            continue;
        }
        let wait = match latest().await {
            Some(v) => {
                if is_newer(v, current()) {
                    let v = text(v);
                    crate::ui::post(move |s| s.update_available(&v));
                }
                EVERY
            }
            None => RETRY,
        };
        tokio::select! {
            _ = tokio::time::sleep(wait) => {}
            _ = CHANGED.notified() => {}
        }
    }
}

/// Page d'une version. L'adresse est refaite ici, jamais reprise de la réponse de GitHub.
pub fn page(version: &str) -> Option<String> {
    parse(version).map(|v| format!("{RELEASES}/tag/v{}", text(v)))
}

type Version = (u32, u32, u32);

/// Dernière version publiée : GitHub y renvoie depuis `/releases/latest` (les brouillons et
/// les préversions n'en font pas partie).
async fn latest() -> Option<Version> {
    let client = reqwest::Client::builder()
        .user_agent("RCSTalk")
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(20))
        .build()
        .ok()?;
    let r = client.head(format!("{RELEASES}/latest")).send().await.ok()?;
    version_in(r.headers().get("location")?.to_str().ok()?)
}

fn version_in(location: &str) -> Option<Version> {
    parse(location.strip_prefix(RELEASES)?.strip_prefix("/tag/v")?)
}

/// « 0.1.5 », rien d'autre.
fn parse(s: &str) -> Option<Version> {
    let mut it = s.split('.').map(|p| {
        let digits = !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
        digits.then(|| p.parse::<u32>().ok()).flatten()
    });
    let v = (it.next()??, it.next()??, it.next()??);
    it.next().is_none().then_some(v)
}

fn text((a, b, c): Version) -> String {
    format!("{a}.{b}.{c}")
}

fn current() -> Version {
    parse(env!("CARGO_PKG_VERSION")).unwrap_or((u32::MAX, 0, 0))
}

fn is_newer(v: Version, than: Version) -> bool {
    v > than
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert_eq!(parse("0.1.5"), Some((0, 1, 5)));
        for bad in ["", "0.1", "0.1.5.1", "v0.1.5", "0.1.x", "0.1.+5", "0.1.5-beta", "0.1.5/../..", "0.1.99999999999"] {
            assert_eq!(parse(bad), None, "{bad}");
        }
        // Comparées comme des nombres, pas comme du texte.
        assert!(is_newer((0, 1, 10), (0, 1, 9)) && is_newer((0, 2, 0), (0, 1, 10)) && is_newer((1, 0, 0), (0, 9, 9)));
        assert!(!is_newer((0, 1, 5), (0, 1, 5)) && !is_newer((0, 1, 4), (0, 1, 5)));
        assert_ne!(current().0, u32::MAX);
    }

    #[test]
    fn adresses() {
        assert_eq!(version_in("https://github.com/guilamu/rcstalk/releases/tag/v0.1.5"), Some((0, 1, 5)));
        assert_eq!(version_in("https://example.com/guilamu/rcstalk/releases/tag/v9.9.9"), None);
        assert_eq!(version_in("https://github.com/guilamu/rcstalk/releases"), None);
        assert_eq!(page("0.1.5").as_deref(), Some("https://github.com/guilamu/rcstalk/releases/tag/v0.1.5"));
        assert_eq!(page("0.1.5?x"), None);
    }

    /// Demande réelle à GitHub : `cargo test -- --ignored`.
    #[tokio::test]
    #[ignore]
    async fn derniere_version_en_ligne() {
        let v = latest().await.expect("réponse de GitHub");
        println!("dernière version : {}", text(v));
        assert!(v >= (0, 1, 3));
    }
}
