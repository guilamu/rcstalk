//! Nouvelles versions : une demande à GitHub après le démarrage, puis une par jour, où seul
//! le numéro de version est lu. Le bouton « Mettre à jour » télécharge le zip de cette
//! version, met l'exécutable à la place de celui-ci et relance RCSTalk.
//!
//! Sous Linux, l'AppImage remplace le zip et l'exécutable.

use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tokio::sync::Notify;

use crate::{backend, settings, ui, win};

const RELEASES: &str = "https://github.com/guilamu/rcstalk/releases";
/// Laisse d'abord la connexion au téléphone se faire.
const FIRST: Duration = Duration::from_secs(20);
const EVERY: Duration = Duration::from_secs(24 * 3600);
/// Après un échec (hors ligne, GitHub indisponible).
const RETRY: Duration = Duration::from_secs(3600);
/// Bien au-delà d'un zip de RCSTalk (8 Mo) : au-delà, le téléchargement s'arrête.
const ZIP_MAX: usize = 100 << 20;

/// Argument du lancement qui suit une mise à jour, avant le numéro de l'ancien processus.
const ARG: &str = "--mis-a-jour";
/// À côté de l'exécutable : la version téléchargée, puis l'ancienne.
const NEW: &str = ".new";
const OLD: &str = ".old";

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
    clear_files();
    // Essai : la dernière version publiée est proposée même si elle n'est pas plus récente.
    let test = std::env::var_os("RCSTALK_TEST_UPDATE").is_some();
    loop {
        // Un changement déjà signalé (lecture des réglages au démarrage) ne compte plus.
        let _ = tokio::time::timeout(Duration::ZERO, CHANGED.notified()).await;
        if !ENABLED.load(Ordering::Relaxed) {
            CHANGED.notified().await;
            continue;
        }
        let wait = match latest().await {
            Some(v) => {
                if test || is_newer(v, current()) {
                    let v = text(v);
                    ui::post(move |s| s.update_available(&v));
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

/// « Vérifier maintenant » (Paramètres), même si la vérification quotidienne est coupée.
pub fn check_now() {
    std::thread::spawn(|| {
        // Démonstration : pas de réseau, rien de plus récent.
        let found = if settings::demo() {
            Some(current())
        } else {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build();
            rt.ok().and_then(|rt| rt.block_on(latest()))
        };
        let test = std::env::var_os("RCSTALK_TEST_UPDATE").is_some();
        let newer = found.map(|v| (test || is_newer(v, current())).then(|| text(v)));
        ui::post(move |s| s.update_checked(newer));
    });
}

/// Page d'une version. L'adresse est refaite ici, jamais reprise de la réponse de GitHub.
pub fn page(version: &str) -> Option<String> {
    parse(version).map(|v| format!("{RELEASES}/tag/v{}", text(v)))
}

/// Télécharge la version (dans un fil à part) et la pose à côté de l'exécutable, sans y
/// toucher. L'interface choisit ensuite le moment de `replace_and_start`.
pub fn install(version: &str) {
    // Démonstration : ni réseau, ni fichier.
    let Some(v) = parse(version).filter(|_| !settings::demo()) else { return };
    std::thread::spawn(move || match prepare(v) {
        Ok(()) => ui::post(|s| s.update_ready()),
        Err(e) => {
            let e = e.to_string();
            ui::post(move |s| s.update_failed(&e));
        }
    });
}

fn prepare(v: Version) -> Result<(), Box<dyn Error>> {
    let exe = program()?;
    let dir = work_dir().ok_or("no local application data folder")?;
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    let zip = rt.block_on(download(v))?;
    unpack(&zip, &dir, &exe)
}

/// Le zip publié par `.github/workflows/release.yml`.
fn archive(v: Version) -> String {
    let v = text(v);
    let file = if cfg!(windows) { "windows-x64.zip" } else { "x86_64.AppImage" };
    format!("{RELEASES}/download/v{v}/rcstalk-{v}-{file}")
}

async fn download(v: Version) -> Result<Vec<u8>, Box<dyn Error>> {
    let client = reqwest::Client::builder()
        .user_agent("RCSTalk")
        .https_only(true)
        .connect_timeout(Duration::from_secs(20))
        .read_timeout(Duration::from_secs(30))
        .build()?;
    let mut r = client.get(archive(v)).send().await?.error_for_status()?;
    let total = r.content_length().unwrap_or(0);
    let mut zip = Vec::new();
    let mut shown = 0;
    while let Some(chunk) = r.chunk().await? {
        if zip.len() + chunk.len() > ZIP_MAX {
            return Err("download too large".into());
        }
        zip.extend_from_slice(&chunk);
        let percent = (zip.len() as u64 * 100).checked_div(total).unwrap_or(0).min(100) as i32;
        if percent != shown {
            shown = percent;
            ui::post(move |s| s.update_progress(percent));
        }
    }
    Ok(zip)
}

/// Dossier de travail du téléchargement, effacé ensuite.
fn work_dir() -> Option<PathBuf> {
    dirs::data_local_dir().map(|d| d.join("RCSTalk").join("update"))
}

/// Le `tar.exe` de Windows (depuis Windows 10 1803) lit les zips et en vérifie les sommes de
/// contrôle. Lancé dans le dossier de travail, sans fenêtre de console.
#[cfg(windows)]
fn tar(dir: &Path) -> Command {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let windows = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    let mut c = Command::new(Path::new(&windows).join(r"System32\tar.exe"));
    c.current_dir(dir).creation_flags(CREATE_NO_WINDOW);
    c
}

/// Extrait l'exécutable du zip dans `dir`, puis le copie à côté de `exe`. Échoue donc ici, avant
/// tout remplacement, si le zip est abîmé ou si le dossier de RCSTalk est protégé.
#[cfg(windows)]
fn unpack(zip: &[u8], dir: &Path, exe: &Path) -> Result<(), Box<dyn Error>> {
    std::fs::create_dir_all(dir)?;
    std::fs::write(dir.join("update.zip"), zip)?;
    let out = tar(dir).args(["-xf", "update.zip", "rcstalk.exe"]).output()?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().into());
    }
    std::fs::copy(dir.join("rcstalk.exe"), beside(exe, NEW))?;
    let _ = std::fs::remove_dir_all(dir);
    Ok(())
}

/// L'AppImage reçue, posée à côté de celle qui tourne. (Un téléchargement interrompu a déjà
/// échoué : sa longueur est connue d'avance.)
#[cfg(target_os = "linux")]
fn unpack(image: &[u8], _dir: &Path, exe: &Path) -> Result<(), Box<dyn Error>> {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    // En-tête ELF, puis la marque des AppImage de type 2.
    if !image.starts_with(b"\x7fELF") || image.get(8..11) != Some(b"AI\x02".as_slice()) {
        return Err("the downloaded file is not an AppImage".into());
    }
    let new = beside(exe, NEW);
    let _ = std::fs::remove_file(&new);
    let mut f = std::fs::File::create_new(&new)?;
    f.write_all(image)?;
    f.set_permissions(std::fs::Permissions::from_mode(0o755))?;
    f.sync_all()?;
    Ok(())
}

/// Le fichier que remplace une mise à jour.
#[cfg(windows)]
fn program() -> std::io::Result<PathBuf> {
    std::env::current_exe()
}

/// Seulement l'AppImage : une version compilée soi-même n'est jamais remplacée. Un lien vers elle
/// reste un lien.
#[cfg(target_os = "linux")]
fn program() -> std::io::Result<PathBuf> {
    let image = win::appimage().ok_or_else(|| std::io::Error::other("RCSTalk is not running from its AppImage"))?;
    std::fs::canonicalize(image)
}

/// « rcstalk.exe » → « rcstalk.exe.new ».
fn beside(exe: &Path, suffix: &str) -> PathBuf {
    let mut p = exe.as_os_str().to_owned();
    p.push(suffix);
    p.into()
}

/// Met la version téléchargée à la place de l'exécutable. Windows laisse renommer un programme
/// en marche, pas l'effacer : l'ancien l'est au lancement suivant. Un échec le remet en place.
fn swap(exe: &Path) -> std::io::Result<()> {
    let old = beside(exe, OLD);
    std::fs::rename(exe, &old)?;
    std::fs::rename(beside(exe, NEW), exe).inspect_err(|_| {
        let _ = std::fs::rename(&old, exe);
    })
}

/// Remplace l'exécutable et lance la nouvelle version, qui attend la fin de ce processus.
/// L'appelant n'a plus qu'à quitter.
pub fn replace_and_start() -> std::io::Result<()> {
    let exe = program()?;
    swap(&exe)?;
    let started = Command::new(&exe).arg(ARG).arg(std::process::id().to_string()).spawn();
    started.map(|_| ()).inspect_err(|_| {
        let _ = std::fs::rename(&exe, beside(&exe, NEW));
        let _ = std::fs::rename(beside(&exe, OLD), &exe);
    })
}

/// Au lancement : après une mise à jour, laisse d'abord finir l'ancienne version (réglages
/// enregistrés, une seule instance à la fois). Vrai après une mise à jour.
pub fn wait_for_previous() -> bool {
    let pid: Option<u32> = std::env::args().skip_while(|a| a != ARG).nth(1).and_then(|p| p.parse().ok());
    if let Some(pid) = pid {
        win::wait_for_exit(pid, 30_000);
    }
    pid.is_some()
}

/// Restes d'une mise à jour, finie ou non.
fn clear_files() {
    if let Ok(exe) = program() {
        let _ = std::fs::remove_file(beside(&exe, OLD));
        let _ = std::fs::remove_file(beside(&exe, NEW));
    }
    if let Some(dir) = work_dir() {
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// Garde la raison d'un échec : l'exécutable n'a pas de console.
pub fn log_failure(error: &str) {
    if !settings::demo() {
        backend::log_session(&format!("update failed: {error}"));
    }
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
    let v = version_in(r.headers().get("location")?.to_str().ok()?)?;
    #[cfg(target_os = "linux")]
    if is_newer(v, current()) && !has_appimage(&client, v).await? {
        return Some(current());
    }
    Some(v)
}

/// Une version peut sortir pour Windows seulement : elle n'est alors pas annoncée ici. `None` :
/// pas de réponse claire.
#[cfg(target_os = "linux")]
async fn has_appimage(client: &reqwest::Client, v: Version) -> Option<bool> {
    // GitHub renvoie vers son stockage si le fichier existe : inutile d'y aller.
    let status = client.head(archive(v)).send().await.ok()?.status();
    if status == reqwest::StatusCode::NOT_FOUND { Some(false) } else { status.is_redirection().then_some(true) }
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
        let base = "https://github.com/guilamu/rcstalk/releases/download/v0.1.25/rcstalk-0.1.25-";
        let file = if cfg!(windows) { "windows-x64.zip" } else { "x86_64.AppImage" };
        assert_eq!(archive((0, 1, 25)), format!("{base}{file}"));
    }

    /// Du zip reçu à l'exécutable remplacé, avec de faux fichiers.
    #[cfg(windows)]
    #[test]
    fn remplacement() {
        let dir = std::env::temp_dir().join(format!("rcstalk-test-remplacement-{}", std::process::id()));
        let (work, app) = (dir.join("work"), dir.join("Été 2026"));
        std::fs::create_dir_all(&app).unwrap();
        std::fs::write(dir.join("rcstalk.exe"), "nouveau").unwrap();
        assert!(tar(&dir).args(["-a", "-cf", "source.zip", "rcstalk.exe"]).status().unwrap().success());
        let zip = std::fs::read(dir.join("source.zip")).unwrap();
        // L'exécutable a pu être renommé.
        let exe = app.join("Messagerie d'été.exe");
        std::fs::write(&exe, "ancien").unwrap();
        let read = |p: &Path| std::fs::read_to_string(p).unwrap();

        // Zip coupé : refusé, rien n'est posé à côté de l'exécutable, qui reste en place.
        assert!(unpack(&zip[..zip.len() / 2], &work, &exe).is_err());
        assert!(!beside(&exe, NEW).exists());
        assert!(swap(&exe).is_err());
        assert_eq!(read(&exe), "ancien");

        unpack(&zip, &work, &exe).unwrap();
        assert_eq!(read(&exe), "ancien");
        assert!(!work.exists());
        swap(&exe).unwrap();
        assert_eq!(read(&exe), "nouveau");
        assert_eq!(read(&beside(&exe, OLD)), "ancien");
        assert!(!beside(&exe, NEW).exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// De l'AppImage reçue à celle remplacée, avec de faux fichiers.
    #[cfg(target_os = "linux")]
    #[test]
    fn remplacement() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("rcstalk-test-remplacement-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("Messagerie d'été.AppImage");
        std::fs::write(&exe, "ancien").unwrap();
        // Page d'erreur, ou simple programme : refusés, rien n'est posé à côté.
        for bad in [&b"<html>"[..], b"\x7fELF\x02\x01\x01\0\0\0\0\0", b"\x7fELF"] {
            assert!(unpack(bad, &dir, &exe).is_err());
        }
        assert!(!beside(&exe, NEW).exists());
        let new = b"\x7fELF\x02\x01\x01\0AI\x02nouveau";
        unpack(new, &dir, &exe).unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), b"ancien");
        swap(&exe).unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), new);
        assert_eq!(std::fs::metadata(&exe).unwrap().permissions().mode() & 0o777, 0o755);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Demande réelle à GitHub : `cargo test -- --ignored`.
    #[cfg(windows)]
    #[tokio::test]
    #[ignore]
    async fn derniere_version_en_ligne() {
        let v = latest().await.expect("réponse de GitHub");
        println!("dernière version : {}", text(v));
        assert!(v >= (0, 1, 3));
        // Son zip se télécharge et contient bien l'exécutable.
        let dir = std::env::temp_dir().join(format!("rcstalk-test-zip-{}", std::process::id()));
        let exe = dir.join("rcstalk.exe");
        unpack(&download(v).await.expect("zip"), &dir.join("work"), &exe).expect("exécutable");
        assert!(std::fs::metadata(beside(&exe, NEW)).unwrap().len() > 5 << 20);
        let _ = std::fs::remove_dir_all(dir);
    }
}
