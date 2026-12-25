//! Windows side of the in-game overlay (see `overlay.rs` for the shared part).
//!
//! While a game runs, three threads work for it:
//! - **tracker**: finds the game's window (the biggest visible window owned by the game's
//!   process or anything it started) and keeps the overlay window exactly over its client area,
//!   shown only while the game or the overlay is in the foreground.
//! - **input**: polls the controllers with XInput and turns the Guide button into "open the
//!   menu", and the D-pad, sticks, A and B into menu navigation while the menu is open. Games
//!   never see the Guide button through XInput, so claiming it costs them nothing.
//! - **stats**: once a second gathers FPS (PresentMon), CPU and RAM (the system), GPU load,
//!   memory and temperature (NVML when the driver has it, Windows' GPU performance counters
//!   otherwise), and CPU temperature (LibreHardwareMonitor, if it is running) and sends them to
//!   the overlay webview.
//!
//! The overlay window is a transparent, always-on-top webview with the click-through and
//! no-activate styles, so it never takes input or focus from the game until the menu opens.

use std::collections::HashSet;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tauri::{AppHandle, Emitter, Manager, PhysicalPosition, PhysicalSize, WebviewUrl, WebviewWindowBuilder};
use windows::core::{s, w, BOOL, PCSTR, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, VK_MENU,
};
use windows::Win32::UI::Input::XboxController::{XInputGetState, XINPUT_STATE};
use windows::Win32::UI::WindowsAndMessaging::*;

use windows::Win32::System::Performance::{PDH_HCOUNTER, PDH_HQUERY};

use crate::overlay::Stats;

/// Everything the threads share about the current session.
struct Live {
    stop: AtomicBool,
    /// The launched process; its descendants are found as they appear.
    root_pid: u32,
    pids: Mutex<HashSet<u32>>,
    game_hwnd: AtomicIsize,
    overlay_hwnd: AtomicIsize,
    menu_open: AtomicBool,
    /// Whether the Guide button is watched (the experimental menu's setting, mirrored).
    menu_wanted: AtomicBool,
    /// Whether the statistics are wanted on screen (the setting, mirrored for the tracker).
    hud_wanted: AtomicBool,
    shown: AtomicBool,
    /// The process frozen for the menu, 0 when none is.
    suspended: AtomicU32,
    /// Why the game could not be frozen for the menu, shown with the statistics' notes.
    pause_note: Mutex<Option<String>>,
}

static LIVE: Mutex<Option<Arc<Live>>> = Mutex::new(None);

fn h(v: isize) -> HWND {
    HWND(v as *mut c_void)
}

fn live() -> Option<Arc<Live>> {
    LIVE.lock().unwrap().clone()
}

pub fn start(app: AppHandle, _game_id: String, pid: u32) {
    let live = Arc::new(Live {
        stop: AtomicBool::new(false),
        root_pid: pid,
        pids: Mutex::new(HashSet::from([pid])),
        game_hwnd: AtomicIsize::new(0),
        overlay_hwnd: AtomicIsize::new(0),
        menu_open: AtomicBool::new(false),
        menu_wanted: AtomicBool::new(crate::overlay::menu_wanted(&app)),
        hud_wanted: AtomicBool::new(crate::overlay::stats_visible(&app)),
        shown: AtomicBool::new(false),
        suspended: AtomicU32::new(0),
        pause_note: Mutex::new(None),
    });
    *LIVE.lock().unwrap() = Some(live.clone());

    // The window itself is made on the main thread; the threads find it by label afterwards.
    let (app2, live2) = (app.clone(), live.clone());
    let _ = app.run_on_main_thread(move || {
        if let Some(old) = app2.get_webview_window("overlay") {
            let _ = old.destroy();
        }
        let built = WebviewWindowBuilder::new(&app2, "overlay", WebviewUrl::App("overlay.html".into()))
            .title("Open Launcher overlay")
            .transparent(true)
            .decorations(false)
            .shadow(false)
            .always_on_top(true)
            .skip_taskbar(true)
            .resizable(false)
            .focused(false)
            .visible(false)
            .inner_size(640.0, 480.0)
            .build();
        match built {
            Ok(window) => match window.hwnd() {
                Ok(hwnd) => {
                    let hwnd = hwnd.0 as isize;
                    live2.overlay_hwnd.store(hwnd, Ordering::SeqCst);
                    set_passthrough(hwnd, true);
                    crate::paths::applog("overlay: window created");
                }
                Err(e) => crate::paths::applog(&format!("overlay: window has no handle: {e}")),
            },
            Err(e) => crate::paths::applog(&format!("overlay: can't create the overlay window: {e}")),
        }
    });

    for (name, thread) in [
        ("tracker", Box::new(tracker) as Box<dyn FnOnce(AppHandle, Arc<Live>) + Send>),
        ("input", Box::new(input)),
        ("stats", Box::new(stats)),
    ] {
        let (app, live) = (app.clone(), live.clone());
        let _ = std::thread::Builder::new().name(format!("overlay-{name}")).spawn(move || {
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| thread(app, live))).is_err() {
                crate::paths::applog(&format!("overlay: the {name} thread stopped after a panic (see above)"));
            }
        });
    }
}

pub fn stop(app: &AppHandle) {
    if let Some(live) = LIVE.lock().unwrap().take() {
        live.stop.store(true, Ordering::SeqCst);
        resume_game(&live);
    }
    if let Some(window) = app.get_webview_window("overlay") {
        let _ = window.destroy();
    }
}

pub fn settings_changed(app: &AppHandle) {
    if let Some(live) = live() {
        live.hud_wanted.store(crate::overlay::stats_visible(app), Ordering::SeqCst);
        live.menu_wanted.store(crate::overlay::menu_wanted(app), Ordering::SeqCst);
    }
}

/// The menu opened or closed: let the overlay take input and the foreground, or give both back.
pub fn set_menu_open(app: &AppHandle, open: bool) {
    let Some(live) = live() else { return };
    live.menu_open.store(open, Ordering::SeqCst);
    let overlay = live.overlay_hwnd.load(Ordering::SeqCst);
    let game = live.game_hwnd.load(Ordering::SeqCst);
    if overlay == 0 {
        return;
    }
    if open {
        set_passthrough(overlay, false);
        if let Some(window) = app.get_webview_window("overlay") {
            let _ = window.show();
            live.shown.store(true, Ordering::SeqCst);
            let _ = window.set_focus();
        }
        force_foreground(overlay);
        let paused = if game == 0 {
            "no game window found yet".to_string()
        } else if !crate::overlay::pause_wanted(app) {
            "off in Settings".to_string()
        } else {
            match suspend_game(&live, game) {
                Ok(()) => {
                    live.pause_note.lock().unwrap().take();
                    "yes".to_string()
                }
                Err(why) => {
                    *live.pause_note.lock().unwrap() = Some(format!("The game could not be paused for the menu: {why} It also receives your button presses while the menu is open."));
                    format!("no ({why})")
                }
            }
        };
        crate::paths::applog(&format!("overlay: menu opened; foreground is {}; game paused: {paused}", foreground_owner(&live)));
    } else {
        resume_game(&live);
        set_passthrough(overlay, true);
        if game != 0 {
            force_foreground(game);
        }
        crate::paths::applog(&format!("overlay: menu closed; foreground is {}", foreground_owner(&live)));
    }
}

/// Who has the foreground, for the log: us, the game, or someone else.
fn foreground_owner(live: &Live) -> String {
    let foreground = unsafe { GetForegroundWindow() }.0 as isize;
    if foreground == 0 {
        return "nobody".into();
    }
    if foreground == live.overlay_hwnd.load(Ordering::SeqCst) {
        return "the overlay".into();
    }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(h(foreground), Some(&mut pid)) };
    if live.pids.lock().unwrap().contains(&pid) {
        return "the game".into();
    }
    let mut title = [0u16; 128];
    let len = unsafe { GetWindowTextW(h(foreground), &mut title) }.max(0) as usize;
    format!("another program (process {pid}, window \"{}\")", String::from_utf16_lossy(&title[..len]))
}

/// Freeze the process that owns the game window, so our button presses in the menu are not
/// also its button presses. Windows gives controller input to every program that asks for it;
/// taking focus away is not enough. `NtSuspendProcess` is what debuggers and Process Explorer
/// use; it needs nothing more than being the same user.
fn suspend_game(live: &Live, game_hwnd: isize) -> Result<(), String> {
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_SUSPEND_RESUME};
    if live.suspended.load(Ordering::SeqCst) != 0 {
        return Ok(());
    }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(h(game_hwnd), Some(&mut pid)) };
    if pid == 0 || pid == std::process::id() {
        return Err("its window has no process of its own.".into());
    }
    let Some(f) = ntdll("NtSuspendProcess") else { return Err("Windows has no NtSuspendProcess.".into()) };
    unsafe {
        match OpenProcess(PROCESS_SUSPEND_RESUME, false, pid) {
            Ok(process) => {
                let status = f(process.0);
                let _ = CloseHandle(process);
                if status == 0 {
                    live.suspended.store(pid, Ordering::SeqCst);
                    Ok(())
                } else {
                    Err(format!("Windows refused (status {status:#x})."))
                }
            }
            // Access denied: the game runs as administrator, or anti-cheat protects its process.
            Err(e) => Err(format!("Windows would not let the launcher touch its process (it runs as administrator, or anti-cheat protects it; {}).", e.message())),
        }
    }
}

fn resume_game(live: &Live) {
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_SUSPEND_RESUME};
    let pid = live.suspended.swap(0, Ordering::SeqCst);
    if pid == 0 {
        return;
    }
    let Some(f) = ntdll("NtResumeProcess") else { return };
    unsafe {
        if let Ok(process) = OpenProcess(PROCESS_SUSPEND_RESUME, false, pid) {
            let _ = f(process.0);
            let _ = CloseHandle(process);
        }
    }
}

type NtProcessFn = unsafe extern "system" fn(*mut c_void) -> i32;

fn ntdll(name: &str) -> Option<NtProcessFn> {
    let cname = std::ffi::CString::new(name).ok()?;
    unsafe {
        let lib = LoadLibraryW(w!("ntdll.dll")).ok()?;
        let f = GetProcAddress(lib, PCSTR(cname.as_ptr() as *const u8))?;
        Some(std::mem::transmute::<unsafe extern "system" fn() -> isize, NtProcessFn>(f))
    }
}

/// Minimize the game and bring the launcher forward.
pub fn return_to_desktop(app: &AppHandle) {
    let Some(live) = live() else { return };
    resume_game(&live);
    let game = live.game_hwnd.load(Ordering::SeqCst);
    if game != 0 {
        unsafe {
            let _ = ShowWindow(h(game), SW_MINIMIZE);
        }
    }
    if let Some(window) = app.get_webview_window("overlay") {
        let _ = window.hide();
        live.shown.store(false, Ordering::SeqCst);
    }
    if let Some(main) = app.get_window("main") {
        let _ = main.unminimize();
        let _ = main.show();
        let _ = main.set_focus();
        if let Ok(hwnd) = main.hwnd() {
            force_foreground(hwnd.0 as isize);
        }
    }
}

/// Ask Windows to add the user to "Performance Log Users", with its own elevation prompt.
pub async fn allow_fps() -> Result<String, String> {
    let user = std::env::var("USERNAME").map_err(|_| "Can't tell which Windows user you are.")?;
    let domain = std::env::var("USERDOMAIN").unwrap_or_default();
    let account = if domain.is_empty() { user } else { format!("{domain}\\{user}") };
    let args = format!("localgroup \"Performance Log Users\" \"{account}\" /add");
    let script = format!(
        "$p = Start-Process -FilePath net.exe -ArgumentList '{}' -Verb RunAs -Wait -PassThru; exit $p.ExitCode",
        args.replace('\'', "''")
    );
    let status = crate::paths::quiet(&mut tokio::process::Command::new("powershell"))
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .status()
        .await
        .map_err(|e| format!("Can't run PowerShell: {e}"))?;
    match status.code() {
        Some(0) => Ok("Done. Sign out of Windows and back in, then the FPS counter will work.".into()),
        Some(2) => Ok("You are already in the Performance Log Users group. If FPS still shows nothing, sign out and back in.".into()),
        _ => Err("Windows asked for permission and it was not granted.".into()),
    }
}

// ---------------------------------------------------------------------------------------------
// Window plumbing

/// Click-through and never-activated (the HUD), or a normal window that can take focus (the menu).
fn set_passthrough(hwnd: isize, passthrough: bool) {
    unsafe {
        let hwnd = h(hwnd);
        let mut ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        ex |= WS_EX_TOOLWINDOW.0 | WS_EX_LAYERED.0;
        if passthrough {
            ex |= WS_EX_TRANSPARENT.0 | WS_EX_NOACTIVATE.0;
        } else {
            ex &= !(WS_EX_TRANSPARENT.0 | WS_EX_NOACTIVATE.0);
        }
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex as isize);
    }
}

/// Windows only lets the process that last received input bring a window forward. Tapping the
/// Alt key counts as input from us, which is the usual way round that rule.
fn force_foreground(hwnd: isize) {
    unsafe {
        let key = |flags| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT { wVk: VK_MENU, wScan: 0, dwFlags: flags, time: 0, dwExtraInfo: 0 },
            },
        };
        let taps = [key(Default::default()), key(KEYEVENTF_KEYUP)];
        SendInput(&taps, std::mem::size_of::<INPUT>() as i32);
        let _ = SetForegroundWindow(h(hwnd));
    }
}

/// The process and everything it has started, directly or indirectly.
fn process_tree(root: u32) -> HashSet<u32> {
    let mut pairs = Vec::new();
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return HashSet::from([root]) };
        let mut entry = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        if Process32FirstW(snapshot, &mut entry).is_ok() {
            loop {
                pairs.push((entry.th32ProcessID, entry.th32ParentProcessID));
                if Process32NextW(snapshot, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snapshot);
    }
    let mut set = HashSet::from([root]);
    loop {
        let before = set.len();
        for (pid, parent) in &pairs {
            if set.contains(parent) && *pid != 0 {
                set.insert(*pid);
            }
        }
        if set.len() == before {
            break;
        }
    }
    set
}

struct Pick<'a> {
    pids: &'a HashSet<u32>,
    skip: isize,
    best: isize,
    best_area: i64,
}

unsafe extern "system" fn pick(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let state = unsafe { &mut *(lparam.0 as *mut Pick) };
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if !state.pids.contains(&pid) || hwnd.0 as isize == state.skip || !unsafe { IsWindowVisible(hwnd) }.as_bool() {
        return BOOL(1);
    }
    let ex = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as u32;
    if ex & WS_EX_TOOLWINDOW.0 != 0 {
        return BOOL(1);
    }
    let mut r = RECT::default();
    let _ = unsafe { GetWindowRect(hwnd, &mut r) };
    let area = (r.right - r.left) as i64 * (r.bottom - r.top) as i64;
    if area > state.best_area {
        state.best_area = area;
        state.best = hwnd.0 as isize;
    }
    BOOL(1)
}

fn find_game_window(pids: &HashSet<u32>, skip: isize) -> Option<isize> {
    let mut state = Pick { pids, skip, best: 0, best_area: 0 };
    unsafe {
        let _ = EnumWindows(Some(pick), LPARAM(&mut state as *mut _ as isize));
    }
    (state.best != 0).then_some(state.best)
}

/// The window's client area in screen coordinates (physical pixels): x, y, width, height.
fn client_rect(hwnd: isize) -> Option<(i32, i32, i32, i32)> {
    unsafe {
        let hwnd = h(hwnd);
        let mut r = RECT::default();
        GetClientRect(hwnd, &mut r).ok()?;
        let mut origin = POINT::default();
        if !ClientToScreen(hwnd, &mut origin).as_bool() {
            return None;
        }
        (r.right > 0 && r.bottom > 0).then_some((origin.x, origin.y, r.right, r.bottom))
    }
}

/// Whether a window belongs to one of these processes.
fn window_of(hwnd: isize, pids: &HashSet<u32>) -> bool {
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(h(hwnd), Some(&mut pid)) };
    hwnd != 0 && pids.contains(&pid)
}

fn tracker(app: AppHandle, live: Arc<Live>) {
    let mut last_rect = (0, 0, 0, 0);
    // While the menu is open: when it opened, how often the foreground was asked for again,
    // and since when some other program has had it.
    let mut menu_since: Option<Instant> = None;
    let mut foreground_retries = 0;
    let mut elsewhere_since: Option<Instant> = None;
    let mut last_tree = Instant::now() - Duration::from_secs(10);
    while !live.stop.load(Ordering::SeqCst) {
        if last_tree.elapsed() > Duration::from_secs(1) {
            *live.pids.lock().unwrap() = process_tree(live.root_pid);
            last_tree = Instant::now();
        }
        let overlay = live.overlay_hwnd.load(Ordering::SeqCst);
        let found = {
            let pids = live.pids.lock().unwrap();
            find_game_window(&pids, overlay)
        };
        let Some(window) = app.get_webview_window("overlay") else {
            std::thread::sleep(Duration::from_millis(200));
            continue;
        };
        let mut want_shown = false;
        if let Some(game) = found {
            live.game_hwnd.store(game, Ordering::SeqCst);
            let minimized = unsafe { IsIconic(h(game)) }.as_bool();
            let foreground = unsafe { GetForegroundWindow() }.0 as isize;
            let ours = foreground == overlay && overlay != 0;
            // A game may have more than one window; any of them in front counts.
            let games = foreground == game || window_of(foreground, &live.pids.lock().unwrap());
            let menu = live.menu_open.load(Ordering::SeqCst);
            // The menu is shown whoever has the foreground: it is driven by the controller,
            // and hiding it while the game is frozen would leave nothing on screen to close.
            want_shown = !minimized && (menu || ((games || ours) && live.hud_wanted.load(Ordering::SeqCst)));
            if !menu {
                (menu_since, foreground_retries, elsewhere_since) = (None, 0, None);
            } else if overlay != 0 {
                let since = *menu_since.get_or_insert_with(Instant::now);
                if ours || foreground == 0 {
                    elsewhere_since = None;
                } else if games {
                    elsewhere_since = None;
                    // Windows did not hand us the foreground on the first try: ask twice more.
                    if foreground_retries < 2 && since.elapsed() > Duration::from_millis(300 * (foreground_retries + 1)) {
                        foreground_retries += 1;
                        force_foreground(overlay);
                    }
                } else if elsewhere_since.get_or_insert_with(Instant::now).elapsed() > Duration::from_millis(1500) {
                    // Some other program came to the front (Alt+Tab, the Xbox Game Bar, a
                    // notification): close the menu and let the game go on, without pulling
                    // the foreground back from that program.
                    crate::paths::applog(&format!("overlay: closing the menu because the foreground went to {}", foreground_owner(&live)));
                    live.menu_open.store(false, Ordering::SeqCst);
                    resume_game(&live);
                    set_passthrough(overlay, true);
                    crate::overlay::menu_closed(&app);
                    (menu_since, foreground_retries, elsewhere_since) = (None, 0, None);
                }
            }
            if let Some(rect) = client_rect(game) {
                if rect != last_rect {
                    last_rect = rect;
                    let _ = window.set_position(PhysicalPosition::new(rect.0, rect.1));
                    let _ = window.set_size(PhysicalSize::new(rect.2 as u32, rect.3 as u32));
                }
            }
        } else {
            live.game_hwnd.store(0, Ordering::SeqCst);
        }
        if want_shown != live.shown.load(Ordering::SeqCst) {
            live.shown.store(want_shown, Ordering::SeqCst);
            if want_shown {
                if overlay != 0 && !live.menu_open.load(Ordering::SeqCst) {
                    // The statistics must never take the foreground from the game: shown
                    // without being activated, and transparent to the mouse. (The window's own
                    // show() activates it, and the foreground then has to be handed back,
                    // which Windows does not always allow.)
                    set_passthrough(overlay, true);
                    let _ = unsafe { ShowWindow(h(overlay), SW_SHOWNOACTIVATE) };
                } else {
                    let _ = window.show();
                }
            } else {
                let _ = window.hide();
            }
        }
        std::thread::sleep(Duration::from_millis(if live.menu_open.load(Ordering::SeqCst) { 100 } else { 200 }));
    }
}

// ---------------------------------------------------------------------------------------------
// Controller input

type GetStateFn = unsafe extern "system" fn(u32, *mut XINPUT_STATE) -> u32;

const GUIDE: u32 = 0x0400;
const DPAD_UP: u32 = 0x0001;
const DPAD_DOWN: u32 = 0x0002;
const DPAD_LEFT: u32 = 0x0004;
const DPAD_RIGHT: u32 = 0x0008;
const START: u32 = 0x0010;
const BACK: u32 = 0x0020;
const BUTTON_A: u32 = 0x1000;
const BUTTON_B: u32 = 0x2000;
const ERROR_DEVICE_NOT_CONNECTED: u32 = 1167;

/// `XInputGetStateEx`, exported from xinput1_4.dll (and 1_3) at ordinal 100: the documented
/// `XInputGetState` leaves the Guide button out, this one reports it as bit 0x0400.
fn load_xinput_ex() -> Option<GetStateFn> {
    unsafe {
        for name in [w!("xinput1_4.dll"), w!("xinput1_3.dll")] {
            if let Ok(lib) = LoadLibraryW(name) {
                if let Some(f) = GetProcAddress(lib, PCSTR(100usize as *const u8)) {
                    return Some(std::mem::transmute::<unsafe extern "system" fn() -> isize, GetStateFn>(f));
                }
            }
        }
    }
    None
}

#[derive(Default)]
struct Pad {
    connected: bool,
    next_check: Option<Instant>,
    last: u32,
    /// The direction being held and when it should repeat next.
    repeat: Option<(&'static str, Instant)>,
}

/// The stick, read as a D-pad.
fn stick_dirs(x: i16, y: i16) -> u32 {
    const DEAD: i16 = 18_000;
    let mut d = 0;
    if y > DEAD {
        d |= DPAD_UP;
    } else if y < -DEAD {
        d |= DPAD_DOWN;
    }
    if x > DEAD {
        d |= DPAD_RIGHT;
    } else if x < -DEAD {
        d |= DPAD_LEFT;
    }
    d
}

fn input(app: AppHandle, live: Arc<Live>) {
    let get_state_ex = load_xinput_ex();
    let mut pads: [Pad; 4] = Default::default();
    while !live.stop.load(Ordering::SeqCst) {
        // The menu is an experimental option: unless it is turned on, the controller is not
        // read at all.
        if !live.menu_wanted.load(Ordering::SeqCst) {
            for pad in pads.iter_mut() {
                *pad = Pad::default();
            }
            std::thread::sleep(Duration::from_millis(300));
            continue;
        }
        let now = Instant::now();
        for (index, pad) in pads.iter_mut().enumerate() {
            if !pad.connected && pad.next_check.is_some_and(|t| t > now) {
                continue;
            }
            let mut state = XINPUT_STATE::default();
            let result = unsafe {
                match get_state_ex {
                    Some(f) => f(index as u32, &mut state),
                    None => XInputGetState(index as u32, &mut state),
                }
            };
            if result == ERROR_DEVICE_NOT_CONNECTED || result != 0 {
                pad.connected = false;
                pad.next_check = Some(now + Duration::from_secs(1));
                pad.last = 0;
                continue;
            }
            pad.connected = true;
            let gamepad = state.Gamepad;
            let mut buttons = gamepad.wButtons.0 as u32;
            buttons |= stick_dirs(gamepad.sThumbLX, gamepad.sThumbLY);
            let pressed = buttons & !pad.last;
            pad.last = buttons;

            // Without the Ex entry point there is no Guide bit: Back+Start stands in for it.
            let guide = pressed & GUIDE != 0 || (get_state_ex.is_none() && buttons & (BACK | START) == (BACK | START) && pressed & (BACK | START) != 0);
            if guide {
                crate::overlay::toggle_menu(&app);
                continue;
            }
            if !live.menu_open.load(Ordering::SeqCst) {
                pad.repeat = None;
                continue;
            }
            let dir = |b: u32| -> Option<&'static str> {
                if b & DPAD_UP != 0 {
                    Some("up")
                } else if b & DPAD_DOWN != 0 {
                    Some("down")
                } else if b & DPAD_LEFT != 0 {
                    Some("left")
                } else if b & DPAD_RIGHT != 0 {
                    Some("right")
                } else {
                    None
                }
            };
            let send = |what: &str| {
                crate::overlay::emit_overlay(&app, "overlay-input", what);
            };
            if let Some(d) = dir(pressed) {
                send(d);
                pad.repeat = Some((d, now + Duration::from_millis(400)));
            } else if let Some((d, at)) = pad.repeat {
                if dir(buttons) != Some(d) {
                    pad.repeat = None;
                } else if now >= at {
                    send(d);
                    pad.repeat = Some((d, now + Duration::from_millis(130)));
                }
            }
            if pressed & (BUTTON_A | START) != 0 {
                send("accept");
            }
            if pressed & BUTTON_B != 0 {
                send("back");
            }
        }
        std::thread::sleep(Duration::from_millis(8));
    }
}

// ---------------------------------------------------------------------------------------------
// Statistics

/// Frame times from PresentMon: one (process id, milliseconds since the previous frame, when
/// we read it) per Present() call, from every process. Only the game's are used.
#[derive(Default)]
struct Frames {
    rows: Vec<(u32, f32, Instant)>,
    /// Why there are no rows, when PresentMon could not help.
    note: Option<String>,
    started: bool,
}

fn presentmon_path() -> Option<std::path::PathBuf> {
    let dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    [dir.join("presentmon.exe"), dir.join("presentmon-x86_64-pc-windows-msvc.exe")].into_iter().find(|p| p.is_file())
}

fn start_presentmon(frames: Arc<Mutex<Frames>>, stop: Arc<Live>) -> Option<std::process::Child> {
    use std::io::{BufRead, BufReader};
    use std::os::windows::process::CommandExt;
    let Some(exe) = presentmon_path() else {
        frames.lock().unwrap().note = Some("presentmon.exe is missing next to the launcher.".into());
        return None;
    };
    let mut child = match std::process::Command::new(&exe)
        .args(["--output_stdout", "--no_console_stats", "--stop_existing_session", "--session_name", "OpenLauncherOverlay"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .creation_flags(0x0800_0000) // no console window
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            frames.lock().unwrap().note = Some(format!("PresentMon could not start: {e}"));
            return None;
        }
    };
    frames.lock().unwrap().started = true;
    let stdout = child.stdout.take()?;
    let stderr = child.stderr.take();
    let frames_out = frames.clone();
    std::thread::spawn(move || {
        let mut pid_col = None;
        let mut ms_col = None;
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if stop.stop.load(Ordering::SeqCst) {
                break;
            }
            let fields: Vec<&str> = line.split(',').collect();
            if pid_col.is_none() {
                // The header names the columns; the ones we need have kept their names across versions.
                pid_col = fields.iter().position(|f| *f == "ProcessID");
                ms_col = fields
                    .iter()
                    .position(|f| *f == "MsBetweenPresents")
                    .or_else(|| fields.iter().position(|f| *f == "FrameTime"));
                continue;
            }
            let (Some(p), Some(m)) = (pid_col, ms_col) else { continue };
            let (Some(pid), Some(ms)) = (fields.get(p).and_then(|v| v.parse::<u32>().ok()), fields.get(m).and_then(|v| v.parse::<f32>().ok())) else {
                continue;
            };
            let mut f = frames_out.lock().unwrap();
            let now = Instant::now();
            f.rows.push((pid, ms, now));
            if f.rows.len() > 4096 {
                f.rows.retain(|r| now.duration_since(r.2) < Duration::from_secs(2));
            }
        }
    });
    if let Some(stderr) = stderr {
        let frames_err = frames.clone();
        std::thread::spawn(move || {
            let text: String = BufReader::new(stderr).lines().map_while(Result::ok).collect::<Vec<_>>().join(" ");
            if !text.is_empty() {
                let lower = text.to_lowercase();
                let mut f = frames_err.lock().unwrap();
                if f.rows.is_empty() {
                    f.note = Some(if lower.contains("access") || lower.contains("denied") || lower.contains("privilege") || lower.contains("admin") {
                        "The FPS counter needs permission to read frame times. In Settings, In-game overlay, choose Allow FPS counter.".to_string()
                    } else {
                        format!("PresentMon: {}", text.chars().take(200).collect::<String>())
                    });
                }
            }
        });
    }
    Some(child)
}

/// GPU load and dedicated memory from the performance counters Task Manager uses. Works for
/// every vendor without a driver library.
struct Pdh {
    query: PDH_HQUERY,
    engine: PDH_HCOUNTER,
    memory: PDH_HCOUNTER,
}

unsafe impl Send for Pdh {}

impl Pdh {
    fn open() -> Option<Self> {
        use windows::Win32::System::Performance::{PdhAddEnglishCounterW, PdhCollectQueryData, PdhOpenQueryW};
        unsafe {
            let mut query = PDH_HQUERY::default();
            if PdhOpenQueryW(PCWSTR::null(), 0, &mut query) != 0 {
                return None;
            }
            let mut engine = PDH_HCOUNTER::default();
            let mut memory = PDH_HCOUNTER::default();
            if PdhAddEnglishCounterW(query, w!("\\GPU Engine(*engtype_3D)\\Utilization Percentage"), 0, &mut engine) != 0 {
                return None;
            }
            if PdhAddEnglishCounterW(query, w!("\\GPU Adapter Memory(*)\\Dedicated Usage"), 0, &mut memory) != 0 {
                return None;
            }
            // Rates need two samples; the first collection primes them.
            let _ = PdhCollectQueryData(query);
            Some(Self { query, engine, memory })
        }
    }

    /// Sum of every instance of a wildcard counter.
    fn sum(counter: PDH_HCOUNTER) -> Option<f64> {
        use windows::Win32::System::Performance::{PdhGetFormattedCounterArrayW, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE};
        unsafe {
            let mut size = 0u32;
            let mut count = 0u32;
            let status = PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut size, &mut count, None);
            // PDH_MORE_DATA: the sizes are filled in, now give it the buffer.
            if status != 0x8000_07D2 || size == 0 {
                return None;
            }
            let mut buffer = vec![0u8; size as usize];
            let items = buffer.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
            if PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut size, &mut count, Some(items)) != 0 {
                return None;
            }
            let mut total = 0.0;
            for i in 0..count as usize {
                let item = &*items.add(i);
                if item.FmtValue.CStatus == 0 || item.FmtValue.CStatus == 1 {
                    total += item.FmtValue.Anonymous.doubleValue;
                }
            }
            Some(total)
        }
    }

    /// (GPU load percent, dedicated memory in use in bytes).
    fn read(&self) -> (Option<f32>, Option<u64>) {
        use windows::Win32::System::Performance::PdhCollectQueryData;
        unsafe {
            if PdhCollectQueryData(self.query) != 0 {
                return (None, None);
            }
        }
        let load = Self::sum(self.engine).map(|v| v.clamp(0.0, 100.0) as f32);
        let memory = Self::sum(self.memory).map(|v| v.max(0.0) as u64);
        (load, memory)
    }
}

impl Drop for Pdh {
    fn drop(&mut self) {
        use windows::Win32::System::Performance::PdhCloseQuery;
        unsafe {
            let _ = PdhCloseQuery(self.query);
        }
    }
}

/// NVIDIA's management library, loaded from the driver when present. Gives load, memory and
/// temperature for the first GPU without any elevated access.
struct Nvml {
    device: *mut c_void,
    temperature: unsafe extern "C" fn(*mut c_void, u32, *mut u32) -> i32,
    utilization: unsafe extern "C" fn(*mut c_void, *mut [u32; 2]) -> i32,
    memory: unsafe extern "C" fn(*mut c_void, *mut [u64; 3]) -> i32,
}

impl Nvml {
    fn load() -> Option<Self> {
        unsafe {
            // In System32 with every NVIDIA driver since 2018; older ones put it under NVSMI.
            let lib = LoadLibraryW(w!("nvml.dll"))
                .or_else(|_| LoadLibraryW(w!("C:\\Program Files\\NVIDIA Corporation\\NVSMI\\nvml.dll")))
                .ok()?;
            macro_rules! sym {
                ($name:expr, $t:ty) => {
                    std::mem::transmute::<unsafe extern "system" fn() -> isize, $t>(GetProcAddress(lib, s!($name))?)
                };
            }
            let init = match GetProcAddress(lib, s!("nvmlInit_v2")) {
                Some(f) => std::mem::transmute::<unsafe extern "system" fn() -> isize, unsafe extern "C" fn() -> i32>(f),
                None => sym!("nvmlInit", unsafe extern "C" fn() -> i32),
            };
            let by_index = sym!("nvmlDeviceGetHandleByIndex_v2", unsafe extern "C" fn(u32, *mut *mut c_void) -> i32);
            let temperature = sym!("nvmlDeviceGetTemperature", unsafe extern "C" fn(*mut c_void, u32, *mut u32) -> i32);
            let utilization = sym!("nvmlDeviceGetUtilizationRates", unsafe extern "C" fn(*mut c_void, *mut [u32; 2]) -> i32);
            let memory = sym!("nvmlDeviceGetMemoryInfo", unsafe extern "C" fn(*mut c_void, *mut [u64; 3]) -> i32);
            if init() != 0 {
                return None;
            }
            let mut device = std::ptr::null_mut();
            if by_index(0, &mut device) != 0 || device.is_null() {
                return None;
            }
            Some(Self { device, temperature, utilization, memory })
        }
    }

    /// (load percent, temperature °C, (used, total) bytes).
    fn read(&self) -> (Option<f32>, Option<f32>, Option<(u64, u64)>) {
        unsafe {
            let mut temp = 0u32;
            let temp = ((self.temperature)(self.device, 0, &mut temp) == 0).then_some(temp as f32);
            let mut util = [0u32; 2];
            let load = ((self.utilization)(self.device, &mut util) == 0).then_some(util[0] as f32);
            let mut mem = [0u64; 3];
            let memory = ((self.memory)(self.device, &mut mem) == 0).then_some((mem[2], mem[0]));
            (load, temp, memory)
        }
    }
}

unsafe impl Send for Nvml {}

/// Total dedicated memory of the biggest hardware GPU, from DXGI.
fn vram_total() -> Option<u64> {
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE};
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        let mut best = 0u64;
        for i in 0.. {
            let Ok(adapter) = factory.EnumAdapters1(i) else { break };
            let Ok(desc) = adapter.GetDesc1() else { continue };
            if desc.Flags & (DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 {
                continue;
            }
            best = best.max(desc.DedicatedVideoMemory as u64);
        }
        (best > 0).then_some(best)
    }
}

/// Temperatures from LibreHardwareMonitor, which is the only way to read a CPU temperature on
/// Windows without writing a driver. Versions up to 0.9.3 published their sensors over WMI;
/// 0.9.5 and later dropped that, and offer only the "Remote Web Server" (Options menu), a JSON
/// page on port 8085. Both are tried, the web server first.
enum HardwareMonitor {
    Web { client: reqwest::Client, url: String, host: String },
    Wmi(wmi::WMIConnection),
}

/// The local IPv4 addresses on which some program listens on a TCP port, from Windows' own
/// table of connections. 0.0.0.0 stands for every address.
pub fn listening_addresses(port: u16) -> Vec<std::net::Ipv4Addr> {
    use windows::Win32::NetworkManagement::IpHelper::{GetTcpTable, MIB_TCPROW_LH, MIB_TCPTABLE, MIB_TCP_STATE_LISTEN};
    const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
    let mut found = Vec::new();
    unsafe {
        // Ask for the size, then for the table; it can grow in between, so try a few times.
        let mut size = 0u32;
        let mut buffer: Vec<u32> = Vec::new();
        for _ in 0..4 {
            let table = if buffer.is_empty() { None } else { Some(buffer.as_mut_ptr() as *mut MIB_TCPTABLE) };
            let result = GetTcpTable(table, &mut size, false);
            if result == 0 && !buffer.is_empty() {
                let table = buffer.as_ptr() as *const MIB_TCPTABLE;
                let rows = std::ptr::addr_of!((*table).table) as *const MIB_TCPROW_LH;
                // Never past the buffer, whatever the count says.
                let room = (buffer.len() * 4).saturating_sub(std::mem::size_of::<u32>()) / std::mem::size_of::<MIB_TCPROW_LH>();
                for i in 0..((*table).dwNumEntries as usize).min(room) {
                    let row = &*rows.add(i);
                    // Addresses and ports are kept in network byte order.
                    let row_port = u16::from_be((row.dwLocalPort & 0xffff) as u16);
                    if row.Anonymous.dwState == MIB_TCP_STATE_LISTEN.0 as u32 && row_port == port {
                        let address = std::net::Ipv4Addr::from(row.dwLocalAddr.to_ne_bytes());
                        if !found.contains(&address) {
                            found.push(address);
                        }
                    }
                }
                break;
            }
            if result != ERROR_INSUFFICIENT_BUFFER && result != 0 {
                break;
            }
            buffer = vec![0u32; size as usize / 4 + 64];
            size = (buffer.len() * 4) as u32;
        }
    }
    found
}

/// Where to ask for LibreHardwareMonitor's sensor page. Its web server listens on the one
/// address chosen in its settings, which may be any of the machine's (a VPN adapter's, for
/// one), and then answers nowhere else, 127.0.0.1 included. So: the addresses Windows says the
/// port is listened on, then the usual names.
pub fn monitor_hosts(port: u16) -> Vec<String> {
    let mut hosts: Vec<String> = Vec::new();
    let mut add = |host: String| {
        if !hosts.contains(&host) {
            hosts.push(host);
        }
    };
    for address in listening_addresses(port) {
        add(if address.is_unspecified() { "127.0.0.1".to_string() } else { address.to_string() });
    }
    add("127.0.0.1".to_string());
    add("localhost".to_string());
    if let Some(ip) = crate::paths::lan_address() {
        add(ip.to_string());
    }
    hosts
}

use crate::overlay::preferred_cpu_sensor;

/// An error with its causes, which is where reqwest keeps the useful part ("connection refused").
fn error_chain(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        text.push_str(": ");
        text.push_str(&cause.to_string());
        source = cause.source();
    }
    text
}

impl HardwareMonitor {
    /// The source, or why there is none.
    fn connect() -> Result<Self, String> {
        // Every candidate address at once, so a missing server costs one time limit, not one each.
        let hosts = monitor_hosts(8085);
        let answers = tauri::async_runtime::block_on(async {
            // Straight to this machine: a system-wide proxy must not get in the way.
            let client = reqwest::Client::builder().no_proxy().timeout(Duration::from_secs(2)).build().map_err(|e| error_chain(&e))?;
            let attempts = hosts.iter().map(|host| {
                let client = client.clone();
                async move {
                    let url = format!("http://{host}:8085/data.json");
                    let response = client.get(&url).send().await.map_err(|e| error_chain(&e))?;
                    if response.status().is_success() {
                        Ok(url)
                    } else {
                        Err(format!("it answered HTTP {}", response.status()))
                    }
                }
            });
            let results = futures_util::future::join_all(attempts).await;
            Ok::<_, String>((client, results))
        });
        let web_problem = match answers {
            Err(why) => why,
            Ok((client, results)) => {
                let mut problems = Vec::new();
                for (host, result) in hosts.iter().zip(results) {
                    match result {
                        Ok(url) => return Ok(Self::Web { client, url, host: host.clone() }),
                        Err(why) => problems.push(format!("{host}: {why}")),
                    }
                }
                problems.join("; ")
            }
        };
        for namespace in ["root\\LibreHardwareMonitor", "root\\OpenHardwareMonitor"] {
            if let Ok(connection) = wmi::WMIConnection::with_namespace_path(namespace) {
                return Ok(Self::Wmi(connection));
            }
        }
        Err(format!("LibreHardwareMonitor's web server on port 8085 did not answer ({web_problem}), and it does not publish over WMI either"))
    }

    fn describe(&self) -> String {
        match self {
            Self::Web { host, .. } => format!("LibreHardwareMonitor (its web server at {host}, port 8085)"),
            Self::Wmi(_) => "LibreHardwareMonitor (WMI)".to_string(),
        }
    }

    /// (CPU °C, GPU °C), or why there is no reading.
    fn read(&self) -> Result<(Option<f32>, Option<f32>), String> {
        match self {
            Self::Web { client, url, .. } => Self::read_web(client, url),
            Self::Wmi(connection) => match Self::read_wmi(connection) {
                (None, None) => Err("its WMI namespace is there but holds no temperature sensors (0.9.5 and later publish only through the Remote Web Server)".into()),
                temps => Ok(temps),
            },
        }
    }

    fn read_web(client: &reqwest::Client, url: &str) -> Result<(Option<f32>, Option<f32>), String> {
        let root = tauri::async_runtime::block_on(async {
            let response = client.get(url).send().await.map_err(|e| error_chain(&e))?;
            if !response.status().is_success() {
                return Err(format!("it answered HTTP {}", response.status()));
            }
            response.json::<serde_json::Value>().await.map_err(|e| format!("its answer is not JSON ({})", error_chain(&e)))
        })?;
        let sensors = crate::overlay::lhm_temperatures(&root);
        match crate::overlay::pick_temperatures(&sensors) {
            (None, None) => Err(format!("its page lists {} temperature sensors, none for a CPU or GPU", sensors.len())),
            temps => Ok(temps),
        }
    }

    fn read_wmi(connection: &wmi::WMIConnection) -> (Option<f32>, Option<f32>) {
        use std::collections::HashMap;
        use wmi::Variant;
        let rows: Vec<HashMap<String, Variant>> = connection
            .raw_query("SELECT Name, Parent, Value FROM Sensor WHERE SensorType = 'Temperature'")
            .unwrap_or_default();
        let text = |row: &HashMap<String, Variant>, key: &str| match row.get(key) {
            Some(Variant::String(s)) => s.clone(),
            _ => String::new(),
        };
        let value = |row: &HashMap<String, Variant>| match row.get("Value") {
            Some(Variant::R4(v)) => Some(*v),
            Some(Variant::R8(v)) => Some(*v as f32),
            _ => None,
        };
        let mut cpu = None;
        let mut cpu_fallback = None;
        let mut gpu = None;
        for row in &rows {
            let parent = text(row, "Parent");
            let name = text(row, "Name");
            let Some(v) = value(row) else { continue };
            if parent.contains("cpu") {
                if preferred_cpu_sensor(&name) {
                    cpu = Some(v);
                } else if cpu_fallback.is_none() {
                    cpu_fallback = Some(v);
                }
            } else if parent.contains("gpu") && (name == "GPU Core" || gpu.is_none()) {
                gpu = Some(v);
            }
        }
        (cpu.or(cpu_fallback), gpu)
    }
}

/// What the temperature thread last read, for the statistics thread.
#[derive(Default, Clone)]
struct Temperatures {
    /// Where they come from, when there is a source.
    source: Option<String>,
    cpu: Option<f32>,
    gpu: Option<f32>,
}

/// Find LibreHardwareMonitor and read it once a second. It may be started after the game, or
/// answer too slowly while the game loads: it is looked for again every few seconds, and
/// dropped after a run of failed reads.
fn read_temperatures(live: Arc<Live>, shared: Arc<Mutex<Temperatures>>) {
    const RETRY: Duration = Duration::from_secs(8);
    let mut monitor: Option<HardwareMonitor> = None;
    let mut retry_at = Instant::now();
    let mut misses = 0u32;
    while !live.stop.load(Ordering::SeqCst) {
        if monitor.is_none() && Instant::now() >= retry_at {
            retry_at = Instant::now() + RETRY;
            misses = 0;
            match HardwareMonitor::connect() {
                Ok(found) => {
                    crate::overlay::note_temperature_source(&found.describe(), None);
                    shared.lock().unwrap().source = Some(found.describe());
                    monitor = Some(found);
                }
                Err(why) => crate::overlay::note_temperature_source("none", Some(why)),
            }
        }
        if let Some(m) = &monitor {
            match m.read() {
                Ok((cpu, gpu)) => {
                    misses = 0;
                    crate::overlay::note_temperature_source(&m.describe(), None);
                    let mut shared = shared.lock().unwrap();
                    (shared.cpu, shared.gpu) = (cpu, gpu);
                }
                Err(why) => {
                    // One slow answer keeps the last reading on screen; a run of them means the
                    // source is gone, and it is looked for afresh.
                    misses += 1;
                    crate::overlay::note_temperature_source(&m.describe(), Some(why));
                    if misses >= 5 {
                        monitor = None;
                        retry_at = Instant::now() + RETRY;
                        *shared.lock().unwrap() = Temperatures::default();
                    }
                }
            }
        }
        std::thread::sleep(Duration::from_millis(1000));
    }
}

fn stats(app: AppHandle, live: Arc<Live>) {
    use sysinfo::{CpuRefreshKind, MemoryRefreshKind, RefreshKind, System};
    let mut system = System::new_with_specifics(
        RefreshKind::nothing().with_cpu(CpuRefreshKind::everything()).with_memory(MemoryRefreshKind::everything()),
    )
    .ok();
    let pdh = Pdh::open();
    let nvml = Nvml::load();
    let total_vram = vram_total();
    // Temperatures are a nicety, read on a thread of their own: whatever their source does
    // (answers slowly, goes away, is started later), the rest of the HUD carries on.
    let temperatures = Arc::new(Mutex::new(Temperatures::default()));
    {
        let (live, shared) = (live.clone(), temperatures.clone());
        let _ = std::thread::Builder::new().name("overlay-temps".into()).spawn(move || {
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| read_temperatures(live, shared))).is_err() {
                crate::overlay::note_temperature_source("none", Some("the temperature reader stopped after a panic".into()));
            }
        });
    }
    let frames = Arc::new(Mutex::new(Frames::default()));
    let mut presentmon = start_presentmon(frames.clone(), live.clone());
    let mut last = Stats::default();
    crate::paths::applog(&format!(
        "overlay: stats sources: nvml={} pdh={} vram_total={:?} presentmon={} (temperatures are looked for separately)",
        nvml.is_some(),
        pdh.is_some(),
        total_vram,
        presentmon.is_some()
    ));

    let gpu_note = match (&nvml, &pdh) {
        (Some(_), _) => "GPU load, memory and temperature: NVIDIA driver (NVML).",
        (None, Some(_)) => "GPU load and memory: Windows performance counters. No NVIDIA driver library found, so no GPU temperature from the driver.",
        (None, None) => "GPU: no source found (neither the NVIDIA driver library nor Windows' GPU counters).",
    };
    let system_note = if system.is_some() { "CPU load and RAM: Windows." } else { "CPU load and RAM: could not be read." };

    while !live.stop.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(1000));
        if live.stop.load(Ordering::SeqCst) {
            break;
        }
        let temps = temperatures.lock().unwrap().clone();
        let mut notes = vec![
            gpu_note.to_string(),
            match &temps.source {
                Some(source) => format!("CPU temperature (and GPU temperature on AMD and Intel): {source}."),
                None => "CPU temperature: none. Windows cannot read it without a driver. Run LibreHardwareMonitor with Options > Remote Web Server turned on (port 8085) and it is picked up within a few seconds, along with AMD and Intel GPU temperatures.".to_string(),
            },
            system_note.to_string(),
        ];
        notes.extend(live.pause_note.lock().unwrap().clone());
        let mut stats = Stats { vram_total: total_vram, notes, ..Default::default() };
        if let Some(system) = system.as_mut() {
            system.refresh_cpu_usage();
            system.refresh_memory();
            stats.cpu = Some(system.global_cpu_usage());
            stats.ram_used = Some(system.used_memory());
            stats.ram_total = Some(system.total_memory());
        }
        if let Some(nvml) = &nvml {
            let (load, temp, memory) = nvml.read();
            stats.gpu = load;
            stats.gpu_temp = temp;
            if let Some((used, total)) = memory {
                stats.vram_used = Some(used);
                stats.vram_total = Some(total);
            }
        }
        if stats.gpu.is_none() || stats.vram_used.is_none() {
            if let Some(pdh) = &pdh {
                let (load, memory) = pdh.read();
                stats.gpu = stats.gpu.or(load);
                stats.vram_used = stats.vram_used.or(memory);
            }
        }
        stats.cpu_temp = temps.cpu;
        stats.gpu_temp = stats.gpu_temp.or(temps.gpu);
        {
            let pids = live.pids.lock().unwrap();
            let mut f = frames.lock().unwrap();
            let now = Instant::now();
            f.rows.retain(|r| now.duration_since(r.2) < Duration::from_millis(1500));
            let recent: Vec<f32> = f.rows.iter().filter(|r| pids.contains(&r.0) && r.1 > 0.0).map(|r| r.1).collect();
            if !recent.is_empty() {
                let mean = recent.iter().sum::<f32>() / recent.len() as f32;
                stats.frame_ms = Some(mean);
                stats.fps = Some(1000.0 / mean);
            }
            stats.fps_note = f.note.clone();
            // PresentMon quitting early (no permission) shows up as an exit code.
            if let Some(child) = presentmon.as_mut() {
                if let Ok(Some(status)) = child.try_wait() {
                    if f.note.is_none() {
                        f.note = Some(format!("PresentMon stopped (code {}). The FPS counter may need permission: Settings, In-game overlay, Allow FPS counter.", status.code().unwrap_or(-1)));
                        stats.fps_note = f.note.clone();
                    }
                    presentmon = None;
                }
            }
        }
        crate::overlay::note_stats(&stats);
        if stats != last {
            crate::overlay::emit_overlay(&app, "overlay-stats", &stats);
            last = stats;
        }
    }
    if let Some(mut child) = presentmon {
        let _ = child.kill();
        let _ = child.wait();
    }
}
