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

use std::collections::BTreeMap;
use std::io::Write;
use std::process::Stdio;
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
/// Codes de sortie : 0 réussi, 1 fenêtre fermée, 2 WebView2 absent, 3 connexion à refaire.
pub fn run_window(renew: bool) -> ! {
    use tao::event::{Event, StartCause, WindowEvent};
    use tao::event_loop::{ControlFlow, EventLoop};
    use tao::window::WindowBuilder;
    use wry::WebViewBuilder;

    crate::i18n::set_rust(&crate::settings::Settings::load().language);
    let event_loop = EventLoop::new();
    let window = WindowBuilder::new()
        .with_title(crate::i18n::tr("RCSTalk - sign in to Google"))
        .with_inner_size(tao::dpi::LogicalSize::new(480.0, 680.0))
        .with_visible(!renew)
        .build(&event_loop)
        .unwrap_or_else(|_| std::process::exit(2));
    let botguard: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let bg_slot = botguard.clone();
    // Dernière page entièrement chargée, et quand.
    let loaded: Arc<Mutex<Option<(Instant, String)>>> = Arc::new(Mutex::new(None));
    let loaded_slot = loaded.clone();
    let mut context = wry::WebContext::new(profile_dir());
    let webview = WebViewBuilder::new_with_web_context(&mut context)
        .with_url(if renew { RENEW_START } else { START })
        .with_on_page_load_handler(move |event, url| {
            if let Ok(mut g) = loaded_slot.lock() {
                *g = matches!(event, wry::PageLoadEvent::Finished).then(|| (Instant::now(), url));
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
        })
        .build(&window)
        .unwrap_or_else(|_| std::process::exit(2));

    let mut webview = Some(webview);
    let started_at = Instant::now();
    let period = Duration::from_millis(1500);
    let mut first_seen: Option<Instant> = None;
    let mut botguard_started: Option<Instant> = None;
    let mut cookies_ready: Option<BTreeMap<String, String>> = None;
    let identity: Arc<Mutex<Option<Identity>>> = Arc::new(Mutex::new(None));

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
                if renew {
                    let page = loaded.lock().ok().and_then(|g| g.clone());
                    let cookies = match page {
                        Some((at, url)) if url.starts_with("https://messages.google.com/") => {
                            if at.elapsed() < RENEW_SETTLE {
                                return;
                            }
                            read_cookies(view).filter(|m| m.contains_key("OSID") && m.contains_key("SAPISID"))
                        }
                        Some((at, _)) if at.elapsed() > RENEW_STUCK => None,
                        _ if started_at.elapsed() > RENEW_MAX => None,
                        _ => return,
                    };
                    if let Some(cookies) = cookies {
                        let identity = identity.lock().ok().and_then(|g| g.clone());
                        finish(&mut webview, Some(Login { cookies, identity, botguard: None }));
                    }
                    finish(&mut webview, None);
                }
                // 1. Attendre la connexion (cookies, dont OSID).
                if cookies_ready.is_none() {
                    let Some(map) = read_cookies(view).filter(|m| m.contains_key("SAPISID")) else { return };
                    let since = *first_seen.get_or_insert_with(Instant::now);
                    if !(map.contains_key("OSID") || since.elapsed() > OSID_GRACE) {
                        return;
                    }
                    cookies_ready = Some(map);
                }
                // 2. Fabriquer le jeton BotGuard dans la page, juste avant de partir.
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
                    finish(&mut webview, Some(login));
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

/// Fin du fils : écrit le résultat, puis ferme le navigateur et lui laisse le temps
/// d'enregistrer son profil (un arrêt brutal perdrait les derniers cookies).
fn finish(webview: &mut Option<wry::WebView>, login: Option<Login>) -> ! {
    if let Some(l) = &login {
        let json = serde_json::to_string(l).unwrap_or_default();
        let mut out = std::io::stdout().lock();
        let _ = out.write_all(json.as_bytes());
        let _ = out.flush();
    }
    drop(webview.take());
    std::thread::sleep(Duration::from_secs(2));
    std::process::exit(if login.is_some() { 0 } else { 3 })
}

/// Cookies renouvelés sans rien demander. Erreur : il faut se reconnecter à la main.
pub async fn google_renew() -> Result<Login, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let child = tokio::process::Command::new(exe)
        .arg(ARG_RENEW)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .output();
    let out = tokio::time::timeout(RENEW_MAX + Duration::from_secs(20), child)
        .await
        .map_err(|_| "timed out".to_string())?
        .map_err(|e| e.to_string())?;
    match out.status.code() {
        Some(0) => serde_json::from_slice(&out.stdout).map_err(|_| "unreadable response".into()),
        Some(3) => Err("Google asks to sign in".into()),
        c => Err(format!("exit code {c:?}")),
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
        _ => return Err(crate::i18n::trf("could not open the sign-in window: {}", &[&"WebView2"])),
    }
    serde_json::from_slice(&out.stdout)
        .map_err(|_| crate::i18n::tr("unreadable response from the sign-in window.").into())
}
