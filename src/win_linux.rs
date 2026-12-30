//! Ce que Slint ne propose pas, sous Linux : même surface que `win.rs` (Windows), choisie dans
//! `main.rs`. Barre des tâches, premier plan et zone de travail passent par X11 (XWayland sous
//! Wayland) et les conventions EWMH ; la veille par logind, le thème par le portail du bureau.
//!
//! Première version : alexcarman (https://github.com/guilamu/rcstalk/pull/1).

use std::cell::Cell;
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle, WindowHandle,
    XlibDisplayHandle, XlibWindowHandle,
};
use slint::winit_030::winit::platform::x11::{EventLoopBuilderExtX11, WindowAttributesExtX11, WindowType};
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::xproto::{
    AtomEnum, ChangeWindowAttributesAux, ClientMessageEvent, ConnectionExt as _, EventMask, PropMode,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        WM_STATE,
        _NET_ACTIVE_WINDOW,
        _NET_WM_STATE,
        _NET_WM_STATE_DEMANDS_ATTENTION,
        _NET_WM_STATE_FULLSCREEN,
        _NET_WM_STATE_HIDDEN,
        _NET_WM_STATE_SKIP_PAGER,
        _NET_WM_STATE_SKIP_TASKBAR,
        _NET_WM_USER_TIME,
        _NET_WORKAREA,
    }
}

// ------------------------------------------------------------------ serveur X

struct X {
    conn: RustConnection,
    root: u32,
    atoms: Atoms,
}

/// Connexion au serveur X, partagée entre les fils. `None` : pas de serveur X (l'interface, qui
/// en a besoin aussi, ne démarre alors pas).
fn x() -> Option<&'static X> {
    static X11: OnceLock<Option<X>> = OnceLock::new();
    X11.get_or_init(|| {
        let (conn, screen) = x11rb::connect(None).ok()?;
        let root = conn.setup().roots.get(screen)?.root;
        let atoms = Atoms::new(&conn).ok()?.reply().ok()?;
        Some(X { conn, root, atoms })
    })
    .as_ref()
}

impl X {
    /// Valeurs 32 bits d'une propriété (vide : absente).
    fn read(&self, window: u32, property: u32, kind: impl Into<u32>) -> Vec<u32> {
        let reply = self.conn.get_property(false, window, property, kind, 0, 64).ok().and_then(|c| c.reply().ok());
        reply.and_then(|r| r.value32().map(|v| v.collect())).unwrap_or_default()
    }

    fn active_window(&self) -> u32 {
        self.read(self.root, self.atoms._NET_ACTIVE_WINDOW, AtomEnum::WINDOW).first().copied().unwrap_or(0)
    }

    /// Demande au gestionnaire de fenêtres (EWMH : message envoyé à la fenêtre racine).
    fn ask(&self, window: u32, kind: u32, data: [u32; 5]) {
        let mask = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
        let _ = self.conn.send_event(false, self.root, mask, ClientMessageEvent::new(32, window, kind, data));
        let _ = self.conn.flush();
    }

    /// Ajoute ou retire des états (deux au plus) de `_NET_WM_STATE`. Le gestionnaire de fenêtres
    /// n'écoute les demandes que pour une fenêtre affichée ; avant, il lit la propriété.
    fn set_state(&self, window: u32, states: [u32; 2], on: bool) {
        if self.read(window, self.atoms.WM_STATE, AtomEnum::ANY).first().is_none_or(|&s| s == 0) {
            let mut now = self.read(window, self.atoms._NET_WM_STATE, AtomEnum::ATOM);
            now.retain(|s| !states.contains(s));
            if on {
                now.extend(states.iter().filter(|&&s| s != 0));
            }
            let _ = self.conn.change_property32(PropMode::REPLACE, window, self.atoms._NET_WM_STATE, AtomEnum::ATOM, &now);
        }
        // Envoyé aussi dans ce cas : la fenêtre a pu être affichée entre-temps.
        self.ask(window, self.atoms._NET_WM_STATE, [u32::from(on), states[0], states[1], 1, 0]);
    }
}

/// Identifiant X11 d'une fenêtre, une fois créée.
pub fn hwnd(w: &slint::Window) -> Option<isize> {
    match w.window_handle().window_handle().ok()?.as_raw() {
        RawWindowHandle::Xlib(h) => Some(h.window as isize),
        RawWindowHandle::Xcb(h) => Some(h.window.get() as isize),
        _ => None,
    }
}

/// La fenêtre a le focus clavier (elle est au premier plan).
pub fn is_foreground(w: &slint::Window) -> bool {
    w.is_visible() && hwnd(w).is_some_and(|h| x().is_some_and(|x| x.active_window() as isize == h))
}

pub fn bring_to_front(w: &slint::Window) {
    if let (Some(h), Some(x)) = (hwnd(w), x()) {
        // 2 : à la demande de la personne (icône, second lancement, clic). Avec 1, le gestionnaire de
        // fenêtres peut se contenter de faire clignoter la barre des tâches.
        x.ask(h as u32, x.atoms._NET_ACTIVE_WINDOW, [2, x11rb::CURRENT_TIME, 0, 0, 0]);
    }
}

thread_local! {
    static WITHOUT_FOCUS: Cell<bool> = const { Cell::new(false) };
}

/// Prépare Slint, avant la première fenêtre : toujours X11, car Wayland ne laisse une application
/// ni placer ses alertes, ni quitter la barre des tâches.
pub fn init_windows() -> Result<(), slint::PlatformError> {
    private_dirs();
    let mut events = slint::winit_030::winit::event_loop::EventLoop::with_user_event();
    events.with_x11();
    slint::BackendSelector::new()
        .with_winit_event_loop_builder(events)
        .with_winit_window_attributes_hook(|a| {
            // Même nom que linux/rcstalk.desktop : le bureau y prend l'icône et le nom.
            let a = a.with_name("rcstalk", "rcstalk");
            if WITHOUT_FOCUS.get() { a.with_active(false).with_x11_window_type(vec![WindowType::Utility]) } else { a }
        })
        .select()
}

/// Crée une fenêtre qui ne prendra pas le focus en s'affichant.
pub fn without_focus<T>(create: impl FnOnce() -> T) -> T {
    WITHOUT_FOCUS.set(true);
    let w = create();
    WITHOUT_FOCUS.set(false);
    w
}

/// La fenêtre principale, la seule qui entre dans la barre des tâches ou en sort (0 : pas encore).
static MAIN: AtomicU32 = AtomicU32::new(0);
static OFF_TASKBAR: AtomicBool = AtomicBool::new(false);

/// Retire la fenêtre de la barre des tâches, ou l'y remet. À redire à chaque affichage : le
/// gestionnaire de fenêtres oublie ces états quand elle est cachée.
pub fn set_in_taskbar(w: &slint::Window, in_taskbar: bool) {
    let (Some(h), Some(x)) = (hwnd(w), x()) else { return };
    let h = h as u32;
    OFF_TASKBAR.store(!in_taskbar, Ordering::Relaxed);
    if MAIN.swap(h, Ordering::Relaxed) != h {
        // Ses changements d'état arrivent au fil de `watch`.
        let wanted = ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE);
        let _ = x.conn.change_window_attributes(h, &wanted);
    }
    x.set_state(h, [x.atoms._NET_WM_STATE_SKIP_TASKBAR, x.atoms._NET_WM_STATE_SKIP_PAGER], !in_taskbar);
}

static MINIMIZE_HANDLER: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();

/// Appelle `f` quand on réduit une fenêtre absente de la barre des tâches.
pub fn on_minimize_off_taskbar(f: impl Fn() + Send + Sync + 'static) {
    let _ = MINIMIZE_HANDLER.set(Box::new(f));
    watch();
}

static FOREGROUND_HANDLER: OnceLock<Box<dyn Fn(isize) + Send + Sync>> = OnceLock::new();

/// Appelle `f` (depuis un autre fil) à chaque changement de fenêtre au premier plan.
pub fn on_foreground_changed(f: impl Fn(isize) + Send + Sync + 'static) {
    let _ = FOREGROUND_HANDLER.set(Box::new(f));
    watch();
}

/// Attend les changements annoncés par le serveur X : le fil dort entre deux, il ne sonde rien.
fn watch() {
    static STARTED: AtomicBool = AtomicBool::new(false);
    if STARTED.swap(true, Ordering::Relaxed) {
        return;
    }
    std::thread::spawn(|| {
        let Some(x) = x() else { return };
        let wanted = ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE);
        let _ = x.conn.change_window_attributes(x.root, &wanted);
        let _ = x.conn.flush();
        let (mut active, mut minimized) = (0, false);
        while let Ok(event) = x.conn.wait_for_event() {
            let Event::PropertyNotify(e) = event else { continue };
            if e.window == x.root && e.atom == x.atoms._NET_ACTIVE_WINDOW {
                let now = x.active_window();
                if now != active
                    && let Some(f) = FOREGROUND_HANDLER.get()
                {
                    f(now as isize);
                }
                active = now;
            } else if e.atom == x.atoms._NET_WM_STATE && e.window == MAIN.load(Ordering::Relaxed) {
                let now = x.read(e.window, e.atom, AtomEnum::ATOM).contains(&x.atoms._NET_WM_STATE_HIDDEN);
                if now
                    && !minimized
                    && OFF_TASKBAR.load(Ordering::Relaxed)
                    && let Some(f) = MINIMIZE_HANDLER.get()
                {
                    f();
                }
                minimized = now;
            }
        }
    });
}

/// Sous Linux, le menu de la barre de titre appartient au gestionnaire de fenêtres, qui a déjà
/// son « Au premier plan » : RCSTalk n'y ajoute rien.
pub fn on_top_chosen(_f: impl Fn(isize) + Send + Sync + 'static) {}
pub fn set_on_top_menu(_w: &slint::Window, _checked: bool, _label: &str) {}

/// L'alerte (créée dans [`without_focus`], de type « utilitaire ») : ni barre des tâches, ni
/// Alt+Tab, et pas de focus la prochaine fois qu'elle s'affiche.
pub fn set_tool_window(w: &slint::Window) {
    let (Some(h), Some(x)) = (hwnd(w), x()) else { return };
    let h = h as u32;
    // EWMH : une fenêtre dont la dernière action date de l'instant 0 ne prend pas le focus.
    let _ = x.conn.change_property32(PropMode::REPLACE, h, x.atoms._NET_WM_USER_TIME, AtomEnum::CARDINAL, &[0]);
    x.set_state(h, [x.atoms._NET_WM_STATE_SKIP_TASKBAR, x.atoms._NET_WM_STATE_SKIP_PAGER], true);
    // Reçu par le serveur X avant que Slint, par sa propre connexion, n'affiche la fenêtre.
    let _ = x.conn.sync();
}

/// Attire l'attention sur la fenêtre dans la barre des tâches, jusqu'à ce qu'on y revienne.
pub fn flash(w: &slint::Window) {
    if let (Some(h), Some(x)) = (hwnd(w).filter(|_| !is_foreground(w)), x()) {
        x.set_state(h as u32, [x.atoms._NET_WM_STATE_DEMANDS_ATTENTION, 0], true);
    }
}

type Area = (i32, i32, i32, i32);

/// Écrans allumés, le principal en tête.
fn monitors() -> Vec<Area> {
    let Some(x) = x() else { return Vec::new() };
    let reply = x.conn.randr_get_monitors(x.root, true).ok().and_then(|c| c.reply().ok());
    let mut all = reply.map(|r| r.monitors).unwrap_or_default();
    all.sort_by_key(|m| !m.primary);
    all.iter()
        .map(|m| (m.x.into(), m.y.into(), i32::from(m.x) + i32::from(m.width), i32::from(m.y) + i32::from(m.height)))
        .collect()
}

/// Partie commune d'un écran et de la zone de travail, qui couvre tous les écrans à la fois.
fn common(screen: Area, work: Area) -> Area {
    let both = (screen.0.max(work.0), screen.1.max(work.1), screen.2.min(work.2), screen.3.min(work.3));
    if both.0 < both.2 && both.1 < both.3 { both } else { screen }
}

/// Zone de travail de l'écran principal (sans les barres du bureau), en pixels physiques.
pub fn work_area() -> Area {
    let screen = monitors().first().copied().unwrap_or((0, 0, 1280, 720));
    let Some(x) = x() else { return screen };
    match x.read(x.root, x.atoms._NET_WORKAREA, AtomEnum::CARDINAL)[..] {
        [l, t, w, h, ..] => common(screen, (l as i32, t as i32, (l + w) as i32, (t + h) as i32)),
        _ => screen,
    }
}

/// Rectangle de l'ensemble des écrans (gauche, haut, droite, bas).
pub fn virtual_screen() -> Area {
    monitors()
        .into_iter()
        .reduce(|a, b| (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3)))
        .unwrap_or((0, 0, 1280, 720))
}

/// Un programme occupe tout l'écran (film, jeu, présentation).
pub fn full_screen() -> bool {
    let Some(x) = x() else { return false };
    let active = x.active_window();
    active != 0 && x.read(active, x.atoms._NET_WM_STATE, AtomEnum::ATOM).contains(&x.atoms._NET_WM_STATE_FULLSCREEN)
}

// ------------------------------------------------------------------ bureau

/// Appelle `f` (depuis un autre fil) quand le PC sort de veille.
pub fn on_resume(f: impl Fn() + Send + Sync + 'static) {
    std::thread::spawn(move || {
        let watched = || -> zbus::Result<()> {
            let bus = zbus::blocking::Connection::system()?;
            let logind = zbus::blocking::Proxy::new(
                &bus,
                "org.freedesktop.login1",
                "/org/freedesktop/login1",
                "org.freedesktop.login1.Manager",
            )?;
            // Vrai : mise en veille ; faux : réveil.
            for signal in logind.receive_signal("PrepareForSleep")? {
                if signal.body().deserialize::<bool>().is_ok_and(|asleep| !asleep) {
                    f();
                }
            }
            Ok(())
        };
        if let Err(e) = watched() {
            tracing::warn!(%e, "sortie de veille non suivie");
        }
    });
}

/// Son « nouveau message » du bureau (thème sonore freedesktop). Sans lecteur ni thème : rien.
pub fn play_message_sound() {
    const SOUND: &str = "/usr/share/sounds/freedesktop/stereo/message-new-instant.oga";
    std::thread::spawn(|| {
        for player in ["pw-play", "paplay"] {
            // `status` attend la fin : aucun processus terminé ne reste derrière.
            if outside(player).arg(SOUND).status().is_ok_and(|s| s.success()) {
                return;
            }
        }
    });
}

/// Un programme du système, muet, sans les variables de notre AppImage : un navigateur ouvert
/// d'ici, s'il est lui-même une AppImage ou en lance une, se prendrait sinon pour RCSTalk.
fn outside(program: &str) -> Command {
    let mut c = Command::new(program);
    c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    for var in ["APPIMAGE", "APPDIR", "ARGV0", "OWD"] {
        c.env_remove(var);
    }
    c
}

/// Le fichier AppImage d'où tourne RCSTalk. `APPIMAGE` seule ne le prouve pas : un terminal ou un
/// éditeur en AppImage la transmet à ce qu'il lance, et une mise à jour écraserait ce programme-là.
pub fn appimage() -> Option<PathBuf> {
    let mounted = std::fs::canonicalize(std::env::var_os("APPDIR")?).ok()?;
    let ours = std::env::current_exe().ok()?.starts_with(mounted);
    std::env::var_os("APPIMAGE").map(PathBuf::from).filter(|p| ours && p.is_absolute())
}

/// Argument ajouté au lancement par le système (lancement au démarrage).
pub const STARTUP_ARG: &str = "--demarrage";

/// Lancement à l'ouverture de la session (dossier `autostart` de XDG).
fn autostart_file() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("autostart").join("rcstalk.desktop"))
}

/// Chemin écrit dans une ligne `Exec` : guillemets, puis les échappements des fichiers .desktop
/// (la barre oblique inverse compte double, « % » annonce un paramètre).
fn exec_quoted(path: &str) -> String {
    let mut out = String::from("\"");
    for c in path.chars() {
        match c {
            '"' | '`' | '$' => out.extend(["\\\\", c.encode_utf8(&mut [0; 4])]),
            '\\' => out.push_str("\\\\\\\\"),
            '%' => out.push_str("%%"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Lance RCSTalk à l'ouverture de la session (ou plus).
pub fn set_start_with_windows(on: bool) {
    let Some(file) = autostart_file() else { return };
    if !on {
        let _ = std::fs::remove_file(&file);
        return;
    }
    let Some(exe) = appimage().or_else(|| std::env::current_exe().ok()) else { return };
    let Some(exe) = exe.to_str().filter(|p| !p.contains(char::is_control)) else { return };
    let exec = exec_quoted(exe);
    let entry = format!("[Desktop Entry]\nType=Application\nName=RCSTalk\nIcon=rcstalk\nExec={exec} {STARTUP_ARG}\n");
    let written = file.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::write(&file, entry));
    if let Err(e) = written {
        tracing::warn!(%e, "lancement au démarrage impossible");
    }
}

pub fn starts_with_windows() -> bool {
    autostart_file().is_some_and(|f| f.exists())
}

/// Thème sombre du bureau : le portail (KDE, GNOME…), sinon le fichier de réglages de KDE.
pub fn system_dark() -> bool {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(portal_dark());
    });
    // Un portail bloqué ne doit pas figer l'interface.
    rx.recv_timeout(Duration::from_millis(500)).ok().flatten().unwrap_or_else(kde_dark)
}

/// `None` : pas de portail, ou aucune préférence.
fn portal_dark() -> Option<bool> {
    use zbus::zvariant::{OwnedValue, Value};
    let bus = zbus::blocking::Connection::session().ok()?;
    let reply = bus
        .call_method(
            Some("org.freedesktop.portal.Desktop"),
            "/org/freedesktop/portal/desktop",
            Some("org.freedesktop.portal.Settings"),
            "Read",
            &("org.freedesktop.appearance", "color-scheme"),
        )
        .ok()?;
    let value: OwnedValue = reply.body().deserialize().ok()?;
    // `Read` rend la valeur dans une seconde enveloppe.
    let mut value: &Value = &value;
    while let Value::Value(inner) = value {
        value = inner;
    }
    match value {
        Value::U32(1) => Some(true),
        Value::U32(2) => Some(false),
        _ => None,
    }
}

/// Couleur de fond des listes de KDE, dans `~/.config/kdeglobals`. Fichier absent : clair.
fn kde_dark() -> bool {
    let file = dirs::config_dir().map(|d| d.join("kdeglobals"));
    file.and_then(|f| std::fs::read_to_string(f).ok()).is_some_and(|ini| kde_background_dark(&ini))
}

fn kde_background_dark(ini: &str) -> bool {
    let mut lines = ini.lines().map(str::trim).skip_while(|l| *l != "[Colors:View]").skip(1);
    lines
        .by_ref()
        .take_while(|l| !l.starts_with('['))
        .find_map(|l| l.strip_prefix("BackgroundNormal="))
        .and_then(|rgb| rgb.split(',').map(|c| c.trim().parse::<u32>().ok()).collect::<Option<Vec<_>>>())
        .is_some_and(|rgb| rgb.len() >= 3 && rgb[..3].iter().sum::<u32>() < 3 * 128)
}

/// Menus : Slint les dessine lui-même, à son thème.
pub fn set_menu_theme(_theme: i32) {}

/// La barre qui porte l'icône est claire (icône monochrome foncée). Celle de GNOME est toujours
/// sombre. Appelée à chaque changement de fenêtre : on ne lit que le fichier de KDE.
pub fn taskbar_light() -> bool {
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    desktop.split(':').any(|d| d.eq_ignore_ascii_case("KDE")) && !kde_dark()
}

/// Ouvre une adresse web ou un fichier avec l'application choisie dans le système. L'appelant
/// vérifie avant ce qu'il ouvre. Faux : rien n'a pu s'ouvrir.
pub fn open(target: &str) -> bool {
    match outside("xdg-open").arg(target).spawn() {
        Ok(mut child) => {
            std::thread::spawn(move || child.wait());
            true
        }
        Err(e) => {
            tracing::warn!(%e, "ouverture impossible");
            false
        }
    }
}

// ------------------------------------------------------------------ processus et dossiers

/// Dossier des fichiers ouverts depuis RCSTalk. Pas `/tmp`, que tous les comptes du PC lisent.
pub fn temp_dir() -> PathBuf {
    dirs::cache_dir().unwrap_or_else(std::env::temp_dir).join("RCSTalk").join("open")
}

/// Dossiers de RCSTalk fermés aux autres comptes du PC : session, journal, compte Google, fichiers
/// ouverts. (Sous Windows, le profil de la personne l'est déjà.)
fn private_dirs() {
    for base in [dirs::config_dir(), dirs::data_local_dir(), dirs::cache_dir()].into_iter().flatten() {
        if let Err(e) = private_dir(&base.join("RCSTalk")) {
            tracing::warn!(%e, "dossier de RCSTalk non protégé");
        }
    }
}

pub fn private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
}

/// Attend la fin d'un autre processus, `ms` millisecondes au plus.
pub fn wait_for_exit(pid: u32, ms: u32) {
    let end = Instant::now() + Duration::from_millis(ms.into());
    while Instant::now() < end {
        // Fini, ou terminé sans que son parent l'ait encore relevé (état Z, après le nom du
        // programme, qui peut contenir des espaces et des parenthèses).
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
        if stat.rsplit_once(") ").is_none_or(|(_, state)| state.starts_with('Z')) {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

static SHOW_HANDLER: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();

/// Vrai pour la première instance. Une autre lui demande de se montrer, et rend faux.
///
/// Le verrou, rendu par le système à la fin du processus même après un arrêt brutal, dit qui est la
/// première ; la prise (socket) ne sert qu'à lui parler. Les deux sont dans un dossier que seul ce
/// compte peut lire.
pub fn claim_single_instance() -> bool {
    static LOCK: OnceLock<std::fs::File> = OnceLock::new();
    let Some(dir) = dirs::config_dir().map(|d| d.join("RCSTalk")).filter(|d| private_dir(d).is_ok()) else {
        return true;
    };
    let path = dir.join("instance.sock");
    let Ok(lock) = std::fs::File::create(dir.join("instance.lock")) else { return true };
    if let Err(std::fs::TryLockError::WouldBlock) = lock.try_lock() {
        // Lancée au même instant, la première n'écoute peut-être pas encore.
        for _ in 0..20 {
            if let Ok(mut first) = UnixStream::connect(&path) {
                let _ = first.write_all(b"montrer");
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        return false;
    }
    let _ = LOCK.set(lock);
    // Reste d'une instance arrêtée brutalement.
    let _ = std::fs::remove_file(&path);
    let listener = match UnixListener::bind(&path) {
        Ok(l) => l,
        Err(e) => {
            tracing::warn!(%e, "instance unique impossible");
            return true;
        }
    };
    std::thread::spawn(move || {
        for client in listener.incoming().flatten() {
            let _ = client.set_read_timeout(Some(Duration::from_secs(1)));
            let mut asked = Vec::new();
            let _ = client.take(16).read_to_end(&mut asked);
            // Demande reçue pendant le démarrage : l'interface s'inscrit un peu plus tard.
            let end = Instant::now() + Duration::from_secs(10);
            while SHOW_HANDLER.get().is_none() && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(50));
            }
            if let Some(f) = SHOW_HANDLER.get().filter(|_| asked == b"montrer") {
                f();
            }
        }
    });
    true
}

/// Appelle `f` (depuis un autre fil) quand un second lancement demande d'afficher la fenêtre.
pub fn on_show_requested(f: impl Fn() + Send + Sync + 'static) {
    let _ = SHOW_HANDLER.set(Box::new(f));
}

/// Fenêtre parente d'une boîte de dialogue, passée d'un fil à l'autre par son identifiant X11.
pub struct Parent(pub isize);

impl HasWindowHandle for Parent {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        if self.0 == 0 {
            return Err(HandleError::Unavailable);
        }
        // SAFETY : simple numéro, transmis au portail ; une fenêtre fermée entre-temps est ignorée.
        Ok(unsafe { WindowHandle::borrow_raw(RawWindowHandle::Xlib(XlibWindowHandle::new(self.0 as _))) })
    }
}

impl HasDisplayHandle for Parent {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        // SAFETY : aucun pointeur.
        Ok(unsafe { DisplayHandle::borrow_raw(RawDisplayHandle::Xlib(XlibDisplayHandle::new(None, 0))) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ligne_exec() {
        assert_eq!(exec_quoted("/home/a b/RCS.AppImage"), "\"/home/a b/RCS.AppImage\"");
        assert_eq!(exec_quoted("/x/100%$\"`"), "\"/x/100%%\\\\$\\\\\"\\\\`\"");
        assert_eq!(exec_quoted("/x\\y"), "\"/x\\\\\\\\y\"");
    }

    #[test]
    fn zone_de_l_ecran_principal() {
        // Deux écrans côte à côte, barre de 40 px en bas : l'alerte reste sur le premier.
        assert_eq!(common((0, 0, 1920, 1080), (0, 0, 3840, 1040)), (0, 0, 1920, 1040));
        assert_eq!(common((1920, 0, 3840, 1080), (0, 0, 1920, 1080)), (1920, 0, 3840, 1080));
    }

    #[test]
    fn theme_de_kde() {
        let ini = |rgb: &str| format!("[Colors:Window]\nBackgroundNormal=1,1,1\n\n[Colors:View]\nBackgroundNormal={rgb}\n[X]\n");
        assert!(kde_background_dark(&ini("20,22,24")));
        assert!(!kde_background_dark(&ini("255,255,255")));
        assert!(!kde_background_dark("[Colors:View]\n[Autre]\nBackgroundNormal=1,1,1\n"));
    }

    #[test]
    fn appimage_d_un_autre_programme() {
        // Les tests ne tournent pas dans une AppImage, même lancés d'un terminal qui en est une.
        assert_eq!(appimage(), None);
    }
}
