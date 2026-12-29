//! Windows tray: one notification-area icon per signed-in user, its menu, the
//! single-instance hand-over, and process control for the supervised roles.
//!
//! The roles run as normal console programs started without a console window.
//! Their output goes to log files, which keeps their (hidden) console, so the
//! tray can stop them through the same Ctrl+C shutdown a console user gets.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::json;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::System::Console::{
    AttachConsole, CTRL_C_EVENT, FreeConsole, GenerateConsoleCtrlEvent, SetConsoleCtrlHandler,
};
use windows_sys::Win32::System::DataExchange::COPYDATASTRUCT;
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, CreateMutexW, GetExitCodeProcess, OpenProcess, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
    QueryFullProcessImageNameW, TerminateProcess, WaitForSingleObject,
};
use windows_sys::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_WARNING, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;
use windows_sys::core::BOOL;

use crate::args::{self, Launch, RoleSpec};
use crate::icon;
use crate::local_api;
use crate::logo;
use crate::logs::{self, EventLog};
use crate::startup_link::TrayRole;
use crate::supervise::{Host, Supervisor};
use crate::view::{self, Health, Line, Probe};

const CLASS: &str = "eef-tray-window";
const INSTANCE: &str = "Local\\eef-tray";
const WM_TRAY: u32 = WM_APP + 1;
const WM_REFRESH: u32 = WM_APP + 2;
const WM_FINISHED: u32 = WM_APP + 3;
/// Asks a tray how new it is ([`args::age`]); one from before 0.5.0-alpha.83
/// answers 0.
const WM_AGE: u32 = WM_APP + 20;
/// Asks a tray to end without stopping what it watches; 1 when it does.
const WM_MAKE_WAY: u32 = WM_APP + 21;
/// Set by eef and eefn when they start the tray that came with an update.
const TAKE_OVER: &str = "EEF_TRAY_TAKE_OVER";
const HAND_OVER: usize = 0x4545_4654;
const ICON_ID: u32 = 1;

const ID_OPEN_COORDINATOR: usize = 10;
const ID_OPEN_NODE: usize = 11;
const ID_PAUSE: usize = 12;
const ID_RESUME: usize = 13;
const ID_RESTART: usize = 14;
const ID_LOGS: usize = 15;
const ID_UPDATES: usize = 16;
const ID_QUIT: usize = 17;
const ID_CHAT: usize = 18;
const ID_REMOTE_PROMPT: usize = 19;
const ID_REMOTE_ALWAYS: usize = 20;
const ID_REMOTE_DISABLED: usize = 21;
/// The eef node's settings file, for the menu's remote settings mode.
static NODE_CONFIG: Mutex<Option<PathBuf>> = Mutex::new(None);

enum Request {
    Add(Launch),
    OpenDashboard(TrayRole),
    OpenChat,
    SetPaused(bool),
    SetRemoteMode(&'static str),
    Restart,
    OpenLogs,
    CheckUpdates,
    Quit,
}

#[derive(Clone, Default, PartialEq)]
struct Snapshot {
    lines: Vec<Line>,
    quitting: bool,
}

struct Shared {
    requests: Sender<Request>,
    snapshot: Mutex<Snapshot>,
    notices: Mutex<Vec<(String, String)>>,
    window: AtomicIsize,
}

static SHARED: OnceLock<Shared> = OnceLock::new();
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);
static ICON_SHOWN: AtomicBool = AtomicBool::new(false);

static SESSION_ENDING: AtomicBool = AtomicBool::new(false);

const TIMER_FRAME: usize = 1;
const TIMER_EXIT_LIMIT: usize = 2;
/// Quitting never waits longer than this for the exit animation.
const EXIT_LIMIT_MS: u32 = 1500;

/// The logo animation on the window's thread: the intro builds the mark up
/// when the tray starts, the outro plays it back to blank when it quits.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Animation {
    Idle,
    Intro(usize),
    Outro(usize),
}

thread_local! {
    static ICONS: RefCell<Vec<(Health, HICON)>> = const { RefCell::new(Vec::new()) };
    static FRAME_ICONS: RefCell<Vec<HICON>> = const { RefCell::new(Vec::new()) };
    static ANIMATION: Cell<Animation> = const { Cell::new(Animation::Idle) };
}

fn shared() -> &'static Shared {
    SHARED.get().expect("tray state is initialized before use")
}

fn send(request: Request) {
    let _ = shared().requests.send(request);
}

fn post(message: u32) {
    let window = shared().window.load(Ordering::Relaxed) as HWND;
    // SAFETY: posting to our own window; a stale handle only fails the call.
    unsafe {
        PostMessageW(window, message, 0, 0);
    }
}

fn notify(title: String, text: String) {
    shared().notices.lock().unwrap().push((title, text));
    post(WM_REFRESH);
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

fn copy_wide(target: &mut [u16], text: &str) {
    let mut length = 0;
    for (slot, unit) in target.iter_mut().zip(text.encode_utf16()) {
        *slot = unit;
        length += 1;
    }
    let end = length.min(target.len() - 1);
    target[end] = 0;
}

fn message_box(title: &str, text: &str, warning: bool) {
    let style = if warning {
        MB_ICONWARNING
    } else {
        MB_ICONINFORMATION
    };
    // SAFETY: valid NUL-terminated strings for the duration of the call.
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            wide(text).as_ptr(),
            wide(title).as_ptr(),
            MB_OK | MB_SETFOREGROUND | style,
        );
    }
}

/// Show a message without blocking the caller (for example the supervisor).
fn message_later(title: &'static str, text: String, warning: bool) {
    std::thread::spawn(move || message_box(title, &text, warning));
}

unsafe extern "system" fn keep_tray_running(_: u32) -> BOOL {
    // The tray receives the Ctrl+C it delivers to a role's console; ignore it.
    1
}

pub fn run() -> i32 {
    // SAFETY: process-wide setting made before any window exists, so the
    // icons are drawn at the display's real small-icon size.
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    // SAFETY: process-wide console control settings. A parent may have
    // disabled Ctrl+C for us, and children inherit that, so restore normal
    // processing; the handler keeps the tray alive while delivering a stop.
    unsafe {
        SetConsoleCtrlHandler(None, 0);
        SetConsoleCtrlHandler(Some(keep_tray_running), 1);
    }
    let mut launch = match args::parse(std::env::args_os().skip(1)) {
        Ok(launch) => launch,
        Err(message) => {
            message_box("eef tray", &message, false);
            return 2;
        }
    };
    if launch.roles.is_empty() {
        if let Ok(executable) = std::env::current_exe() {
            if let Some(directory) = executable.parent() {
                launch.roles = args::installed_beside(directory);
            }
        }
    }
    if launch.roles.is_empty() {
        let text = "No eef coordinator or eef node was found next to the tray. Open eef from the eef folder in your Start menu.";
        message_box("eef tray", text, true);
        return 2;
    }
    if std::env::var_os(TAKE_OVER).is_some() {
        if let Some(code) = take_over(&mut launch) {
            return code;
        }
    }
    let name = wide(INSTANCE);
    // SAFETY: valid name; the handle stays open for the life of the process.
    let (instance, existing) = unsafe {
        let handle = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
        (handle, GetLastError() == ERROR_ALREADY_EXISTS)
    };
    if instance.is_null() {
        message_box("eef tray", "The tray could not start.", true);
        return 1;
    }
    if existing {
        return hand_over(&launch);
    }
    // SAFETY: standard window creation with our own window procedure.
    let window = unsafe {
        let module = GetModuleHandleW(std::ptr::null());
        let class = wide(CLASS);
        let description = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: module,
            lpszClassName: class.as_ptr(),
            ..Default::default()
        };
        RegisterClassW(&description);
        TASKBAR_CREATED.store(
            RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()),
            Ordering::Relaxed,
        );
        CreateWindowExW(
            0,
            class.as_ptr(),
            class.as_ptr(),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            module,
            std::ptr::null(),
        )
    };
    if window.is_null() {
        message_box("eef tray", "The tray could not create its window.", true);
        return 1;
    }
    let (requests, received) = mpsc::channel();
    let state = Shared {
        requests,
        snapshot: Mutex::new(Snapshot::default()),
        notices: Mutex::new(Vec::new()),
        window: AtomicIsize::new(window as isize),
    };
    if SHARED.set(state).is_err() {
        return 1;
    }
    let node_configs = launch
        .roles
        .iter()
        .filter(|spec| spec.role == TrayRole::Node)
        .map(RoleSpec::config)
        .collect();
    send(Request::Add(launch));
    std::thread::spawn(move || supervise(received));
    // The default notification renderer for the eef node on this PC.
    crate::overlay_win::start(window, node_configs);
    crate::shown_win::start(window);
    // SAFETY: our window and a standard message loop on this thread.
    animate(window, Animation::Intro(0));
    unsafe {
        show_icon(window);
        let mut message = MSG::default();
        while GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
    0
}

/// Take the place of an older tray, such as after an update, which cannot
/// replace the program of the running one. What that tray watches keeps
/// running and is watched here. An exit code when there is nothing to do.
fn take_over(launch: &mut Launch) -> Option<i32> {
    let class = wide(CLASS);
    // SAFETY: a valid class name, plain messages to that window and owned
    // process handles.
    unsafe {
        let window = FindWindowW(class.as_ptr(), std::ptr::null());
        if window.is_null() {
            // Whoever uses no tray gets none by an update.
            return Some(0);
        }
        let ask = |message| {
            let mut answer = 0;
            let flags = SMTO_ABORTIFHUNG;
            let sent = SendMessageTimeoutW(window, message, 0, 0, flags, 5000, &mut answer);
            if sent == 0 { 0 } else { answer as u64 }
        };
        let theirs = ask(WM_AGE);
        if theirs >= args::age(env!("CARGO_PKG_VERSION")) {
            return Some(hand_over(launch));
        }
        let mut id = 0;
        GetWindowThreadProcessId(window, &mut id);
        let Some((process, image)) = open_program(id) else {
            return Some(1);
        };
        if !image.ends_with("\\eef-tray.exe") {
            return Some(1);
        }
        // The icon goes with a tray that ends by itself only.
        let gone = if theirs > 0 {
            ask(WM_MAKE_WAY) == 1
        } else {
            Shell_NotifyIconW(NIM_DELETE, &icon_data(window));
            TerminateProcess(process.as_raw_handle() as HANDLE, 0) != 0
        };
        let ended = WaitForSingleObject(process.as_raw_handle() as HANDLE, 10_000);
        if !gone || ended != WAIT_OBJECT_0 {
            return Some(1);
        }
    }
    for role in [TrayRole::Coordinator, TrayRole::Node] {
        if launch.roles.iter().all(|spec| spec.role != role) {
            launch.roles.extend(running_installed(role));
        }
    }
    None
}

/// The role a sign-in or Start menu shortcut belongs to, when it runs now. One
/// from elsewhere, such as a test, is nobody's business here.
fn running_installed(role: TrayRole) -> Option<RoleSpec> {
    let entries = crate::startup_link::user_entries(role).ok()?;
    let links = [entries.startup, entries.menu];
    let mut links = links.iter().filter_map(|link| std::fs::read(link).ok());
    let folder = links.find_map(|link| args::linked_folder(&link, role))?;
    let spec = args::parse([role.flag().into(), folder.into_os_string()]).ok()?;
    let spec = spec.roles.into_iter().next()?;
    find_instance(&spec).is_some().then_some(spec)
}

/// Give this launch's roles to the tray that is already running.
fn hand_over(launch: &Launch) -> i32 {
    let class = wide(CLASS);
    let text: Vec<u16> = args::encode(launch).encode_utf16().collect();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        // SAFETY: valid class name; the data outlives the synchronous send.
        let delivered = unsafe {
            let window = FindWindowW(class.as_ptr(), std::ptr::null());
            if window.is_null() {
                false
            } else {
                let data = COPYDATASTRUCT {
                    dwData: HAND_OVER,
                    cbData: (text.len() * 2) as u32,
                    lpData: text.as_ptr() as *mut _,
                };
                let mut result = 0;
                let sent = SendMessageTimeoutW(
                    window,
                    WM_COPYDATA,
                    0,
                    &data as *const COPYDATASTRUCT as LPARAM,
                    SMTO_ABORTIFHUNG,
                    5000,
                    &mut result,
                );
                sent != 0 && result == 1
            }
        };
        if delivered {
            return 0;
        }
        if Instant::now() >= deadline {
            return 1;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn icon_size() -> usize {
    // SAFETY: a plain metric query.
    let size = unsafe { GetSystemMetrics(SM_CXSMICON) };
    size.clamp(16, 64) as usize
}

fn create_icon(size: usize, pixels: &[u8]) -> HICON {
    let mask = icon::and_mask(size, pixels);
    let side = size as i32;
    // SAFETY: the pixel and mask buffers match the requested size.
    unsafe {
        let module = GetModuleHandleW(std::ptr::null());
        CreateIcon(module, side, side, 1, 32, mask.as_ptr(), pixels.as_ptr())
    }
}

/// The o-v-o logo for the taskbar theme with the state as a corner badge.
fn icon_for(health: Health) -> HICON {
    ICONS.with(|icons| {
        let mut icons = icons.borrow_mut();
        for (known, icon) in icons.iter() {
            if *known == health {
                return *icon;
            }
        }
        let size = icon_size();
        let color = logo::mark_color(light_taskbar());
        let mut pixels = logo::pixels(size, color, None);
        icon::badge(&mut pixels, size, health);
        let icon = create_icon(size, &pixels);
        icons.push((health, icon));
        icon
    })
}

/// One frame of the intro, without the badge.
fn frame_icon(index: usize) -> HICON {
    FRAME_ICONS.with(|frames| {
        let mut frames = frames.borrow_mut();
        if frames.is_empty() {
            let size = icon_size();
            let color = logo::mark_color(light_taskbar());
            for index in 0..logo::FRAMES {
                let pixels = logo::frame(size, color, index);
                frames.push(create_icon(size, &pixels));
            }
        }
        frames[index.min(logo::FRAMES - 1)]
    })
}

/// Forget drawn icons, for example after the taskbar theme changed.
fn clear_icons() {
    let mut old = Vec::new();
    ICONS.with(|icons| {
        for (_, icon) in icons.borrow_mut().drain(..) {
            old.push(icon);
        }
    });
    FRAME_ICONS.with(|frames| old.append(&mut frames.borrow_mut()));
    for icon in old {
        // SAFETY: cached icons were created by this module and the
        // notification area keeps its own copy.
        unsafe {
            DestroyIcon(icon);
        }
    }
}

/// Start the intro (`Intro`) or the exit (`Outro`) animation.
fn animate(window: HWND, animation: Animation) {
    ANIMATION.with(|current| current.set(animation));
    // SAFETY: timers on our own window.
    unsafe {
        SetTimer(window, TIMER_FRAME, logo::FRAME_MS, None);
        if let Animation::Outro(_) = animation {
            SetTimer(window, TIMER_EXIT_LIMIT, EXIT_LIMIT_MS, None);
        }
    }
}

fn animating() -> bool {
    ANIMATION.with(|current| current.get() != Animation::Idle)
}

fn set_icon(window: HWND, icon: HICON) {
    let mut data = icon_data(window);
    data.uFlags = NIF_ICON;
    data.hIcon = icon;
    // SAFETY: fully initialized structure for our own icon.
    unsafe {
        Shell_NotifyIconW(NIM_MODIFY, &data);
    }
}

/// Remove the icon and close the window: the tray's last step.
fn finish(window: HWND) {
    let data = icon_data(window);
    // SAFETY: our own icon and window.
    unsafe {
        KillTimer(window, TIMER_FRAME);
        KillTimer(window, TIMER_EXIT_LIMIT);
        Shell_NotifyIconW(NIM_DELETE, &data);
        DestroyWindow(window);
    }
}

/// Show the next animation frame.
fn next_frame(window: HWND) {
    match ANIMATION.with(|current| current.get()) {
        Animation::Idle => {}
        Animation::Intro(index) if index < logo::FRAMES => {
            set_icon(window, frame_icon(index));
            ANIMATION.with(|current| current.set(Animation::Intro(index + 1)));
        }
        Animation::Intro(_) => {
            ANIMATION.with(|current| current.set(Animation::Idle));
            // SAFETY: our own timer; refresh draws the logo with its badge.
            unsafe {
                KillTimer(window, TIMER_FRAME);
                refresh(window);
            }
        }
        Animation::Outro(index) if index < logo::FRAMES => {
            set_icon(window, frame_icon(logo::FRAMES - 1 - index));
            ANIMATION.with(|current| current.set(Animation::Outro(index + 1)));
        }
        Animation::Outro(_) => finish(window),
    }
}

/// Whether the taskbar uses the light theme (a dark logo reads better).
fn light_taskbar() -> bool {
    let key = wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
    let name = wide("SystemUsesLightTheme");
    let mut value = 0u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    // SAFETY: valid strings and an output buffer of the stated size.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&mut value as *mut u32).cast(),
            &mut size,
        )
    };
    status == ERROR_SUCCESS && value == 1
}

fn icon_data(window: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: window,
        uID: ICON_ID,
        ..Default::default()
    }
}

unsafe fn show_icon(window: HWND) {
    let snapshot = shared().snapshot.lock().unwrap().clone();
    let mut data = icon_data(window);
    data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    data.uCallbackMessage = WM_TRAY;
    data.hIcon = if animating() {
        frame_icon(0)
    } else {
        icon_for(view::overall(&snapshot.lines))
    };
    let tip = view::tooltip(&snapshot.lines, snapshot.quitting);
    copy_wide(&mut data.szTip, &tip);
    // SAFETY: fully initialized structure for our own window.
    let shown = unsafe { Shell_NotifyIconW(NIM_ADD, &data) } != 0;
    ICON_SHOWN.store(shown, Ordering::Relaxed);
}

unsafe fn refresh(window: HWND) {
    if !ICON_SHOWN.load(Ordering::Relaxed) {
        // Explorer may not be ready yet at sign-in; keep trying.
        unsafe { show_icon(window) };
    }
    let snapshot = shared().snapshot.lock().unwrap().clone();
    let mut data = icon_data(window);
    // While the logo animates, only the tooltip follows the state.
    if animating() {
        data.uFlags = NIF_TIP;
    } else {
        data.uFlags = NIF_ICON | NIF_TIP;
        data.hIcon = icon_for(view::overall(&snapshot.lines));
    }
    let tip = view::tooltip(&snapshot.lines, snapshot.quitting);
    copy_wide(&mut data.szTip, &tip);
    // SAFETY: fully initialized structures for our own icon.
    unsafe {
        Shell_NotifyIconW(NIM_MODIFY, &data);
    }
    let notices = std::mem::take(&mut *shared().notices.lock().unwrap());
    for (title, text) in notices {
        let mut data = icon_data(window);
        data.uFlags = NIF_INFO;
        data.dwInfoFlags = NIIF_WARNING;
        copy_wide(&mut data.szInfoTitle, &title);
        copy_wide(&mut data.szInfo, &text);
        // SAFETY: as above.
        unsafe {
            Shell_NotifyIconW(NIM_MODIFY, &data);
        }
    }
}

unsafe fn append(menu: HMENU, flags: u32, id: usize, text: &str) {
    let text = wide(text);
    // SAFETY: valid menu handle and NUL-terminated text.
    unsafe {
        AppendMenuW(menu, flags, id, text.as_ptr());
    }
}

fn available(enabled: bool) -> u32 {
    if enabled { MF_STRING } else { MF_GRAYED }
}

fn shorten(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let mut short: String = text.chars().take(limit).collect();
    short.push('…');
    short
}

unsafe fn show_menu(window: HWND) {
    let snapshot = shared().snapshot.lock().unwrap().clone();
    let mut coordinator = None;
    let mut node = None;
    for line in &snapshot.lines {
        match line.role {
            TrayRole::Coordinator => coordinator = Some(line),
            TrayRole::Node => node = Some(line),
        }
    }
    let both = coordinator.is_some() && node.is_some();
    let open = !snapshot.quitting;
    let any_running = snapshot.lines.iter().any(|line| line.running);
    // SAFETY: a menu owned by this function, shown for our own window.
    unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return;
        }
        for line in &snapshot.lines {
            append(menu, MF_GRAYED, 0, &line.text);
            if let Some(detail) = &line.detail {
                append(menu, MF_GRAYED, 0, &shorten(detail, 110));
            }
        }
        append(menu, MF_SEPARATOR, 0, "");
        // On the coordinator's PC the dashboard is the network's; this PC's
        // own eef node pages (same design) come second.
        if let Some(line) = coordinator {
            let usable = available(open && line.running);
            append(menu, usable, ID_OPEN_COORDINATOR, "Open dashboard");
        }
        if let Some(line) = node {
            let label = if both {
                "Open this PC's eef node page"
            } else {
                "Open dashboard"
            };
            let usable = available(open && line.running);
            append(menu, usable, ID_OPEN_NODE, label);
            // Node chat: read and reply on this PC (docs/CHAT.md).
            append(menu, usable, ID_CHAT, "Chat");
            if line.paused {
                append(menu, usable, ID_RESUME, "Resume eef node");
            } else {
                append(menu, usable, ID_PAUSE, "Pause eef node");
            }
            // Settings changes from other nodes (docs/REMOTE-SETTINGS.md).
            let config = NODE_CONFIG.lock().unwrap().clone();
            if let Some(config) = config {
                let mode = local_api::node_remote_mode(&config);
                let choices = CreatePopupMenu();
                if !choices.is_null() {
                    for (id, value, label) in [
                        (ID_REMOTE_PROMPT, "prompt", "Ask me first"),
                        (ID_REMOTE_ALWAYS, "always", "Always allow"),
                        (ID_REMOTE_DISABLED, "disabled", "Never"),
                    ] {
                        let checked = if mode == value { MF_CHECKED } else { 0 };
                        append(choices, usable | checked, id, label);
                    }
                    append(
                        menu,
                        usable | MF_POPUP,
                        choices as usize,
                        "Settings changes from other nodes",
                    );
                }
            }
        }
        append(menu, available(open), ID_RESTART, "Restart");
        append(menu, MF_STRING, ID_LOGS, "Open logs");
        let usable = available(open && any_running);
        append(menu, usable, ID_UPDATES, "Check for updates");
        append(menu, MF_SEPARATOR, 0, "");
        append(menu, available(open), ID_QUIT, "Quit");
        let mut point = POINT::default();
        GetCursorPos(&mut point);
        SetForegroundWindow(window);
        let flags = TPM_RIGHTBUTTON | TPM_BOTTOMALIGN;
        TrackPopupMenu(menu, flags, point.x, point.y, 0, window, std::ptr::null());
        PostMessageW(window, WM_NULL, 0, 0);
        DestroyMenu(menu);
    }
}

fn on_command(id: usize) {
    let request = match id {
        ID_OPEN_COORDINATOR => Request::OpenDashboard(TrayRole::Coordinator),
        ID_OPEN_NODE => Request::OpenDashboard(TrayRole::Node),
        ID_CHAT => Request::OpenChat,
        ID_PAUSE => Request::SetPaused(true),
        ID_RESUME => Request::SetPaused(false),
        ID_REMOTE_PROMPT => Request::SetRemoteMode("prompt"),
        ID_REMOTE_ALWAYS => Request::SetRemoteMode("always"),
        ID_REMOTE_DISABLED => Request::SetRemoteMode("disabled"),
        ID_RESTART => Request::Restart,
        ID_LOGS => Request::OpenLogs,
        ID_UPDATES => Request::CheckUpdates,
        ID_QUIT => Request::Quit,
        _ => return,
    };
    send(request);
}

unsafe extern "system" fn window_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: called by Windows for our own window with valid parameters.
    unsafe {
        match message {
            WM_TRAY => {
                let event = (lparam & 0xffff) as u32;
                if event == WM_RBUTTONUP || event == WM_LBUTTONUP {
                    show_menu(window);
                }
                0
            }
            WM_COMMAND => {
                on_command(wparam & 0xffff);
                0
            }
            WM_COPYDATA => {
                let data = &*(lparam as *const COPYDATASTRUCT);
                if data.dwData != HAND_OVER || data.lpData.is_null() {
                    return 0;
                }
                let length = data.cbData as usize / 2;
                let units = std::slice::from_raw_parts(data.lpData as *const u16, length);
                match args::decode(&String::from_utf16_lossy(units)) {
                    Some(launch) => {
                        // An eef node handed over at sign-in gets its notices shown too.
                        crate::overlay_win::add_node_configs(
                            launch
                                .roles
                                .iter()
                                .filter(|spec| spec.role == TrayRole::Node)
                                .map(RoleSpec::config),
                        );
                        send(Request::Add(launch));
                        1
                    }
                    None => 0,
                }
            }
            WM_AGE => args::age(env!("CARGO_PKG_VERSION")) as LRESULT,
            WM_MAKE_WAY => {
                if shared().snapshot.lock().unwrap().quitting {
                    return 0;
                }
                finish(window);
                1
            }
            WM_REFRESH => {
                refresh(window);
                0
            }
            WM_SETTINGCHANGE => {
                // A taskbar theme change selects the other logo.
                clear_icons();
                refresh(window);
                DefWindowProcW(window, message, wparam, lparam)
            }
            WM_FINISHED => {
                // Hide the logo by playing its intro in reverse, unless
                // Windows is ending the session; the exit limit timer
                // keeps this short either way.
                let ending = SESSION_ENDING.load(Ordering::Relaxed);
                if ICON_SHOWN.load(Ordering::Relaxed) && !ending {
                    animate(window, Animation::Outro(0));
                } else {
                    finish(window);
                }
                0
            }
            WM_TIMER if wparam == TIMER_FRAME => {
                next_frame(window);
                0
            }
            WM_TIMER if wparam == TIMER_EXIT_LIMIT => {
                finish(window);
                0
            }
            WM_TIMER if wparam == crate::overlay_win::TIMER_OVERLAY => {
                crate::overlay_win::on_timer(window);
                0
            }
            crate::overlay_win::WM_NOTICES => {
                crate::overlay_win::on_notices(window);
                0
            }
            crate::shown_win::WM_SHOWN => {
                crate::shown_win::refresh(window);
                0
            }
            WM_DISPLAYCHANGE => {
                crate::shown_win::redraw(window);
                DefWindowProcW(window, message, wparam, lparam)
            }
            WM_HOTKEY if wparam == crate::shown_win::HOTKEY as usize => {
                crate::shown_win::hide_all(window);
                0
            }
            WM_ENDSESSION => {
                if wparam != 0 {
                    SESSION_ENDING.store(true, Ordering::Relaxed);
                    say_session_ends();
                }
                0
            }
            WM_DESTROY => {
                crate::overlay_win::close();
                crate::shown_win::close();
                PostQuitMessage(0);
                0
            }
            _ if message != 0 && message == TASKBAR_CREATED.load(Ordering::Relaxed) => {
                ICON_SHOWN.store(false, Ordering::Relaxed);
                refresh(window);
                0
            }
            _ => DefWindowProcW(window, message, wparam, lparam),
        }
    }
}

/// A supervised role's process: started by the tray, or found running.
enum Process {
    Owned(Child),
    Found(OwnedHandle, u32),
}

impl Process {
    fn id(&self) -> u32 {
        match self {
            Process::Owned(child) => child.id(),
            Process::Found(_, id) => *id,
        }
    }
}

struct WindowsHost {
    events: EventLog,
    logs: PathBuf,
}

impl Host for WindowsHost {
    type Process = Process;

    fn spawn(&mut self, spec: &RoleSpec, open_dashboard: bool) -> Result<Process, String> {
        let executable = spec.executable();
        if !executable.is_file() {
            return Err(format!("{} is missing", executable.display()));
        }
        let name = match spec.role {
            TrayRole::Coordinator => "eef",
            TrayRole::Node => "eefn",
        };
        let output = match logs::open(&self.logs, name) {
            Ok(output) => output,
            Err(error) => return Err(format!("could not open its log: {error}")),
        };
        let errors = output.try_clone().map_err(|error| error.to_string())?;
        let mut command = Command::new(&executable);
        command
            .args(spec.arguments(open_dashboard))
            .current_dir(&spec.dir)
            .stdin(Stdio::null())
            .stdout(output)
            .stderr(errors)
            .creation_flags(CREATE_NO_WINDOW);
        match command.spawn() {
            Ok(child) => Ok(Process::Owned(child)),
            Err(error) => Err(error.to_string()),
        }
    }

    fn find_running(&mut self, spec: &RoleSpec) -> Option<Process> {
        find_instance(spec)
    }

    fn exited(&mut self, process: &mut Process) -> Option<Option<u32>> {
        match process {
            Process::Owned(child) => match child.try_wait() {
                Ok(Some(status)) => Some(status.code().map(|code| code as u32)),
                Ok(None) => None,
                Err(_) => Some(None),
            },
            Process::Found(handle, _) => {
                let raw = handle.as_raw_handle() as HANDLE;
                let mut code = 0;
                // SAFETY: a live process handle opened with synchronize and
                // query rights; a zero timeout never blocks.
                unsafe {
                    if WaitForSingleObject(raw, 0) != WAIT_OBJECT_0 {
                        return None;
                    }
                    if GetExitCodeProcess(raw, &mut code) == 0 {
                        return Some(None);
                    }
                }
                Some(Some(code))
            }
        }
    }

    fn request_stop(&mut self, process: &mut Process) -> bool {
        console_interrupt(process.id())
    }

    fn terminate(&mut self, process: &mut Process) {
        match process {
            Process::Owned(child) => {
                let _ = child.kill();
            }
            Process::Found(handle, _) => {
                // SAFETY: a live process handle opened with terminate rights.
                unsafe {
                    TerminateProcess(handle.as_raw_handle() as HANDLE, 1);
                }
            }
        }
    }

    fn record(&mut self, line: &str) {
        self.events.write(line);
    }
}

/// Deliver Ctrl+C to the role's own console: its normal clean shutdown.
fn console_interrupt(process: u32) -> bool {
    // SAFETY: the tray has no console of its own; it attaches briefly to the
    // role's console. While attached it also receives the Ctrl+C, and the
    // handler alone did not keep it alive on a real desktop (the tray quit
    // before stopping the second role), so it ignores Ctrl+C for that time.
    // Roles are only started from this same supervisor thread, after the
    // ignore flag is cleared again, so they never inherit it.
    unsafe {
        FreeConsole();
        if AttachConsole(process) == 0 {
            return false;
        }
        SetConsoleCtrlHandler(None, 1);
        let sent = GenerateConsoleCtrlEvent(CTRL_C_EVENT, 0) != 0;
        std::thread::sleep(Duration::from_millis(200));
        FreeConsole();
        SetConsoleCtrlHandler(None, 0);
        sent
    }
}

/// Lowercase folder prefix comparable with Windows process image paths.
fn folder_prefix(canonical: &str) -> String {
    let plain = match canonical.strip_prefix(r"\\?\UNC\") {
        Some(share) => format!(r"\\{share}"),
        None => canonical.trim_start_matches(r"\\?\").to_string(),
    };
    let mut prefix = plain.to_lowercase();
    if !prefix.ends_with('\\') {
        prefix.push('\\');
    }
    prefix
}

fn until_nul(units: &[u16]) -> &[u16] {
    let end = units.iter().position(|unit| *unit == 0);
    let end = end.unwrap_or(units.len());
    &units[..end]
}

/// An instance of this role already running from its installation folder,
/// including a version the updater selected under `versions\`.
fn find_instance(spec: &RoleSpec) -> Option<Process> {
    let canonical = std::fs::canonicalize(&spec.dir).ok()?;
    let prefix = folder_prefix(&canonical.to_string_lossy());
    let name = spec.executable_name();
    // SAFETY: snapshot and process handles are owned and closed on drop.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE || snapshot.is_null() {
            return None;
        }
        let snapshot = OwnedHandle::from_raw_handle(snapshot);
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut more = Process32FirstW(snapshot.as_raw_handle() as HANDLE, &mut entry) != 0;
        while more {
            let file = String::from_utf16_lossy(until_nul(&entry.szExeFile));
            let id = entry.th32ProcessID;
            if file.eq_ignore_ascii_case(name) && id != std::process::id() {
                if let Some(found) = open_inside(id, &prefix) {
                    return Some(found);
                }
            }
            more = Process32NextW(snapshot.as_raw_handle() as HANDLE, &mut entry) != 0;
        }
    }
    None
}

fn open_inside(id: u32, prefix: &str) -> Option<Process> {
    let (handle, image) = open_program(id)?;
    image
        .starts_with(prefix)
        .then_some(Process::Found(handle, id))
}

/// A process and the path of its program in small letters.
fn open_program(id: u32) -> Option<(OwnedHandle, String)> {
    let access = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE | PROCESS_TERMINATE;
    // SAFETY: the handle is owned immediately; the buffer length is passed in.
    unsafe {
        let raw = OpenProcess(access, 0, id);
        if raw.is_null() {
            return None;
        }
        let handle = OwnedHandle::from_raw_handle(raw);
        let mut buffer = vec![0u16; 32_768];
        let mut length = buffer.len() as u32;
        let named =
            QueryFullProcessImageNameW(raw, PROCESS_NAME_WIN32, buffer.as_mut_ptr(), &mut length);
        if named == 0 {
            return None;
        }
        let image = String::from_utf16_lossy(&buffer[..length as usize]);
        Some((handle, image.to_lowercase()))
    }
}

/// Ask an already running role to open its dashboard: the role's existing
/// second-launch behavior, which never starts another service.
fn open_dashboard(spec: &RoleSpec) {
    let mut command = Command::new(spec.executable());
    command
        .args(spec.arguments(true))
        .current_dir(&spec.dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW);
    let _ = command.spawn();
}

type Probes = Arc<Mutex<HashMap<TrayRole, (Probe, bool)>>>;
type Targets = Arc<Mutex<Vec<(RoleSpec, bool)>>>;

/// Read the running roles' own status every few seconds.
fn probe_loop(targets: Targets, probes: Probes) {
    let timeout = Duration::from_secs(2);
    loop {
        let current = targets.lock().unwrap().clone();
        let mut results = HashMap::new();
        for (spec, running) in current {
            let config = spec.config();
            let paused = spec.role == TrayRole::Node && local_api::node_paused(&config);
            if spec.role == TrayRole::Node {
                *NODE_CONFIG.lock().unwrap() = Some(config.clone());
            }
            let mut probe = Probe::Unknown;
            if running {
                let address = match spec.role {
                    TrayRole::Node => local_api::node_address(&config),
                    TrayRole::Coordinator => local_api::coordinator_address(),
                };
                if let Some(address) = address {
                    let answer = local_api::json(address, "GET", "/api/status", None, timeout);
                    probe = match (spec.role, answer) {
                        (TrayRole::Node, Ok(status)) => view::node_probe(&status),
                        (TrayRole::Coordinator, Ok(_)) => Probe::Reachable,
                        (_, Err(_)) => Probe::Unknown,
                    };
                }
            }
            results.insert(spec.role, (probe, paused));
        }
        *probes.lock().unwrap() = results;
        std::thread::sleep(Duration::from_secs(3));
    }
}

/// The other nodes hear why this one goes. Windows waits a few seconds for the
/// answer to its message, so this one is short.
fn say_session_ends() {
    for config in local_api::advertised_node_config() {
        if let Some(address) = local_api::node_address(&config) {
            let timeout = Duration::from_millis(800);
            let _ = local_api::json(address, "POST", "/api/session-ends", None, timeout);
        }
    }
}

fn set_paused(spec: RoleSpec, paused: bool) {
    std::thread::spawn(move || {
        let body = json!({ "paused": paused });
        let timeout = Duration::from_secs(10);
        let result = match local_api::node_address(&spec.config()) {
            Some(address) => {
                local_api::json(address, "POST", "/api/network/pause", Some(&body), timeout)
            }
            None => Err("the eef node's local API is not available yet".into()),
        };
        if let Err(error) = result {
            let action = if paused { "pause" } else { "resume" };
            notify(format!("Could not {action} the eef node"), error);
        }
    });
}

fn set_remote_mode(spec: RoleSpec, mode: &'static str) {
    std::thread::spawn(move || {
        let body = json!({ "mode": mode });
        let timeout = Duration::from_secs(10);
        let result = match local_api::node_address(&spec.config()) {
            Some(address) => local_api::json(
                address,
                "PUT",
                "/api/v1/settings/remote",
                Some(&body),
                timeout,
            ),
            None => Err("the eef node's local API is not available yet".into()),
        };
        if let Err(error) = result {
            notify(
                "Could not change how other nodes' changes are handled".into(),
                error,
            );
        }
    });
}

fn check_updates(role: TrayRole, spec: RoleSpec) {
    std::thread::spawn(move || {
        let address = match role {
            TrayRole::Node => local_api::node_address(&spec.config()),
            TrayRole::Coordinator => local_api::coordinator_address(),
        };
        let timeout = Duration::from_secs(60);
        let result = match address {
            Some(address) => local_api::json(address, "POST", "/api/update/check", None, timeout),
            None => Err("the local API is not available yet".into()),
        };
        let (text, warning) = match result {
            Ok(answer) => (local_api::describe_update(&answer), false),
            Err(error) => (format!("Update check failed: {error}"), true),
        };
        message_box("eef updates", &text, warning);
    });
}

fn handle(supervisor: &mut Supervisor<WindowsHost>, request: Request, now: Instant) {
    match request {
        Request::Add(launch) => {
            for spec in launch.roles {
                if supervisor.spec(spec.role).is_none() {
                    supervisor.add(spec, launch.open_dashboard, now);
                } else if launch.open_dashboard && supervisor.is_running(spec.role) {
                    if let Some(known) = supervisor.spec(spec.role) {
                        open_dashboard(known);
                    }
                }
            }
        }
        Request::OpenDashboard(role) => {
            if supervisor.is_running(role) {
                if let Some(spec) = supervisor.spec(role) {
                    open_dashboard(spec);
                }
            }
        }
        Request::OpenChat => {
            if supervisor.is_running(TrayRole::Node)
                && let Some(spec) = supervisor.spec(TrayRole::Node)
                && let Some(address) = local_api::node_address(&spec.config())
            {
                let _ = Command::new("explorer.exe")
                    .arg(format!("http://{address}/chat"))
                    .spawn();
            }
        }
        Request::SetPaused(paused) => {
            if let Some(spec) = supervisor.spec(TrayRole::Node) {
                set_paused(spec.clone(), paused);
            }
        }
        Request::SetRemoteMode(mode) => {
            if let Some(spec) = supervisor.spec(TrayRole::Node) {
                set_remote_mode(spec.clone(), mode);
            }
        }
        Request::Restart => supervisor.restart(now),
        Request::OpenLogs => {
            let directory = supervisor.host.logs.clone();
            let _ = std::fs::create_dir_all(&directory);
            let _ = Command::new("explorer.exe").arg(directory).spawn();
        }
        Request::CheckUpdates => {
            let role = if supervisor.is_running(TrayRole::Node) {
                TrayRole::Node
            } else {
                TrayRole::Coordinator
            };
            match supervisor.spec(role) {
                Some(spec) if supervisor.is_running(role) => check_updates(role, spec.clone()),
                _ => message_later("eef updates", "Start eef first.".into(), false),
            }
        }
        Request::Quit => supervisor.quit(now),
    }
}

fn supervise(requests: Receiver<Request>) {
    let directory = logs::directory();
    let host = WindowsHost {
        events: EventLog::open(&directory),
        logs: directory,
    };
    let mut supervisor = Supervisor::new(host);
    supervisor.host.record("tray started");
    let targets: Targets = Arc::default();
    let probes: Probes = Arc::default();
    {
        let targets = targets.clone();
        let probes = probes.clone();
        std::thread::spawn(move || probe_loop(targets, probes));
    }
    let mut published = Snapshot::default();
    loop {
        let now = Instant::now();
        match requests.recv_timeout(Duration::from_millis(500)) {
            Ok(request) => handle(&mut supervisor, request, now),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => supervisor.quit(now),
        }
        let now = Instant::now();
        supervisor.tick(now);
        let views = supervisor.views(now);
        let mut current = Vec::new();
        for role_view in &views {
            let running = supervisor.is_running(role_view.spec.role);
            current.push((role_view.spec.clone(), running));
        }
        *targets.lock().unwrap() = current;
        let known = probes.lock().unwrap().clone();
        let mut lines = Vec::new();
        for role_view in &views {
            let (probe, paused) = known.get(&role_view.spec.role).cloned().unwrap_or_default();
            lines.push(view::line(role_view, &probe, paused));
        }
        let snapshot = Snapshot {
            lines,
            quitting: supervisor.quitting(),
        };
        let notices = supervisor.take_notices();
        if snapshot != published || !notices.is_empty() {
            *shared().snapshot.lock().unwrap() = snapshot.clone();
            shared().notices.lock().unwrap().extend(notices);
            published = snapshot;
            post(WM_REFRESH);
        }
        if supervisor.finished() {
            supervisor.host.record("tray stopped");
            post(WM_FINISHED);
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folder_prefixes_match_process_image_paths() {
        assert_eq!(folder_prefix(r"\\?\C:\Users\A\eefn"), r"c:\users\a\eefn\");
        let share = folder_prefix(r"\\?\UNC\server\share\eef");
        assert_eq!(share, r"\\server\share\eef\");
        assert_eq!(folder_prefix(r"D:\eef\"), r"d:\eef\");
    }

    #[test]
    fn wide_text_is_truncated_and_terminated() {
        let mut target = [7u16; 4];
        copy_wide(&mut target, "abcdef");
        assert_eq!(target, [97, 98, 99, 0]);
        copy_wide(&mut target, "a");
        assert_eq!(target[..2], [97, 0]);
        assert_eq!(until_nul(&[1, 2, 0, 3]), &[1, 2]);
        assert_eq!(shorten("abcdef", 3), "abc…");
        assert_eq!(shorten("abc", 3), "abc");
    }

    const INTERRUPT_HELPER: &str = "EEF_TRAY_INTERRUPT_HELPER";
    const INTERRUPT_TEST: &str = "platform::tests::stopping_a_role_leaves_the_tray_running";

    /// Quit and Restart send Ctrl+C to a role's console; the tray must not
    /// be stopped by it. The check runs in a child copy of this test binary
    /// set up like the tray (normal Ctrl+C handling plus the tray's handler).
    #[test]
    fn stopping_a_role_leaves_the_tray_running() {
        if std::env::var_os(INTERRUPT_HELPER).is_some() {
            interrupt_helper();
        }
        let test = std::env::current_exe().unwrap();
        let status = Command::new(test)
            .args(["--exact", INTERRUPT_TEST, "--test-threads=1"])
            .env(INTERRUPT_HELPER, "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(0), "the tray was stopped: {status}");
    }

    fn interrupt_helper() -> ! {
        // SAFETY: process-wide console settings, as the tray makes them.
        unsafe {
            SetConsoleCtrlHandler(None, 0);
            SetConsoleCtrlHandler(Some(keep_tray_running), 1);
        }
        let mut role = Command::new("ping")
            .args(["-n", "60", "127.0.0.1"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .unwrap();
        std::thread::sleep(Duration::from_millis(500));
        if !console_interrupt(role.id()) {
            let _ = role.kill();
            std::process::exit(2);
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        while role.try_wait().unwrap().is_none() {
            if Instant::now() > deadline {
                let _ = role.kill();
                std::process::exit(3);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        // Still here after the role stopped: the Ctrl+C left us running.
        std::process::exit(0);
    }

    #[test]
    fn finds_no_instance_in_an_empty_folder() {
        let dir = tempfile::tempdir().unwrap();
        let spec = RoleSpec {
            role: TrayRole::Node,
            dir: dir.path().to_path_buf(),
        };
        assert!(find_instance(&spec).is_none());
    }
}
