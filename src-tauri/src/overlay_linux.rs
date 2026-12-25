//! Linux side of the in-game overlay (see `overlay.rs` for the shared part).
//!
//! On Linux the game runs inside **gamescope**, Valve's nested compositor, which gives us three
//! things no desktop compositor would: a window we own, per-frame timings for the game (gamescope
//! publishes them on a System V message queue for MangoHud's `mangoapp`, and we read the same
//! stream), and a way to draw on top of the game: any X11 window inside gamescope that carries the
//! `GAMESCOPE_EXTERNAL_OVERLAY` property is composited above it.
//!
//! Two processes take part:
//! - The **launcher** (this process) starts `gamescope -- <helper> -- <game>`, reads the
//!   controller straight from the kernel (evdev) for the Guide button and menu navigation, grabs
//!   the controller while the menu is open so the game gets none of it, gathers statistics (frame
//!   times from gamescope's queue, CPU and memory from /proc, GPU and temperatures from sysfs or
//!   the NVIDIA driver), and talks to the helper over a Unix socket.
//! - The **helper** is this same binary started by gamescope with `--overlay-helper`. It inherits
//!   gamescope's display, starts the game as its child, and shows `overlay.html` in a transparent
//!   window marked as a gamescope overlay. Its webview calls the same commands as on Windows; the
//!   helper forwards them to the launcher, and the launcher's events come back the same way.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager};

use crate::overlay::Stats;
use crate::paths;

fn socket_path() -> PathBuf {
    paths::base().join("overlay.sock")
}

/// Everything the launcher's threads share about the current session.
struct Live {
    stop: AtomicBool,
    menu_open: AtomicBool,
    /// Whether the Guide button is watched (the experimental menu's setting, mirrored).
    menu_wanted: AtomicBool,
    gamescope_pid: u32,
    /// The game's own process, once the helper has told us.
    game_pid: AtomicU32,
    /// Lines for the helper, once it has connected.
    to_helper: Mutex<Option<tokio::sync::mpsc::UnboundedSender<String>>>,
}

static LIVE: Mutex<Option<Arc<Live>>> = Mutex::new(None);
/// Set when the next launch was wrapped in gamescope, consumed by `start`.
static NEXT_LAUNCH_WRAPPED: AtomicBool = AtomicBool::new(false);

fn live() -> Option<Arc<Live>> {
    LIVE.lock().unwrap().clone()
}

/// The command prefix that runs a game inside gamescope with the overlay helper, or None when
/// the overlay is off or gamescope is not installed (the game then runs as before).
pub fn launch_wrapper(app: &AppHandle) -> Option<Vec<String>> {
    if !crate::overlay::wanted(app) {
        return None;
    }
    let Some(gamescope) = paths::which("gamescope") else {
        paths::applog("overlay: gamescope is not installed, the game runs without the overlay");
        return None;
    };
    let exe = std::env::current_exe().ok()?;
    let me = helper_executable(std::env::var_os("APPDIR").map(PathBuf::from).as_deref(), &exe);
    let (width, height) = screen_size(app);
    let socket = socket_path();
    let _ = std::fs::remove_file(&socket);
    NEXT_LAUNCH_WRAPPED.store(true, Ordering::SeqCst);
    Some(vec![
        gamescope.display().to_string(),
        "-W".into(),
        width.to_string(),
        "-H".into(),
        height.to_string(),
        "-f".into(),
        "--".into(),
        me.display().to_string(),
        "--overlay-helper".into(),
        socket.display().to_string(),
        "--size".into(),
        format!("{width}x{height}"),
        "--".into(),
    ])
}

/// What gamescope should run as the helper. Inside the launcher's own AppImage that is its
/// AppRun, which sets up the AppImage's GTK and WebKit paths: gamescope runs its command with the
/// host's environment, and the bare binary would then fail to find WebKit's helper processes (and
/// take the game down with it). Inside any other AppImage, such as the Electron edition's, whose
/// AppRun starts Electron and not this core, the binary itself is right.
fn helper_executable(appdir: Option<&Path>, exe: &Path) -> PathBuf {
    if let Some(appdir) = appdir {
        let apprun = appdir.join("AppRun");
        let ours = exe.starts_with(appdir.join("usr/bin"));
        if ours && apprun.is_file() {
            return apprun;
        }
    }
    exe.to_path_buf()
}

/// The biggest monitor's size in pixels; gamescope would otherwise default to 1280x720.
fn screen_size(app: &AppHandle) -> (u32, u32) {
    let monitors = app.available_monitors().unwrap_or_default();
    monitors
        .iter()
        .map(|m| (m.size().width, m.size().height))
        .max_by_key(|(w, h)| *w as u64 * *h as u64)
        .unwrap_or((1920, 1080))
}

pub fn start(app: AppHandle, _game_id: String, pid: u32) -> bool {
    if !NEXT_LAUNCH_WRAPPED.swap(false, Ordering::SeqCst) {
        return false;
    }
    let live = Arc::new(Live {
        stop: AtomicBool::new(false),
        menu_open: AtomicBool::new(false),
        menu_wanted: AtomicBool::new(crate::overlay::menu_wanted(&app)),
        gamescope_pid: pid,
        game_pid: AtomicU32::new(0),
        to_helper: Mutex::new(None),
    });
    *LIVE.lock().unwrap() = Some(live.clone());
    tauri::async_runtime::spawn(serve(app.clone(), live.clone()));
    for (name, thread) in [
        ("input", Box::new(input) as Box<dyn FnOnce(AppHandle, Arc<Live>) + Send>),
        ("stats", Box::new(stats)),
    ] {
        let (app, live) = (app.clone(), live.clone());
        let _ = std::thread::Builder::new().name(format!("overlay-{name}")).spawn(move || {
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| thread(app, live))).is_err() {
                paths::applog(&format!("overlay: the {name} thread stopped after a panic (see above)"));
            }
        });
    }
    true
}

pub fn stop(_app: &AppHandle) {
    if let Some(live) = LIVE.lock().unwrap().take() {
        live.stop.store(true, Ordering::SeqCst);
        live.to_helper.lock().unwrap().take();
    }
    let _ = std::fs::remove_file(socket_path());
}

pub fn settings_changed(app: &AppHandle) {
    if let Some(live) = live() {
        live.menu_wanted.store(crate::overlay::menu_wanted(app), Ordering::SeqCst);
    }
}

pub fn set_menu_open(_app: &AppHandle, open: bool) {
    if let Some(live) = live() {
        live.menu_open.store(open, Ordering::SeqCst);
    }
}

/// Bring the launcher forward. On an X11 desktop the gamescope window is minimized too; a Wayland
/// desktop does not let one program minimize another's window.
pub fn return_to_desktop(app: &AppHandle) {
    if let Some(live) = live() {
        if std::env::var("XDG_SESSION_TYPE").is_ok_and(|t| t == "x11") {
            x11_iconify_windows_of(live.gamescope_pid);
        }
    }
    if let Some(main) = app.get_window("main") {
        let _ = main.unminimize();
        let _ = main.show();
        let _ = main.set_focus();
    }
}

/// Send an event to the helper's webview. Returns false when no helper is connected.
pub fn send_event(event: &str, payload: Value) -> bool {
    let Some(live) = live() else { return false };
    let guard = live.to_helper.lock().unwrap();
    match guard.as_ref() {
        Some(tx) => tx.send(json!({ "event": event, "payload": payload }).to_string()).is_ok(),
        None => false,
    }
}

/// The Unix socket the helper connects to: its commands come in, our events go out.
async fn serve(app: AppHandle, live: Arc<Live>) {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
    let path = socket_path();
    let _ = std::fs::remove_file(&path);
    let listener = match tokio::net::UnixListener::bind(&path) {
        Ok(l) => l,
        Err(e) => {
            paths::applog(&format!("overlay: can't listen on {}: {e}", path.display()));
            return;
        }
    };
    while !live.stop.load(Ordering::SeqCst) {
        let accept = tokio::time::timeout(Duration::from_millis(500), listener.accept()).await;
        let Ok(Ok((stream, _))) = accept else { continue };
        paths::applog("overlay: helper connected");
        let (reader, mut writer) = stream.into_split();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        *live.to_helper.lock().unwrap() = Some(tx);
        let write_task = tauri::async_runtime::spawn(async move {
            while let Some(line) = rx.recv().await {
                if writer.write_all(format!("{line}\n").as_bytes()).await.is_err() {
                    break;
                }
            }
        });
        crate::overlay::push_state(&app);
        let mut lines = tokio::io::BufReader::new(reader).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if live.stop.load(Ordering::SeqCst) {
                break;
            }
            let Ok(msg) = serde_json::from_str::<Value>(&line) else { continue };
            if let Some(pid) = msg.pointer("/hello/pid").and_then(|v| v.as_u64()) {
                live.game_pid.store(pid as u32, Ordering::SeqCst);
                continue;
            }
            match msg.get("cmd").and_then(|c| c.as_str()) {
                Some("set") => {
                    if let Ok(settings) = serde_json::from_value(msg.get("settings").cloned().unwrap_or(Value::Null)) {
                        let _ = crate::overlay::overlay_set(app.clone(), settings);
                    }
                }
                Some("menu") => crate::overlay::overlay_menu(app.clone(), msg.get("open").and_then(|o| o.as_bool()).unwrap_or(false)),
                Some("action") => {
                    let _ = crate::overlay::overlay_action(app.clone(), msg.get("action").and_then(|a| a.as_str()).unwrap_or("").to_string());
                }
                _ => {}
            }
        }
        live.to_helper.lock().unwrap().take();
        write_task.abort();
        paths::applog("overlay: helper disconnected");
    }
    let _ = std::fs::remove_file(&path);
}

// ---------------------------------------------------------------------------------------------
// Controller input (evdev)

const BTN_SOUTH: u16 = 304; // A
const BTN_EAST: u16 = 305; // B
const BTN_START: u16 = 315;
const BTN_MODE: u16 = 316; // Guide / Xbox button
const BTN_DPAD_UP: u16 = 544;
const BTN_DPAD_DOWN: u16 = 545;
const BTN_DPAD_LEFT: u16 = 546;
const BTN_DPAD_RIGHT: u16 = 547;
const ABS_X: u16 = 0;
const ABS_Y: u16 = 1;
const ABS_HAT0X: u16 = 16;
const ABS_HAT0Y: u16 = 17;

struct Pad {
    device: evdev::Device,
    grabbed: bool,
    /// Direction currently held (from D-pad, hat or stick) and when it repeats next.
    held: Option<(&'static str, Instant)>,
    stick: (i32, i32),
    hat: (i32, i32),
}

/// Every controller that has a Guide button, by device path.
fn find_pads(open: &HashMap<PathBuf, Pad>) -> Vec<(PathBuf, evdev::Device)> {
    let Ok(entries) = std::fs::read_dir("/dev/input") else { return Vec::new() };
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.file_name().is_some_and(|n| n.to_string_lossy().starts_with("event")) || open.contains_key(&path) {
            continue;
        }
        let Ok(device) = evdev::Device::open(&path) else { continue };
        let has_guide = device.supported_keys().is_some_and(|k| k.contains(evdev::KeyCode::new(BTN_MODE)));
        if has_guide && device.set_nonblocking(true).is_ok() {
            paths::applog(&format!("overlay: watching controller {} ({})", device.name().unwrap_or("?"), path.display()));
            found.push((path, device));
        }
    }
    found
}

fn stick_direction(x: i32, y: i32) -> Option<&'static str> {
    const DEAD: i32 = 18_000;
    if y < -DEAD {
        Some("up")
    } else if y > DEAD {
        Some("down")
    } else if x < -DEAD {
        Some("left")
    } else if x > DEAD {
        Some("right")
    } else {
        None
    }
}

fn hat_direction(x: i32, y: i32) -> Option<&'static str> {
    if y < 0 {
        Some("up")
    } else if y > 0 {
        Some("down")
    } else if x < 0 {
        Some("left")
    } else if x > 0 {
        Some("right")
    } else {
        None
    }
}

fn input(app: AppHandle, live: Arc<Live>) {
    let mut pads: HashMap<PathBuf, Pad> = HashMap::new();
    let mut last_scan = Instant::now() - Duration::from_secs(10);
    let mut was_open = false;
    while !live.stop.load(Ordering::SeqCst) {
        // The menu is an experimental option: unless it is turned on, the controller is not
        // opened at all (dropping a device also lets go of any hold on it).
        if !live.menu_wanted.load(Ordering::SeqCst) {
            pads.clear();
            was_open = false;
            std::thread::sleep(Duration::from_millis(300));
            continue;
        }
        if last_scan.elapsed() > Duration::from_secs(2) {
            for (path, device) in find_pads(&pads) {
                pads.insert(path, Pad { device, grabbed: false, held: None, stick: (0, 0), hat: (0, 0) });
            }
            last_scan = Instant::now();
        }
        let open = live.menu_open.load(Ordering::SeqCst);
        if open != was_open {
            was_open = open;
            // While the menu is up the game gets nothing from the controller.
            for pad in pads.values_mut() {
                let result = if open { pad.device.grab() } else { pad.device.ungrab() };
                pad.grabbed = open && result.is_ok();
                pad.held = None;
            }
        }
        let now = Instant::now();
        let mut gone = Vec::new();
        let mut guide = false;
        let mut sends: Vec<&'static str> = Vec::new();
        for (path, pad) in pads.iter_mut() {
            if open && !pad.grabbed {
                pad.grabbed = pad.device.grab().is_ok();
            }
            let events: Vec<evdev::InputEvent> = match pad.device.fetch_events() {
                Ok(iter) => iter.collect(),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => Vec::new(),
                Err(_) => {
                    gone.push(path.clone());
                    continue;
                }
            };
            let mut direction_now: Option<Option<&'static str>> = None;
            for event in events {
                match event.destructure() {
                    evdev::EventSummary::Key(_, code, value) => {
                        let pressed = value == 1;
                        match code.0 {
                            BTN_MODE if pressed => guide = true,
                            _ if !open => {}
                            BTN_SOUTH | BTN_START if pressed => sends.push("accept"),
                            BTN_EAST if pressed => sends.push("back"),
                            BTN_DPAD_UP | BTN_DPAD_DOWN | BTN_DPAD_LEFT | BTN_DPAD_RIGHT => {
                                let dir = match code.0 {
                                    BTN_DPAD_UP => "up",
                                    BTN_DPAD_DOWN => "down",
                                    BTN_DPAD_LEFT => "left",
                                    _ => "right",
                                };
                                direction_now = Some(pressed.then_some(dir));
                            }
                            _ => {}
                        }
                    }
                    evdev::EventSummary::AbsoluteAxis(_, code, value) => {
                        match code.0 {
                            ABS_X => pad.stick.0 = value,
                            ABS_Y => pad.stick.1 = value,
                            ABS_HAT0X => pad.hat.0 = value,
                            ABS_HAT0Y => pad.hat.1 = value,
                            _ => continue,
                        }
                        if open {
                            direction_now = Some(hat_direction(pad.hat.0, pad.hat.1).or_else(|| stick_direction(pad.stick.0, pad.stick.1)));
                        }
                    }
                    _ => {}
                }
            }
            if !open {
                continue;
            }
            // A new direction fires at once and then repeats while held, as a menu expects.
            if let Some(dir) = direction_now {
                match (dir, pad.held) {
                    (Some(d), Some((h, _))) if d == h => {}
                    (Some(d), _) => {
                        sends.push(d);
                        pad.held = Some((d, now + Duration::from_millis(400)));
                    }
                    (None, _) => pad.held = None,
                }
            } else if let Some((d, at)) = pad.held {
                if now >= at {
                    sends.push(d);
                    pad.held = Some((d, now + Duration::from_millis(130)));
                }
            }
        }
        for path in gone {
            paths::applog(&format!("overlay: controller {} went away", path.display()));
            pads.remove(&path);
        }
        if guide {
            crate::overlay::toggle_menu(&app);
        }
        for what in sends {
            send_event("overlay-input", Value::String(what.to_string()));
        }
        std::thread::sleep(Duration::from_millis(4));
    }
    for pad in pads.values_mut() {
        if pad.grabbed {
            let _ = pad.device.ungrab();
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Statistics

/// Frame times gamescope publishes for MangoHud: one message per app frame on a System V queue.
/// Layout (packed, after the 8-byte message type): version u32, pid u32, app_frametime_ns u64,
/// fsr u8, sharpness u8, visible_frametime_ns u64, latency_ns u64, ... A value of u64::MAX means
/// "not this message".
fn frame_queue(frames: Arc<Mutex<Vec<(u64, Instant)>>>, live: Arc<Live>) {
    unsafe {
        let key = libc::ftok(c"mangoapp".as_ptr(), 65);
        let queue = libc::msgget(key, 0o666 | libc::IPC_CREAT);
        if queue < 0 {
            paths::applog("overlay: can't open gamescope's frame-time queue; no FPS");
            return;
        }
        #[repr(C)]
        struct Raw {
            mtype: libc::c_long,
            data: [u8; 1016],
        }
        let mut raw = Raw { mtype: 0, data: [0; 1016] };
        while !live.stop.load(Ordering::SeqCst) {
            let n = libc::msgrcv(queue, &mut raw as *mut Raw as *mut libc::c_void, 1016, 1, libc::IPC_NOWAIT | libc::MSG_NOERROR);
            if n < 0 {
                std::thread::sleep(Duration::from_millis(3));
                continue;
            }
            if n < 26 {
                continue;
            }
            let app_frametime = u64::from_le_bytes(raw.data[8..16].try_into().unwrap());
            if app_frametime != u64::MAX && app_frametime > 0 {
                let mut f = frames.lock().unwrap();
                f.push((app_frametime, Instant::now()));
                if f.len() > 2048 {
                    let cutoff = Instant::now() - Duration::from_secs(2);
                    f.retain(|(_, at)| *at > cutoff);
                }
            }
        }
    }
}

fn read_number(path: &Path) -> Option<f64> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

/// /proc/stat: total and idle jiffies.
fn cpu_times() -> Option<(u64, u64)> {
    let text = std::fs::read_to_string("/proc/stat").ok()?;
    let line = text.lines().next()?;
    let values: Vec<u64> = line.split_whitespace().skip(1).filter_map(|v| v.parse().ok()).collect();
    if values.len() < 4 {
        return None;
    }
    let idle = values[3] + values.get(4).copied().unwrap_or(0);
    Some((values.iter().sum(), idle))
}

fn memory() -> (Option<u64>, Option<u64>) {
    let Ok(text) = std::fs::read_to_string("/proc/meminfo") else { return (None, None) };
    let kb = |key: &str| text.lines().find(|l| l.starts_with(key)).and_then(|l| l.split_whitespace().nth(1)).and_then(|v| v.parse::<u64>().ok()).map(|v| v * 1024);
    let total = kb("MemTotal:");
    let available = kb("MemAvailable:");
    (total.zip(available).map(|(t, a)| t.saturating_sub(a)), total)
}

/// The CPU temperature sensor: Tctl/Tdie on AMD (k10temp, zenpower), "Package id 0" on Intel.
fn find_cpu_temp() -> Option<PathBuf> {
    let hwmons = std::fs::read_dir("/sys/class/hwmon").ok()?;
    let mut fallback = None;
    for entry in hwmons.flatten() {
        let dir = entry.path();
        let name = std::fs::read_to_string(dir.join("name")).unwrap_or_default().trim().to_string();
        if !["k10temp", "zenpower", "coretemp", "cpu_thermal", "soc_thermal"].contains(&name.as_str()) {
            continue;
        }
        for i in 1..16 {
            let input = dir.join(format!("temp{i}_input"));
            if !input.exists() {
                continue;
            }
            let label = std::fs::read_to_string(dir.join(format!("temp{i}_label"))).unwrap_or_default().trim().to_string();
            if ["Tctl", "Tdie", "Package id 0"].contains(&label.as_str()) {
                return Some(input);
            }
            fallback.get_or_insert(input);
        }
    }
    fallback
}

enum Gpu {
    /// amdgpu's sysfs: busy percent, VRAM, and its hwmon temperature.
    Amd { device: PathBuf, temp: Option<PathBuf> },
    Nvidia(Nvml),
    /// Any other GPU (Intel above all): the kernel's per-program accounting.
    Drm(DrmUsage),
    None,
}

impl Gpu {
    fn find() -> Self {
        let Ok(cards) = std::fs::read_dir("/sys/class/drm") else { return Gpu::None };
        let mut best = Gpu::None;
        let mut cards_seen = false;
        for entry in cards.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if !name.starts_with("card") || name.contains('-') {
                continue;
            }
            let device = entry.path().join("device");
            cards_seen = true;
            let vendor = std::fs::read_to_string(device.join("vendor")).unwrap_or_default().trim().to_lowercase();
            match vendor.as_str() {
                "0x1002" if device.join("gpu_busy_percent").exists() => {
                    let temp = card_temp(&device);
                    return Gpu::Amd { device, temp };
                }
                "0x10de" => {
                    if let Some(nvml) = Nvml::load() {
                        best = Gpu::Nvidia(nvml);
                    }
                }
                _ => {}
            }
        }
        if matches!(best, Gpu::None) && cards_seen {
            best = Gpu::Drm(DrmUsage::default());
        }
        best
    }

    fn describe(&self) -> &'static str {
        match self {
            Gpu::Amd { .. } => "GPU load, memory and temperature: the amdgpu driver (sysfs).",
            Gpu::Nvidia(_) => "GPU load, memory and temperature: the NVIDIA driver (NVML).",
            Gpu::Drm(_) => "GPU load and memory: the kernel's per-program GPU accounting, added up over your running programs. Integrated GPUs have no temperature sensor of their own.",
            Gpu::None => "GPU: no graphics card found under /sys/class/drm.",
        }
    }

    /// (load %, temperature °C, (VRAM used, total)).
    fn read(&mut self) -> (Option<f32>, Option<f32>, Option<(u64, Option<u64>)>) {
        match self {
            Gpu::Amd { device, temp } => {
                let load = read_number(&device.join("gpu_busy_percent")).map(|v| v as f32);
                let used = read_number(&device.join("mem_info_vram_used")).map(|v| v as u64);
                let total = read_number(&device.join("mem_info_vram_total")).map(|v| v as u64);
                let t = temp.as_ref().and_then(|p| read_number(p)).map(|v| (v / 1000.0) as f32);
                (load, t, used.map(|u| (u, total)))
            }
            Gpu::Nvidia(nvml) => {
                let (load, temp, memory) = nvml.read();
                (load, temp, memory.map(|(used, total)| (used, Some(total))))
            }
            Gpu::Drm(usage) => {
                let (load, temp, memory) = usage.sample();
                (load, temp, memory.map(|used| (used, None)))
            }
            Gpu::None => (None, None, None),
        }
    }
}

// ---------------------------------------------------------------------------------------------
// GPU load from the kernel's per-program accounting (DRM fdinfo)
//
// Intel's drivers publish no whole-GPU load figure a normal user may read. What every modern DRM
// driver does publish is how long each *client* (an open GPU device file) kept each engine busy,
// in /proc/<pid>/fdinfo/<fd>. Adding that up over the user's programs gives the GPU's load, the
// way `gputop` and `nvtop` do it. Two forms exist: busy nanoseconds (`drm-engine-<name>`, used
// by i915, amdgpu and most others) measured against wall time, and busy cycles with a running
// total (`drm-cycles-<name>` and `drm-total-cycles-<name>`, used by xe).

/// One GPU client as its fdinfo describes it.
#[derive(Debug, Default, Clone, PartialEq)]
struct DrmClient {
    /// PCI address of the GPU, e.g. `0000:00:02.0`.
    pdev: String,
    id: u64,
    /// Engine name to busy nanoseconds.
    busy_ns: HashMap<String, u64>,
    /// Engine name to (busy cycles, total cycles).
    cycles: HashMap<String, (u64, u64)>,
    /// Engines that come in several instances report how many.
    capacity: HashMap<String, u64>,
    /// Bytes of memory resident on behalf of this client, all regions together.
    memory: u64,
}

/// Parse one fdinfo file. None when it does not describe a DRM client.
fn parse_fdinfo(text: &str) -> Option<DrmClient> {
    let mut client = DrmClient::default();
    let mut has_id = false;
    let mut resident = None::<u64>;
    let mut legacy_memory = None::<u64>;
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else { continue };
        let Some(key) = key.trim().strip_prefix("drm-") else { continue };
        let mut parts = value.split_whitespace();
        let first = parts.next().unwrap_or("");
        let number = first.parse::<u64>().ok();
        let bytes = || {
            let scale = match parts.clone().next() {
                Some("KiB") => 1 << 10,
                Some("MiB") => 1 << 20,
                Some("GiB") => 1 << 30,
                _ => 1,
            };
            number.map(|n| n.saturating_mul(scale))
        };
        if key == "client-id" {
            client.id = number?;
            has_id = true;
        } else if key == "pdev" {
            client.pdev = first.to_string();
        } else if let Some(engine) = key.strip_prefix("engine-capacity-") {
            client.capacity.insert(engine.to_string(), number.unwrap_or(1).max(1));
        } else if let Some(engine) = key.strip_prefix("engine-") {
            client.busy_ns.insert(engine.to_string(), number.unwrap_or(0));
        } else if let Some(engine) = key.strip_prefix("total-cycles-") {
            client.cycles.entry(engine.to_string()).or_default().1 = number.unwrap_or(0);
        } else if let Some(engine) = key.strip_prefix("cycles-") {
            client.cycles.entry(engine.to_string()).or_default().0 = number.unwrap_or(0);
        } else if key.starts_with("resident-") {
            resident = Some(resident.unwrap_or(0) + bytes().unwrap_or(0));
        } else if key.starts_with("memory-") {
            legacy_memory = Some(legacy_memory.unwrap_or(0) + bytes().unwrap_or(0));
        }
    }
    client.memory = resident.or(legacy_memory).unwrap_or(0);
    has_id.then_some(client)
}

/// How busy one client kept each engine between two samples, as a fraction of the engine.
fn drm_busy(before: &DrmClient, after: &DrmClient, wall_ns: u64) -> HashMap<String, f64> {
    let mut busy = HashMap::new();
    for (engine, (cycles, total)) in &after.cycles {
        let Some((cycles0, total0)) = before.cycles.get(engine) else { continue };
        let span = total.saturating_sub(*total0);
        if span > 0 {
            busy.insert(engine.clone(), cycles.saturating_sub(*cycles0) as f64 / span as f64);
        }
    }
    if wall_ns > 0 {
        for (engine, ns) in &after.busy_ns {
            let Some(ns0) = before.busy_ns.get(engine) else { continue };
            busy.insert(engine.clone(), ns.saturating_sub(*ns0) as f64 / wall_ns as f64);
        }
    }
    for (engine, share) in busy.iter_mut() {
        *share /= after.capacity.get(engine).copied().unwrap_or(1) as f64;
    }
    busy
}

/// Samples every DRM client the user's programs hold.
#[derive(Default)]
struct DrmUsage {
    /// (pid, fd) pairs that were GPU device files at the last scan.
    fds: Vec<(u32, u32)>,
    scanned: Option<Instant>,
    last: HashMap<(String, u64), (DrmClient, Instant)>,
    /// GPU (by PCI address) to its temperature sensor, looked up once.
    temps: HashMap<String, Option<PathBuf>>,
}

impl DrmUsage {
    /// How often /proc is searched for new GPU clients; known ones are read every sample.
    const RESCAN: Duration = Duration::from_secs(3);

    /// Every open GPU device file among the processes we may look into (our own user's).
    fn scan() -> Vec<(u32, u32)> {
        let mut found = Vec::new();
        let Ok(procs) = std::fs::read_dir("/proc") else { return found };
        for entry in procs.flatten() {
            let Some(pid) = entry.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else { continue };
            let Ok(fds) = std::fs::read_dir(entry.path().join("fd")) else { continue };
            for fd in fds.flatten() {
                let Some(number) = fd.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else { continue };
                if std::fs::read_link(fd.path()).is_ok_and(|target| target.starts_with("/dev/dri")) {
                    found.push((pid, number));
                }
            }
        }
        found
    }

    /// (load %, temperature °C, memory in use) of the busiest GPU. Load is None until a client
    /// has been seen twice.
    fn sample(&mut self) -> (Option<f32>, Option<f32>, Option<u64>) {
        if self.scanned.is_none_or(|at| at.elapsed() >= Self::RESCAN) {
            self.fds = Self::scan();
            self.scanned = Some(Instant::now());
        }
        let mut now: HashMap<(String, u64), (DrmClient, Instant)> = HashMap::new();
        self.fds.retain(|(pid, fd)| {
            let Ok(text) = std::fs::read_to_string(format!("/proc/{pid}/fdinfo/{fd}")) else { return false };
            let Some(client) = parse_fdinfo(&text) else { return false };
            // A program often holds several descriptors for one client: count it once.
            now.entry((client.pdev.clone(), client.id)).or_insert((client, Instant::now()));
            true
        });
        // Per GPU: each engine's load, and the memory its clients hold.
        let mut engines: HashMap<&str, HashMap<String, f64>> = HashMap::new();
        let mut memory: HashMap<&str, u64> = HashMap::new();
        let mut measured = false;
        for (key, (client, at)) in &now {
            *memory.entry(client.pdev.as_str()).or_default() += client.memory;
            let Some((before, at0)) = self.last.get(key) else { continue };
            measured = true;
            let wall_ns = at.duration_since(*at0).as_nanos() as u64;
            let gpu = engines.entry(client.pdev.as_str()).or_default();
            for (engine, share) in drm_busy(before, client, wall_ns) {
                *gpu.entry(engine).or_default() += share;
            }
        }
        // A GPU's load is its busiest engine's (for a game, the render engine).
        let load = |pdev: &str| engines.get(pdev).and_then(|e| e.values().copied().reduce(f64::max)).unwrap_or(0.0);
        let busiest = memory.keys().copied().max_by(|a, b| {
            load(a).total_cmp(&load(b)).then(memory[a].cmp(&memory[b]))
        });
        let result = match busiest {
            Some(pdev) => {
                let sensor = self.temps.entry(pdev.to_string()).or_insert_with(|| card_temp(&Path::new("/sys/bus/pci/devices").join(pdev)));
                let temp = sensor.as_ref().and_then(|p| read_number(p)).map(|v| (v / 1000.0) as f32);
                (measured.then(|| (load(pdev) * 100.0).clamp(0.0, 100.0) as f32), temp, Some(memory[pdev]))
            }
            None => (None, None, None),
        };
        self.last = now;
        result
    }
}

/// A graphics card's own temperature sensor, if its driver has one: "edge" on AMD, "pkg" on
/// Intel's discrete cards, else the first there is. Integrated GPUs have none.
fn card_temp(device: &Path) -> Option<PathBuf> {
    let mut preferred = None;
    let mut any = None;
    for hw in std::fs::read_dir(device.join("hwmon")).ok()?.flatten() {
        for i in 1..6 {
            let input = hw.path().join(format!("temp{i}_input"));
            if !input.exists() {
                continue;
            }
            let label = std::fs::read_to_string(hw.path().join(format!("temp{i}_label"))).unwrap_or_default();
            if ["edge", "pkg"].contains(&label.trim()) {
                preferred.get_or_insert(input.clone());
            }
            any.get_or_insert(input);
        }
    }
    preferred.or(any)
}

/// NVIDIA's management library, loaded from the driver when present.
struct Nvml {
    device: *mut libc::c_void,
    temperature: unsafe extern "C" fn(*mut libc::c_void, u32, *mut u32) -> i32,
    utilization: unsafe extern "C" fn(*mut libc::c_void, *mut [u32; 2]) -> i32,
    memory: unsafe extern "C" fn(*mut libc::c_void, *mut [u64; 3]) -> i32,
}

unsafe impl Send for Nvml {}

impl Nvml {
    fn load() -> Option<Self> {
        unsafe {
            let lib = libc::dlopen(c"libnvidia-ml.so.1".as_ptr(), libc::RTLD_NOW);
            if lib.is_null() {
                return None;
            }
            macro_rules! sym {
                ($name:literal, $t:ty) => {{
                    let p = libc::dlsym(lib, $name.as_ptr());
                    if p.is_null() {
                        return None;
                    }
                    std::mem::transmute::<*mut libc::c_void, $t>(p)
                }};
            }
            let init = sym!(c"nvmlInit_v2", unsafe extern "C" fn() -> i32);
            let by_index = sym!(c"nvmlDeviceGetHandleByIndex_v2", unsafe extern "C" fn(u32, *mut *mut libc::c_void) -> i32);
            let temperature = sym!(c"nvmlDeviceGetTemperature", unsafe extern "C" fn(*mut libc::c_void, u32, *mut u32) -> i32);
            let utilization = sym!(c"nvmlDeviceGetUtilizationRates", unsafe extern "C" fn(*mut libc::c_void, *mut [u32; 2]) -> i32);
            let memory = sym!(c"nvmlDeviceGetMemoryInfo", unsafe extern "C" fn(*mut libc::c_void, *mut [u64; 3]) -> i32);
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

fn stats(_app: AppHandle, live: Arc<Live>) {
    let frames = Arc::new(Mutex::new(Vec::new()));
    {
        let (frames, live) = (frames.clone(), live.clone());
        let _ = std::thread::Builder::new().name("overlay-frames".into()).spawn(move || frame_queue(frames, live));
    }
    let mut gpu = Gpu::find();
    let cpu_temp = find_cpu_temp();
    let notes = vec![
        "FPS: gamescope's frame timings.".to_string(),
        gpu.describe().to_string(),
        match &cpu_temp {
            Some(p) => format!("CPU temperature: {}.", p.display()),
            None => "CPU temperature: no sensor found under /sys/class/hwmon (k10temp, zenpower or coretemp).".to_string(),
        },
        "CPU load and RAM: /proc.".to_string(),
    ];
    paths::applog(&format!("overlay: stats sources: {}", notes.join(" ")));
    let mut last_cpu = cpu_times();
    let mut last = Stats::default();
    while !live.stop.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(1000));
        if live.stop.load(Ordering::SeqCst) {
            break;
        }
        let mut stats = Stats { notes: notes.clone(), ..Default::default() };
        if let (Some((total0, idle0)), Some((total1, idle1))) = (last_cpu, cpu_times()) {
            let total = total1.saturating_sub(total0);
            if total > 0 {
                stats.cpu = Some((100.0 * (1.0 - idle1.saturating_sub(idle0) as f64 / total as f64)) as f32);
            }
            last_cpu = Some((total1, idle1));
        }
        let (used, total) = memory();
        stats.ram_used = used;
        stats.ram_total = total;
        stats.cpu_temp = cpu_temp.as_ref().and_then(|p| read_number(p)).map(|v| (v / 1000.0) as f32);
        let (load, temp, vram) = gpu.read();
        stats.gpu = load;
        stats.gpu_temp = temp;
        if let Some((used, total)) = vram {
            stats.vram_used = Some(used);
            stats.vram_total = total;
        }
        {
            let mut f = frames.lock().unwrap();
            let cutoff = Instant::now() - Duration::from_millis(1500);
            f.retain(|(_, at)| *at > cutoff);
            if !f.is_empty() {
                let mean_ns = f.iter().map(|(ns, _)| *ns as f64).sum::<f64>() / f.len() as f64;
                stats.frame_ms = Some((mean_ns / 1e6) as f32);
                stats.fps = Some((1e9 / mean_ns) as f32);
            } else {
                stats.fps_note = Some("No frames seen from gamescope yet.".into());
            }
        }
        crate::overlay::note_stats(&stats);
        if stats != last {
            send_event("overlay-stats", serde_json::to_value(&stats).unwrap_or(Value::Null));
            last = stats;
        }
    }
}

// ---------------------------------------------------------------------------------------------
// X11 helpers

/// Minimize every top-level window of a process (the gamescope window on an X11 desktop).
fn x11_iconify_windows_of(pid: u32) {
    use x11::xlib;
    unsafe {
        let display = xlib::XOpenDisplay(std::ptr::null());
        if display.is_null() {
            return;
        }
        let screen = xlib::XDefaultScreen(display);
        let root = xlib::XRootWindow(display, screen);
        let pid_atom = xlib::XInternAtom(display, c"_NET_WM_PID".as_ptr(), 0);
        let mut root_ret = 0;
        let mut parent = 0;
        let mut children: *mut xlib::Window = std::ptr::null_mut();
        let mut count = 0u32;
        if xlib::XQueryTree(display, root, &mut root_ret, &mut parent, &mut children, &mut count) != 0 && !children.is_null() {
            for i in 0..count as usize {
                let window = *children.add(i);
                let mut actual_type = 0;
                let mut actual_format = 0;
                let mut items = 0;
                let mut after = 0;
                let mut prop: *mut u8 = std::ptr::null_mut();
                let ok = xlib::XGetWindowProperty(display, window, pid_atom, 0, 1, 0, xlib::XA_CARDINAL, &mut actual_type, &mut actual_format, &mut items, &mut after, &mut prop);
                if ok == 0 && !prop.is_null() {
                    if items == 1 && *(prop as *const u32) == pid {
                        xlib::XIconifyWindow(display, window, screen);
                    }
                    xlib::XFree(prop as *mut libc::c_void);
                }
            }
            xlib::XFree(children as *mut libc::c_void);
        }
        xlib::XFlush(display);
        xlib::XCloseDisplay(display);
    }
}

// ---------------------------------------------------------------------------------------------
// The helper process

/// The helper side: the state the launcher sent last, and the line to it.
pub mod helper {
    use super::*;

    pub struct Args {
        pub socket: PathBuf,
        pub width: u32,
        pub height: u32,
        pub command: Vec<String>,
    }

    struct Link {
        to_launcher: Mutex<Option<std::sync::mpsc::Sender<String>>>,
        state: Mutex<Option<Value>>,
    }

    static LINK: OnceLock<Link> = OnceLock::new();

    /// `open-launcher --overlay-helper <socket> --size WxH -- <game command...>`
    pub fn args() -> Option<Args> {
        let argv: Vec<String> = std::env::args().collect();
        let at = argv.iter().position(|a| a == "--overlay-helper")?;
        let socket = PathBuf::from(argv.get(at + 1)?);
        let mut size = (1920u32, 1080u32);
        let mut i = at + 2;
        while i < argv.len() && argv[i] != "--" {
            if argv[i] == "--size" {
                if let Some((w, h)) = argv.get(i + 1).and_then(|s| s.split_once('x')) {
                    size = (w.parse().unwrap_or(size.0), h.parse().unwrap_or(size.1));
                }
                i += 2;
            } else {
                i += 1;
            }
        }
        let command: Vec<String> = argv.get(i + 1..).map(|c| c.to_vec()).unwrap_or_default();
        (!command.is_empty()).then_some(Args { socket, width: size.0, height: size.1, command })
    }

    pub fn active() -> bool {
        LINK.get().is_some()
    }

    pub fn state() -> Option<Value> {
        LINK.get()?.state.lock().unwrap().clone()
    }

    /// Send a command to the launcher. Returns false when we are not the helper.
    pub fn send(message: Value) -> bool {
        let Some(link) = LINK.get() else { return false };
        match link.to_launcher.lock().unwrap().as_ref() {
            Some(tx) => tx.send(message.to_string()).is_ok(),
            None => true,
        }
    }

    unsafe extern "C" {
        fn gdk_x11_window_get_xid(window: *mut gtk::gdk::ffi::GdkWindow) -> libc::c_ulong;
    }

    /// Mark (or unmark) our window as a gamescope overlay, and keep it out of focus so the game
    /// keeps keyboard and mouse; the controller reaches us through the launcher.
    fn set_overlay_properties(xid: libc::c_ulong, overlay: bool) {
        use x11::xlib;
        unsafe {
            let display = xlib::XOpenDisplay(std::ptr::null());
            if display.is_null() {
                return;
            }
            for (name, value) in [(c"GAMESCOPE_EXTERNAL_OVERLAY", overlay as u32), (c"GAMESCOPE_NO_FOCUS", 1u32)] {
                let atom = xlib::XInternAtom(display, name.as_ptr(), 0);
                xlib::XChangeProperty(display, xid, atom, xlib::XA_CARDINAL, 32, xlib::PropModeReplace, &value as *const u32 as *const u8, 1);
            }
            xlib::XFlush(display);
            xlib::XCloseDisplay(display);
        }
    }

    fn window_xid(window: &tauri::WebviewWindow) -> Option<libc::c_ulong> {
        use glib::prelude::ObjectExt;
        use glib::translate::ToGlibPtr;
        use gtk::prelude::WidgetExt;
        let gtk_window = window.gtk_window().ok()?;
        let gdk_window = gtk_window.window()?;
        // Only an X11 window has an X11 id; asking a Wayland one would be a GDK error.
        if gdk_window.type_().name() != "GdkX11Window" {
            paths::applog(&format!("overlay helper: window backend is {}, not X11", gdk_window.type_().name()));
            return None;
        }
        let ptr: *mut gtk::gdk::ffi::GdkWindow = gdk_window.to_glib_none().0;
        Some(unsafe { gdk_x11_window_get_xid(ptr) })
    }

    /// Runs this process as the overlay helper: starts the game, shows the overlay window inside
    /// gamescope, and relays between its webview and the launcher. Returns when the game exits.
    pub fn main(args: Args, context: tauri::Context<tauri::Wry>) {
        // The game gets the system's environment, not the AppImage's (see paths::host_env).
        let mut command = std::process::Command::new(&args.command[0]);
        command.args(&args.command[1..]);
        paths::host_env_std(&mut command);
        let mut game = match command.spawn() {
            Ok(child) => child,
            Err(e) => {
                paths::applog(&format!("overlay helper: can't start the game {:?}: {e}", args.command));
                std::process::exit(1);
            }
        };
        let game_pid = game.id();
        // Our own window must be an X11 client of gamescope (that is what the overlay property is
        // read from), whatever gamescope offers; the game was started before this and is not affected.
        unsafe {
            std::env::set_var("GDK_BACKEND", "x11");
            // How WebKit draws inside gamescope's X server is chosen by OPEN_LAUNCHER_OVERLAY_RENDER:
            // "gl" leaves WebKit's accelerated path alone, "software" turns compositing and the
            // DMA-BUF renderer off. Unset means the default picked below.
            // Default "gl": WebKit presents whole frames through GL, which gamescope composites
            // cleanly; software painting commits partial updates into a buffer gamescope samples
            // live, and the HUD tears and comes apart as it updates.
            let render = std::env::var("OPEN_LAUNCHER_OVERLAY_RENDER").unwrap_or_else(|_| "gl".into());
            if render == "software" {
                std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
                std::env::set_var("WEBKIT_DISABLE_COMPOSITING_MODE", "1");
            } else if render == "nodmabuf" {
                std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
            }
        }

        // The launcher may take a moment to listen; the game is already running meanwhile.
        let mut stream = None;
        for _ in 0..40 {
            if let Ok(s) = UnixStream::connect(&args.socket) {
                stream = Some(s);
                break;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        let (tx, rx) = std::sync::mpsc::channel::<String>();
        LINK.set(Link { to_launcher: Mutex::new(stream.is_some().then_some(tx)), state: Mutex::new(None) }).ok();
        let reader = stream.as_ref().and_then(|s| s.try_clone().ok());
        if let Some(mut writer) = stream {
            std::thread::spawn(move || {
                let _ = writeln!(writer, "{}", json!({ "hello": { "pid": game_pid } }));
                while let Ok(line) = rx.recv() {
                    if writeln!(writer, "{line}").is_err() {
                        break;
                    }
                }
            });
        } else {
            paths::applog("overlay helper: the launcher did not answer; the game runs without the overlay");
        }

        let (width, height) = (args.width, args.height);
        let app = tauri::Builder::default()
            .setup(move |app| {
                let window = tauri::WebviewWindowBuilder::new(app, "overlay", tauri::WebviewUrl::App("overlay.html".into()))
                    .title("Open Launcher overlay")
                    .transparent(true)
                    .decorations(false)
                    .shadow(false)
                    .always_on_top(true)
                    .skip_taskbar(true)
                    .resizable(false)
                    .focused(false)
                    .position(0.0, 0.0)
                    .inner_size(width as f64, height as f64)
                    .build()?;
                let xid = window_xid(&window);
                match xid {
                    Some(id) => {
                        set_overlay_properties(id, false);
                        paths::applog(&format!("overlay helper: window {id:#x} inside gamescope, {width}x{height}"));
                    }
                    None => paths::applog("overlay helper: no X11 window id; the window will not be treated as an overlay"),
                }
                if let Some(reader) = reader {
                    let handle = app.handle().clone();
                    std::thread::spawn(move || {
                        for line in BufReader::new(reader).lines().map_while(Result::ok) {
                            let Ok(msg) = serde_json::from_str::<Value>(&line) else { continue };
                            let (Some(event), Some(payload)) = (msg.get("event").and_then(|e| e.as_str()), msg.get("payload")) else { continue };
                            if event == "overlay-state" {
                                if let Some(link) = LINK.get() {
                                    *link.state.lock().unwrap() = Some(payload.clone());
                                }
                                let visible = payload.pointer("/menuOpen").and_then(|v| v.as_bool()).unwrap_or(false)
                                    || payload.pointer("/settings/showStats").and_then(|v| v.as_bool()).unwrap_or(false);
                                if let Some(id) = xid {
                                    set_overlay_properties(id, visible);
                                }
                            }
                            let _ = handle.emit_to("overlay", event, payload.clone());
                        }
                        paths::applog("overlay helper: lost the launcher");
                    });
                }
                Ok(())
            })
            .invoke_handler(tauri::generate_handler![
                crate::overlay::overlay_state,
                crate::overlay::overlay_set,
                crate::overlay::overlay_menu,
                crate::overlay::overlay_action,
                crate::overlay::overlay_allow_fps,
            ])
            .build(context);
        let app = match app {
            Ok(app) => app,
            Err(e) => {
                paths::applog(&format!("overlay helper: can't start: {e}"));
                let _ = game.wait();
                return;
            }
        };
        // The helper lives exactly as long as the game.
        let handle = app.handle().clone();
        std::thread::spawn(move || {
            let status = game.wait();
            paths::applog(&format!("overlay helper: game exited ({status:?})"));
            handle.exit(0);
        });
        app.run(|_, _| {});
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const XE: &str = "pos:\t0\nflags:\t02100002\ndrm-driver:\txe\ndrm-client-id:\t843\ndrm-pdev:\t0000:00:02.0\n\
drm-total-system:\t0\ndrm-resident-system:\t512 KiB\ndrm-total-gtt:\t40056 KiB\ndrm-resident-gtt:\t2 MiB\n\
drm-cycles-rcs:\t1000\ndrm-total-cycles-rcs:\t50000\ndrm-cycles-vcs:\t0\ndrm-total-cycles-vcs:\t50000\n\
drm-engine-capacity-vcs:\t2\n";
    const I915: &str = "drm-driver:\ti915\ndrm-pdev:\t0000:00:02.0\ndrm-client-id:\t7\n\
drm-engine-render:\t9288864723 ns\ndrm-engine-copy:\t2035071108 ns\ndrm-engine-video:\t0 ns\n\
drm-engine-capacity-video:\t2\ndrm-engine-video-enhance:\t0 ns\n";

    #[test]
    fn reads_drm_fdinfo() {
        let xe = parse_fdinfo(XE).unwrap();
        assert_eq!((xe.pdev.as_str(), xe.id), ("0000:00:02.0", 843));
        assert_eq!(xe.cycles["rcs"], (1000, 50000));
        assert_eq!(xe.capacity["vcs"], 2);
        assert_eq!(xe.memory, 512 * 1024 + 2 * 1024 * 1024);
        assert!(xe.busy_ns.is_empty());

        let i915 = parse_fdinfo(I915).unwrap();
        assert_eq!(i915.busy_ns["render"], 9288864723);
        assert_eq!(i915.busy_ns["video-enhance"], 0);
        assert_eq!(i915.capacity["video"], 2);
        assert!(!i915.busy_ns.contains_key("capacity-video"));

        // An ordinary file's fdinfo is not a GPU client.
        assert_eq!(parse_fdinfo("pos:\t0\nflags:\t0100000\nmnt_id:\t30\nino:\t5\n"), None);
    }

    #[test]
    fn drm_busy_is_a_share_of_the_engine() {
        // xe: busy cycles against the engine's own running total.
        let before = parse_fdinfo(XE).unwrap();
        let mut after = before.clone();
        after.cycles.insert("rcs".into(), (1000 + 7500, 50000 + 10000));
        after.cycles.insert("vcs".into(), (4000, 50000 + 10000));
        let busy = drm_busy(&before, &after, 1_000_000_000);
        assert!((busy["rcs"] - 0.75).abs() < 1e-9);
        // Two video engines: 40% of one is 20% of the pair.
        assert!((busy["vcs"] - 0.2).abs() < 1e-9);

        // i915: busy nanoseconds against wall time.
        let before = parse_fdinfo(I915).unwrap();
        let mut after = before.clone();
        *after.busy_ns.get_mut("render").unwrap() += 500_000_000;
        let busy = drm_busy(&before, &after, 1_000_000_000);
        assert!((busy["render"] - 0.5).abs() < 1e-9);
        assert_eq!(busy["copy"], 0.0);

        // A counter that restarted must not read as a huge load.
        let mut reset = before.clone();
        reset.busy_ns.insert("render".into(), 5);
        assert_eq!(drm_busy(&before, &reset, 1_000_000_000)["render"], 0.0);
    }

    /// Reads this machine's real GPU for a few seconds: `cargo test live_drm -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_drm_usage() {
        let started = Instant::now();
        let fds = DrmUsage::scan();
        println!("scan: {} GPU descriptors in {:?}", fds.len(), started.elapsed());
        // Through the same door the overlay uses, so this also shows which source the machine gets.
        let mut gpu = Gpu::find();
        println!("{}", gpu.describe());
        for _ in 0..8 {
            let started = Instant::now();
            let (load, temp, memory) = gpu.read();
            println!("load {load:?} %  temp {temp:?}  memory {:?} MiB  ({:?})", memory.map(|(used, _)| used >> 20), started.elapsed());
            std::thread::sleep(Duration::from_secs(1));
        }
    }

    #[test]
    fn apprun_only_for_our_own_appimage() {
        let dir = std::env::temp_dir().join(format!("ol-apprun-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("usr/bin")).unwrap();
        std::fs::write(dir.join("AppRun"), "#!/bin/sh\n").unwrap();
        // The Tauri AppImage: the binary sits in usr/bin, so AppRun is the way in.
        assert_eq!(helper_executable(Some(&dir), &dir.join("usr/bin/open-launcher")), dir.join("AppRun"));
        // The Electron AppImage: the core lives under resources/core, and that AppRun starts Electron.
        let core = dir.join("resources/core/open-launcher");
        assert_eq!(helper_executable(Some(&dir), &core), core);
        // No AppImage at all.
        assert_eq!(helper_executable(None, Path::new("/usr/bin/open-launcher")), PathBuf::from("/usr/bin/open-launcher"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
