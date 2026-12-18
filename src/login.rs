//! Connexion au compte Google dans une fenêtre WebView2, pour l'association par compte.
//!
//! La fenêtre tourne dans un processus fils (`rcstalk.exe --connexion-google`) : sa boucle
//! d'événements (tao) ne peut pas cohabiter avec celle de Slint. Le fils écrit en JSON sur
//! sa sortie standard (un tube, jamais un fichier) les cookies de messages.google.com et
//! l'identité du navigateur qui les a obtenus, puis s'arrête. La navigation est privée :
//! rien n'est gardé sur le disque par WebView2.

use std::collections::BTreeMap;
use std::io::Write;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

pub const ARG: &str = "--connexion-google";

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

/// Côté fils : ouvre la fenêtre, attend les cookies, les écrit, quitte.
pub fn run_window() -> ! {
    use tao::event::{Event, StartCause, WindowEvent};
    use tao::event_loop::{ControlFlow, EventLoop};
    use tao::window::WindowBuilder;
    use wry::WebViewBuilder;

    crate::i18n::set_rust(&crate::settings::Settings::load().language);
    let event_loop = EventLoop::new();
    let window = WindowBuilder::new()
        .with_title(crate::i18n::tr("RCSTalk - sign in to Google"))
        .with_inner_size(tao::dpi::LogicalSize::new(480.0, 680.0))
        .build(&event_loop)
        .unwrap_or_else(|_| std::process::exit(2));
    let botguard: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let bg_slot = botguard.clone();
    // Dossier de travail de WebView2 hors du dossier du programme (qui peut être protégé).
    let mut context = wry::WebContext::new(
        dirs::data_local_dir().map(|d| d.join("RCSTalk").join("WebView2")),
    );
    let webview = WebViewBuilder::new_with_web_context(&mut context)
        .with_url(START)
        .with_incognito(true)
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
                if identity.lock().map(|g| g.is_none()).unwrap_or(false) {
                    let slot = identity.clone();
                    let _ = webview.evaluate_script_with_callback(IDENTITY_JS, move |r| {
                        // Le résultat est la chaîne JSON, elle-même encodée en JSON.
                        let parsed = serde_json::from_str::<String>(&r)
                            .ok()
                            .and_then(|s| serde_json::from_str::<Identity>(&s).ok());
                        if let (Some(id), Ok(mut g)) = (parsed, slot.lock()) {
                            *g = Some(id);
                        }
                    });
                }
                // 1. Attendre la connexion (cookies, dont OSID).
                if cookies_ready.is_none() {
                    let Ok(cookies) = webview.cookies_for_url(COOKIE_URL) else { return };
                    let map: BTreeMap<String, String> = cookies
                        .iter()
                        .map(|c| (c.name().to_string(), c.value().to_string()))
                        .collect();
                    if !(map.contains_key("SID") && map.contains_key("SAPISID")) {
                        return;
                    }
                    let since = *first_seen.get_or_insert_with(Instant::now);
                    if !(map.contains_key("OSID") || since.elapsed() > OSID_GRACE) {
                        return;
                    }
                    cookies_ready = Some(map);
                }
                // 2. Fabriquer le jeton BotGuard dans la page, juste avant de partir.
                let started = *botguard_started.get_or_insert_with(|| {
                    let _ = webview.evaluate_script(&botguard_script());
                    Instant::now()
                });
                let token = botguard.lock().ok().and_then(|g| g.clone());
                if token.is_some() || started.elapsed() > BOTGUARD_WAIT {
                    // Relire les cookies : la page a pu les renouveler entre-temps.
                    let map = webview
                        .cookies_for_url(COOKIE_URL)
                        .ok()
                        .map(|cs| {
                            cs.iter()
                                .map(|c| (c.name().to_string(), c.value().to_string()))
                                .collect::<BTreeMap<_, _>>()
                        })
                        .filter(|m| m.contains_key("SID"))
                        .or_else(|| cookies_ready.clone())
                        .unwrap_or_default();
                    let login = Login {
                        cookies: map,
                        identity: identity.lock().ok().and_then(|g| g.clone()),
                        botguard: token,
                    };
                    let json = serde_json::to_string(&login).unwrap_or_default();
                    let mut out = std::io::stdout().lock();
                    let _ = out.write_all(json.as_bytes());
                    let _ = out.flush();
                    std::process::exit(0);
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
