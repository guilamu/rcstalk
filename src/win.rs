//! Appels directs à Windows que Slint ne propose pas : barre des tâches, clignotement,
//! premier plan, zone de travail, son, lancement au démarrage.

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::Media::Audio::{PlaySoundW, SND_ALIAS, SND_ASYNC, SND_NODEFAULT};
use windows_sys::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    FLASHW_TIMERNOFG, FLASHW_TRAY, FLASHWINFO, FlashWindowEx, GWL_EXSTYLE, GetForegroundWindow,
    GetWindowLongPtrW, SPI_GETWORKAREA, SW_HIDE, SW_SHOWNOACTIVATE, SetForegroundWindow,
    SetWindowLongPtrW, ShowWindow, SystemParametersInfoW, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW,
};

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Poignée Windows d'une fenêtre Slint (une fois affichée).
pub fn hwnd(w: &slint::Window) -> Option<HWND> {
    let h = w.window_handle();
    match h.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get() as HWND),
        _ => None,
    }
}

/// La fenêtre a le focus clavier (elle est au premier plan).
pub fn is_foreground(w: &slint::Window) -> bool {
    w.is_visible() && hwnd(w).is_some_and(|h| unsafe { GetForegroundWindow() } == h)
}

pub fn bring_to_front(w: &slint::Window) {
    if let Some(h) = hwnd(w) {
        unsafe { SetForegroundWindow(h) };
    }
}

thread_local! {
    static WITHOUT_FOCUS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Prépare Slint, avant la première fenêtre : celles créées dans [`without_focus`] s'affichent
/// toujours sans prendre le focus (winit les montre par `SW_SHOWNOACTIVATE`). Un clic le leur
/// donne, comme à une autre.
pub fn init_windows() -> Result<(), slint::PlatformError> {
    slint::BackendSelector::new()
        .with_winit_window_attributes_hook(|a| if WITHOUT_FOCUS.get() { a.with_active(false) } else { a })
        .select()
}

/// Crée une fenêtre qui ne prendra pas le focus en s'affichant.
pub fn without_focus<T>(create: impl FnOnce() -> T) -> T {
    WITHOUT_FOCUS.set(true);
    let w = create();
    WITHOUT_FOCUS.set(false);
    w
}

/// Retire la fenêtre de la barre des tâches (ou l'y remet), en gardant une barre de titre
/// normale : elle est rattachée à une fenêtre propriétaire invisible. (Le style « fenêtre
/// d'outils » la retire aussi, mais avec une petite croix rouge, sans icône ni boutons.)
/// La fenêtre est cachée puis réaffichée sans prendre le focus : la barre des tâches ne
/// relit cela qu'à l'affichage.
pub fn set_in_taskbar(w: &slint::Window, in_taskbar: bool) {
    use windows_sys::Win32::UI::Shell::{RemoveWindowSubclass, SetWindowSubclass};
    use windows_sys::Win32::UI::WindowsAndMessaging::{GW_OWNER, GWLP_HWNDPARENT, GetWindow};
    let Some(h) = hwnd(w) else { return };
    unsafe {
        if GetWindow(h, GW_OWNER).is_null() == in_taskbar {
            return;
        }
        let owner = if in_taskbar { std::ptr::null_mut() } else { hidden_owner() };
        if !in_taskbar && owner.is_null() {
            return;
        }
        let visible = w.is_visible();
        if visible {
            ShowWindow(h, SW_HIDE);
        }
        let ex = GetWindowLongPtrW(h, GWL_EXSTYLE);
        SetWindowLongPtrW(h, GWLP_HWNDPARENT, owner as isize);
        if in_taskbar {
            RemoveWindowSubclass(h, Some(off_taskbar_proc), 1);
            SetWindowLongPtrW(h, GWL_EXSTYLE, ex | WS_EX_APPWINDOW as isize);
        } else {
            SetWindowSubclass(h, Some(off_taskbar_proc), 1, 0);
            SetWindowLongPtrW(h, GWL_EXSTYLE, ex & !(WS_EX_APPWINDOW as isize));
        }
        if visible {
            ShowWindow(h, SW_SHOWNOACTIVATE);
        }
    }
}

/// Fenêtre propriétaire, jamais affichée, des fenêtres absentes de la barre des tâches.
fn hidden_owner() -> HWND {
    use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, WS_POPUP};
    static OWNER: std::sync::OnceLock<isize> = std::sync::OnceLock::new();
    *OWNER.get_or_init(|| {
        let class = wide("STATIC");
        let h = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                class.as_ptr(),
                std::ptr::null(),
                WS_POPUP,
                0,
                0,
                0,
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            )
        };
        h as isize
    }) as HWND
}

static MINIMIZE_HANDLER: std::sync::OnceLock<Box<dyn Fn() + Send + Sync>> = std::sync::OnceLock::new();

/// Appelle `f` quand on réduit une fenêtre absente de la barre des tâches.
pub fn on_minimize_off_taskbar(f: impl Fn() + Send + Sync + 'static) {
    let _ = MINIMIZE_HANDLER.set(Box::new(f));
}

/// Messages d'une fenêtre absente de la barre des tâches.
unsafe extern "system" fn off_taskbar_proc(h: HWND, msg: u32, wp: usize, lp: isize, _: usize, _: usize) -> isize {
    use windows_sys::Win32::UI::Shell::DefSubclassProc;
    use windows_sys::Win32::UI::WindowsAndMessaging::{SC_MINIMIZE, STYLESTRUCT, WM_STYLECHANGING, WM_SYSCOMMAND};
    // Réduite, elle resterait en petit bandeau au bas de l'écran : on la cache.
    if msg == WM_SYSCOMMAND && (wp & 0xFFF0) as u32 == SC_MINIMIZE {
        if let Some(f) = MINIMIZE_HANDLER.get() {
            f();
            return 0;
        }
    }
    // winit réécrit ses styles de temps en temps et remettrait le bouton.
    if msg == WM_STYLECHANGING && wp as i32 == GWL_EXSTYLE {
        unsafe { (*(lp as *mut STYLESTRUCT)).styleNew &= !WS_EX_APPWINDOW };
    }
    unsafe { DefSubclassProc(h, msg, wp, lp) }
}

/// Commande « Toujours au premier plan » ajoutée au menu de la barre de titre (clic droit
/// sur le titre, ou Alt+Espace). Windows ne permet pas d'ajouter un bouton à côté de
/// réduire / agrandir / fermer sans redessiner toute la barre.
const SC_ON_TOP: usize = 0xA110;

static ON_TOP_HANDLER: std::sync::OnceLock<Box<dyn Fn(isize) + Send + Sync>> = std::sync::OnceLock::new();

/// Appelle `f` (avec la poignée de la fenêtre) quand on choisit « Toujours au premier plan »
/// dans le menu de sa barre de titre.
pub fn on_top_chosen(f: impl Fn(isize) + Send + Sync + 'static) {
    let _ = ON_TOP_HANDLER.set(Box::new(f));
}

/// Ajoute « Toujours au premier plan » au menu de la barre de titre (la première fois), et
/// le coche ou non. Le libellé est réécrit à chaque appel (changement de langue).
pub fn set_on_top_menu(w: &slint::Window, checked: bool, label: &str) {
    use windows_sys::Win32::UI::Shell::SetWindowSubclass;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, GetMenuState, GetSystemMenu, MF_BYCOMMAND, MF_CHECKED, MF_SEPARATOR, MF_STRING,
        MF_UNCHECKED, ModifyMenuW,
    };
    let Some(h) = hwnd(w) else { return };
    let text = wide(label);
    let check = if checked { MF_CHECKED } else { MF_UNCHECKED };
    unsafe {
        let menu = GetSystemMenu(h, 0);
        if menu.is_null() {
            return;
        }
        if GetMenuState(menu, SC_ON_TOP as u32, MF_BYCOMMAND) == u32::MAX {
            AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
            AppendMenuW(menu, MF_STRING | check, SC_ON_TOP, text.as_ptr());
            SetWindowSubclass(h, Some(on_top_proc), 2, 0);
        } else {
            ModifyMenuW(menu, SC_ON_TOP as u32, MF_BYCOMMAND | MF_STRING | check, SC_ON_TOP, text.as_ptr());
        }
    }
}

unsafe extern "system" fn on_top_proc(h: HWND, msg: u32, wp: usize, lp: isize, _: usize, _: usize) -> isize {
    use windows_sys::Win32::UI::Shell::DefSubclassProc;
    use windows_sys::Win32::UI::WindowsAndMessaging::WM_SYSCOMMAND;
    if msg == WM_SYSCOMMAND && (wp & 0xFFF0) == SC_ON_TOP {
        if let Some(f) = ON_TOP_HANDLER.get() {
            f(h as isize);
        }
        return 0;
    }
    unsafe { DefSubclassProc(h, msg, wp, lp) }
}

/// Fait d'une fenêtre sans cadre (l'alerte) une fenêtre d'outils : ni barre des tâches, ni
/// Alt+Tab. Rien si elle n'est pas affichée : elle est cachée puis remontrée, sans le focus.
pub fn set_tool_window(w: &slint::Window) {
    use windows_sys::Win32::UI::Shell::SetWindowSubclass;
    let Some(h) = hwnd(w).filter(|_| w.is_visible()) else { return };
    unsafe {
        let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
        if tool_style(ex) == ex {
            return;
        }
        SetWindowSubclass(h, Some(tool_window_proc), 3, 0);
        ShowWindow(h, SW_HIDE);
        SetWindowLongPtrW(h, GWL_EXSTYLE, tool_style(ex) as isize);
        ShowWindow(h, SW_SHOWNOACTIVATE);
    }
}

fn tool_style(ex: u32) -> u32 {
    ex & !WS_EX_APPWINDOW | WS_EX_TOOLWINDOW
}

/// winit réécrit ses styles chaque fois que la fenêtre se montre ou se cache : ceux de la fenêtre
/// d'outils sont gardés.
unsafe extern "system" fn tool_window_proc(h: HWND, msg: u32, wp: usize, lp: isize, _: usize, _: usize) -> isize {
    use windows_sys::Win32::UI::Shell::DefSubclassProc;
    use windows_sys::Win32::UI::WindowsAndMessaging::{STYLESTRUCT, WM_STYLECHANGING};
    if msg == WM_STYLECHANGING && wp as i32 == GWL_EXSTYLE {
        unsafe {
            let s = lp as *mut STYLESTRUCT;
            (*s).styleNew = tool_style((*s).styleNew);
        }
    }
    unsafe { DefSubclassProc(h, msg, wp, lp) }
}

/// Fait clignoter le bouton de la fenêtre dans la barre des tâches jusqu'à ce qu'on y revienne.
pub fn flash(w: &slint::Window) {
    let Some(h) = hwnd(w) else { return };
    let info = FLASHWINFO {
        cbSize: std::mem::size_of::<FLASHWINFO>() as u32,
        hwnd: h,
        dwFlags: FLASHW_TRAY | FLASHW_TIMERNOFG,
        uCount: 0,
        dwTimeout: 0,
    };
    unsafe { FlashWindowEx(&info) };
}

/// Zone de travail de l'écran principal (sans la barre des tâches), en pixels physiques.
pub fn work_area() -> (i32, i32, i32, i32) {
    let mut r = RECT { left: 0, top: 0, right: 1280, bottom: 720 };
    unsafe { SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut r as *mut RECT).cast(), 0) };
    (r.left, r.top, r.right, r.bottom)
}

/// Rectangle de l'ensemble des écrans (gauche, haut, droite, bas).
pub fn virtual_screen() -> (i32, i32, i32, i32) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
    };
    unsafe {
        let l = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let t = GetSystemMetrics(SM_YVIRTUALSCREEN);
        (l, t, l + GetSystemMetrics(SM_CXVIRTUALSCREEN), t + GetSystemMetrics(SM_CYVIRTUALSCREEN))
    }
}

/// Un programme occupe tout l'écran (film, jeu, présentation) : Windows retient alors aussi
/// ses propres notifications.
pub fn full_screen() -> bool {
    use windows_sys::Win32::UI::Shell::{
        QUNS_BUSY, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN, SHQueryUserNotificationState,
    };
    let mut state = 0;
    let ok = unsafe { SHQueryUserNotificationState(&mut state) } >= 0;
    ok && matches!(state, QUNS_BUSY | QUNS_RUNNING_D3D_FULL_SCREEN | QUNS_PRESENTATION_MODE)
}

static RESUME_HANDLER: std::sync::OnceLock<Box<dyn Fn() + Send + Sync>> = std::sync::OnceLock::new();

/// Appelle `f` (depuis un fil du système) quand le PC sort de veille.
pub fn on_resume(f: impl Fn() + Send + Sync + 'static) {
    use std::ffi::c_void;
    use windows_sys::Win32::System::Power::{DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS, PowerRegisterSuspendResumeNotification};
    use windows_sys::Win32::UI::WindowsAndMessaging::{DEVICE_NOTIFY_CALLBACK, PBT_APMRESUMEAUTOMATIC};
    unsafe extern "system" fn changed(_: *const c_void, what: u32, _: *const c_void) -> u32 {
        if what == PBT_APMRESUMEAUTOMATIC
            && let Some(f) = RESUME_HANDLER.get()
        {
            f();
        }
        0
    }
    if RESUME_HANDLER.set(Box::new(f)).is_err() {
        return;
    }
    let mut params = DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS { Callback: Some(changed), Context: std::ptr::null_mut() };
    let mut handle: *mut c_void = std::ptr::null_mut();
    // Inscription gardée jusqu'à la fin du processus.
    unsafe {
        PowerRegisterSuspendResumeNotification(DEVICE_NOTIFY_CALLBACK, (&raw mut params).cast(), &mut handle);
    }
}

/// Son de Windows « Nouveau message instantané ».
pub fn play_message_sound() {
    let alias = wide("Notification.IM");
    unsafe { PlaySoundW(alias.as_ptr(), std::ptr::null_mut(), SND_ALIAS | SND_ASYNC | SND_NODEFAULT) };
}

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "RCSTalk";
/// Argument ajouté au lancement par Windows.
pub const STARTUP_ARG: &str = "--demarrage";

/// Lance RCSTalk à l'ouverture de la session Windows (ou plus).
pub fn set_start_with_windows(on: bool) {
    let key = wide(RUN_KEY);
    let name = wide(RUN_VALUE);
    unsafe {
        if on {
            let Ok(exe) = std::env::current_exe() else { return };
            let cmd = wide(&format!("\"{}\" {STARTUP_ARG}", exe.display()));
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                name.as_ptr(),
                REG_SZ,
                cmd.as_ptr().cast(),
                (cmd.len() * 2) as u32,
            );
        } else {
            RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr());
        }
    }
}

/// Windows est réglé en mode sombre pour les applications.
pub fn system_dark() -> bool {
    personalize_dword("AppsUseLightTheme") == Some(0)
}

/// Menus dessinés par Windows (clic droit, icône près de l'horloge, barre de titre), clairs ou
/// sombres : réglage du thème de RCSTalk (0 celui de Windows, 1 clair, 2 sombre). Windows les
/// laisse clairs sans cela, et n'a pas de fonction documentée : `SetPreferredAppMode` et
/// `FlushMenuThemes` de uxtheme n'ont qu'un numéro (135 et 136). Avant Windows 10 1903, le 135
/// est une autre fonction : les menus y restent clairs.
pub fn set_menu_theme(theme: i32) {
    use windows_sys::Wdk::System::SystemServices::RtlGetVersion;
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
    use windows_sys::Win32::System::SystemInformation::OSVERSIONINFOW;
    const FOLLOW_WINDOWS: i32 = 1;
    const FORCE_DARK: i32 = 2;
    const FORCE_LIGHT: i32 = 3;
    let mode = match theme {
        1 => FORCE_LIGHT,
        2 => FORCE_DARK,
        _ => FOLLOW_WINDOWS,
    };
    unsafe {
        let mut v = OSVERSIONINFOW { dwOSVersionInfoSize: size_of::<OSVERSIONINFOW>() as u32, ..Default::default() };
        if RtlGetVersion(&mut v) != 0 || v.dwBuildNumber < 18362 {
            return;
        }
        let dll = LoadLibraryExW(wide("uxtheme.dll").as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
        if dll.is_null() {
            return;
        }
        // Un numéro au lieu d'un nom : la « chaîne » est le numéro lui-même.
        let set_mode = GetProcAddress(dll, std::ptr::without_provenance(135));
        let flush = GetProcAddress(dll, std::ptr::without_provenance(136));
        if let (Some(set_mode), Some(flush)) = (set_mode, flush) {
            let set_mode: unsafe extern "system" fn(i32) -> i32 = std::mem::transmute(set_mode);
            let flush: unsafe extern "system" fn() = std::mem::transmute(flush);
            set_mode(mode);
            flush();
        }
    }
}

/// La barre des tâches est claire (l'icône monochrome doit alors être foncée).
pub fn taskbar_light() -> bool {
    personalize_dword("SystemUsesLightTheme") == Some(1)
}

fn personalize_dword(value_name: &str) -> Option<u32> {
    let key = wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
    let name = wide(value_name);
    let mut value = 1u32;
    let mut size = 4u32;
    let ok = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&mut value as *mut u32).cast(),
            &mut size,
        ) == 0
    };
    ok.then_some(value)
}

/// Attend la fin d'un autre processus, `ms` millisecondes au plus.
pub fn wait_for_exit(pid: u32, ms: u32) {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};
    unsafe {
        let p = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        // Nulle : il est déjà fini.
        if !p.is_null() {
            WaitForSingleObject(p, ms);
            CloseHandle(p);
        }
    }
}

static SHOW_EVENT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Vrai pour la première instance. Une seconde demande à la première de se montrer
/// (événement nommé) et rend faux.
pub fn claim_single_instance() -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError};
    use windows_sys::Win32::System::Threading::{
        CreateEventW, CreateMutexW, EVENT_MODIFY_STATE, OpenEventW, SetEvent,
    };
    let mutex = wide("Local\\RCSTalk-instance");
    let event = wide("Local\\RCSTalk-montrer");
    unsafe {
        // Le mutex reste ouvert jusqu'à la fin du processus.
        let _m = CreateMutexW(std::ptr::null(), 0, mutex.as_ptr());
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let e = OpenEventW(EVENT_MODIFY_STATE, 0, event.as_ptr());
            if !e.is_null() {
                SetEvent(e);
                CloseHandle(e);
            }
            return false;
        }
        let e = CreateEventW(std::ptr::null(), 0, 0, event.as_ptr());
        SHOW_EVENT.store(e as usize, std::sync::atomic::Ordering::Relaxed);
    }
    true
}

static SHOW_HANDLER: std::sync::OnceLock<Box<dyn Fn() + Send + Sync>> = std::sync::OnceLock::new();

/// Appelle `f` (depuis un fil du système) chaque fois qu'un second lancement demande
/// d'afficher la fenêtre. Attente gérée par Windows : aucun relevé périodique.
pub fn on_show_requested(f: impl Fn() + Send + Sync + 'static) {
    use windows_sys::Win32::System::Threading::{INFINITE, RegisterWaitForSingleObject, WT_EXECUTEDEFAULT};
    unsafe extern "system" fn fired(_: *mut std::ffi::c_void, _: u8) {
        if let Some(f) = SHOW_HANDLER.get() {
            f();
        }
    }
    let e = SHOW_EVENT.load(std::sync::atomic::Ordering::Relaxed);
    if e == 0 || SHOW_HANDLER.set(Box::new(f)).is_err() {
        return;
    }
    let mut wait = std::ptr::null_mut();
    // L'événement se réarme tout seul (auto-reset) : l'attente reprend après chaque appel.
    unsafe {
        RegisterWaitForSingleObject(&mut wait, e as _, Some(fired), std::ptr::null(), INFINITE, WT_EXECUTEDEFAULT);
    }
}

static FOREGROUND_HANDLER: std::sync::OnceLock<Box<dyn Fn(isize) + Send + Sync>> = std::sync::OnceLock::new();

/// Appelle `f` (dans le fil de l'interface, par sa boucle de messages) à chaque changement
/// de fenêtre au premier plan, avec la poignée de la nouvelle. À appeler depuis ce fil.
pub fn on_foreground_changed(f: impl Fn(isize) + Send + Sync + 'static) {
    use windows_sys::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook};
    use windows_sys::Win32::UI::WindowsAndMessaging::{EVENT_SYSTEM_FOREGROUND, WINEVENT_OUTOFCONTEXT};
    unsafe extern "system" fn changed(_: HWINEVENTHOOK, _: u32, hwnd: HWND, _: i32, _: i32, _: u32, _: u32) {
        if let Some(f) = FOREGROUND_HANDLER.get() {
            f(hwnd as isize);
        }
    }
    if FOREGROUND_HANDLER.set(Box::new(f)).is_err() {
        return;
    }
    unsafe {
        SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            std::ptr::null_mut(),
            Some(changed),
            0,
            0,
            WINEVENT_OUTOFCONTEXT,
        );
    }
}

/// Le lancement au démarrage est inscrit dans le registre.
pub fn starts_with_windows() -> bool {
    let key = wide(RUN_KEY);
    let name = wide(RUN_VALUE);
    let mut size = 0u32;
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut size,
        ) == 0
    }
}

/// Ouvre une adresse web ou un fichier avec l'application choisie dans Windows.
/// L'appelant vérifie avant ce qu'il ouvre (adresses http(s), types de fichiers sans danger).
/// Faux : rien ne s'est ouvert (aucune application pour ce type de fichier, par exemple).
pub fn open(target: &str) -> bool {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let verb = wide("open");
    let t = wide(target);
    let r = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            t.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    // Valeur ≤ 32 : échec (pas d'application associée, par exemple).
    if (r as isize) <= 32 {
        tracing::warn!(code = r as isize, "ouverture impossible");
        return false;
    }
    true
}

/// Fenêtre parente d'une boîte de dialogue, passée d'un fil à l'autre par sa poignée.
pub struct Parent(pub isize);

impl raw_window_handle::HasWindowHandle for Parent {
    fn window_handle(&self) -> Result<raw_window_handle::WindowHandle<'_>, raw_window_handle::HandleError> {
        let h = std::num::NonZeroIsize::new(self.0).ok_or(raw_window_handle::HandleError::Unavailable)?;
        let raw = RawWindowHandle::Win32(raw_window_handle::Win32WindowHandle::new(h));
        // La fenêtre reste ouverte pendant la boîte (sinon Windows ignore la poignée).
        Ok(unsafe { raw_window_handle::WindowHandle::borrow_raw(raw) })
    }
}

impl raw_window_handle::HasDisplayHandle for Parent {
    fn display_handle(&self) -> Result<raw_window_handle::DisplayHandle<'_>, raw_window_handle::HandleError> {
        Ok(raw_window_handle::DisplayHandle::windows())
    }
}
