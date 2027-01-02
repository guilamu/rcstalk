// RCSTalk : client SMS/RCS de bureau à petites fenêtres.
#![cfg_attr(all(not(debug_assertions), windows), windows_subsystem = "windows")]

mod backend;
mod codes;
#[cfg_attr(target_os = "linux", path = "dpapi_linux.rs")]
mod dpapi;
mod events;
mod i18n;
mod login;
mod media;
mod settings;
mod tray;
mod ui;
mod updates;
#[cfg_attr(target_os = "linux", path = "win_linux.rs")]
mod win;

slint::include_modules!();

/// Journaux détaillés du protocole (jamais les cookies) seulement en mise au point.
#[cfg(debug_assertions)]
const DEFAULT_LOGS: &str = "warn,gmessages_proto=debug";
#[cfg(not(debug_assertions))]
const DEFAULT_LOGS: &str = "warn";

/// `Targets` lit RUST_LOG (« module=niveau,… ») comme `EnvFilter`, mais sans embarquer un
/// moteur d'expressions régulières.
fn start_logs() {
    use tracing_subscriber::{filter::Targets, layer::SubscriberExt, util::SubscriberInitExt};
    let filter: Targets = std::env::var("RUST_LOG")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or_else(|| DEFAULT_LOGS.parse().unwrap_or_default());
    tracing_subscriber::registry()
        .with(tracing_subscriber::fmt::layer().with_writer(std::io::stderr))
        .with(filter)
        .init();
}

fn main() -> Result<(), slint::PlatformError> {
    // Processus fils de la connexion Google : rien d'autre ne doit écrire sur la sortie.
    for a in std::env::args() {
        if a == login::ARG || a == login::ARG_RENEW {
            login::run_window(a == login::ARG_RENEW);
        }
    }

    // Mode démonstration (captures d'écran) : données fictives, sans téléphone.
    let args: Vec<String> = std::env::args().collect();
    let demo = args.iter().any(|a| a == "--demo");
    if demo {
        settings::set_demo();
    }

    let updated = updates::wait_for_previous();

    // Une seule instance : un second lancement montre la fenêtre de la première.
    if !demo && !win::claim_single_instance() {
        return Ok(());
    }
    if !demo {
        media::clear_temp_files();
    }

    start_logs();

    let settings = if demo {
        let has = |opt: &str| args.iter().any(|a| a == opt);
        ui::demo::settings(has("--dark"), has("--no-taskbar"))
    } else {
        settings::Settings::load()
    };
    win::init_windows()?;
    ui::use_noto_emoji();
    let main = MainWindow::new()?;
    i18n::set(&settings.language);
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    // Affiche la liste, sauf démarrage caché près de l'horloge (jamais après une mise à jour).
    ui::init(&main, cmd_tx, settings, updated);
    if demo {
        ui::demo::spawn(cmd_rx);
        let path_after = |opt: &str| args.iter().position(|a| a == opt).and_then(|i| args.get(i + 1)).map(Into::into);
        ui::demo::start(path_after("--shots"), path_after("--video"));
    } else {
        backend::spawn(cmd_rx);
    }

    // Tourne même sans fenêtre visible (icône près de l'horloge) ; « Quitter » l'arrête.
    slint::run_event_loop_until_quit()
}
