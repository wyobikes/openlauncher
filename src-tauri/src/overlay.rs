//! The in-game overlay: a Steam-style menu on the controller's Guide button, and a statistics
//! HUD (FPS, CPU, GPU, memory) in a corner of the game.
//!
//! This file is the part every platform shares: the settings, the state the overlay webview
//! shows, and the commands it calls. The platform does the watching and drawing:
//!
//! - **Windows** (`overlay_win.rs`): the launcher follows the game's window with a transparent,
//!   click-through webview (`overlay.html`) floated on top of it. Frame times come from Intel's
//!   PresentMon, GPU load and memory from Windows' performance counters or NVML, CPU load and RAM
//!   from the system, temperatures from LibreHardwareMonitor when it is running.
//! - **Linux** (`overlay_linux.rs`): the game runs inside gamescope, and the same `overlay.html`
//!   is shown by a helper as a gamescope overlay window.

#![cfg_attr(not(windows), allow(dead_code))]

use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use tauri::{AppHandle, Manager};

use crate::AppState;

/// Which corner of the game the statistics sit in.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum Corner {
    #[default]
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

/// How much the statistics show.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    /// Frames per second only.
    Fps,
    /// FPS, CPU load, GPU load, RAM in use.
    #[default]
    Standard,
    /// FPS, CPU load and temperature, GPU load and temperature, VRAM in use, RAM in use.
    Full,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct OverlaySettings {
    /// Show the statistics while a game runs.
    pub show_stats: bool,
    /// Experimental, off unless asked for: watch the controller's Guide button while a game runs
    /// and open the menu when it is pressed. The menu has to take input away from the game and
    /// hand it back, which is the fragile part of the overlay; the statistics need none of it.
    pub guide_menu: bool,
    pub position: Corner,
    pub level: Level,
    /// Freeze the game while the menu is open. Windows hands controller input to every program
    /// that asks, so without this the menu's button presses reach the game too.
    pub pause_game: bool,
}

impl Default for OverlaySettings {
    fn default() -> Self {
        Self {
            show_stats: false,
            guide_menu: false,
            position: Corner::TopLeft,
            level: Level::Standard,
            pause_game: true,
        }
    }
}

/// One second's worth of readings. Anything the platform cannot measure is `None`, and the HUD
/// shows a dash for it rather than a wrong number.
#[derive(Serialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Stats {
    pub fps: Option<f32>,
    /// Average time between frames, in milliseconds.
    pub frame_ms: Option<f32>,
    /// Whole-system CPU load, percent.
    pub cpu: Option<f32>,
    pub cpu_temp: Option<f32>,
    /// GPU load, percent.
    pub gpu: Option<f32>,
    pub gpu_temp: Option<f32>,
    pub vram_used: Option<u64>,
    pub vram_total: Option<u64>,
    pub ram_used: Option<u64>,
    pub ram_total: Option<u64>,
    /// Why there is no FPS figure, when there is none (shown in the menu, not the HUD).
    pub fps_note: Option<String>,
    /// Where each figure comes from, or why it cannot be read on this machine (shown in the menu).
    pub notes: Vec<String>,
}

/// What the overlay webview needs to draw itself; sent on request and whenever it changes.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct OverlayState {
    pub game_id: String,
    pub game_name: String,
    pub settings: OverlaySettings,
    pub menu_open: bool,
    pub os: String,
}

struct Session {
    game_id: String,
    game_name: String,
    menu_open: bool,
}

static SESSION: Mutex<Option<Session>> = Mutex::new(None);

fn settings(app: &AppHandle) -> OverlaySettings {
    app.state::<AppState>().settings.lock().unwrap().overlay.clone()
}

fn current_state(app: &AppHandle) -> Option<OverlayState> {
    let session = SESSION.lock().unwrap();
    let s = session.as_ref()?;
    Some(OverlayState {
        game_id: s.game_id.clone(),
        game_name: s.game_name.clone(),
        settings: settings(app),
        menu_open: s.menu_open,
        os: std::env::consts::OS.to_string(),
    })
}

/// Whether there is anything for the overlay to do: statistics to show, or the menu to offer.
pub fn wanted(app: &AppHandle) -> bool {
    let settings = settings(app);
    settings.show_stats || settings.guide_menu
}

/// Whether the Guide button should be watched (the experimental menu is turned on).
pub fn menu_wanted(app: &AppHandle) -> bool {
    settings(app).guide_menu
}

/// Send an event to the overlay webview, wherever it lives: a window of this process on Windows,
/// the helper process inside gamescope on Linux.
pub fn emit_overlay<S: Serialize + Clone>(app: &AppHandle, event: &str, payload: S) {
    #[cfg(target_os = "linux")]
    {
        let _ = app;
        crate::overlay_linux::send_event(event, serde_json::to_value(payload).unwrap_or(serde_json::Value::Null));
    }
    #[cfg(not(target_os = "linux"))]
    {
        use tauri::Emitter;
        let _ = app.emit_to("overlay", event, payload);
    }
}

/// Tell the overlay webview the state changed (a no-op when there is no overlay window).
pub fn push_state(app: &AppHandle) {
    if let Some(state) = current_state(app) {
        emit_overlay(app, "overlay-state", state);
    }
}

/// On Linux this binary also runs as the overlay helper inside gamescope; its webview's commands
/// are forwarded to the launcher instead of being handled here.
fn forward(message: serde_json::Value) -> bool {
    #[cfg(target_os = "linux")]
    {
        crate::overlay_linux::helper::active() && crate::overlay_linux::helper::send(message)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = message;
        false
    }
}

/// Linux: the command prefix that runs the game inside gamescope with the overlay, if any.
pub fn launch_wrapper(app: &AppHandle) -> Option<Vec<String>> {
    #[cfg(target_os = "linux")]
    {
        crate::overlay_linux::launch_wrapper(app)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = app;
        None
    }
}

/// Called by the library when a tracked game has started.
pub fn game_started(app: &AppHandle, game_id: &str, game_name: &str, pid: u32) {
    if !wanted(app) {
        return;
    }
    {
        let mut session = SESSION.lock().unwrap();
        if session.is_some() {
            // One overlay at a time; a second game runs without one.
            return;
        }
        *session = Some(Session {
            game_id: game_id.to_string(),
            game_name: game_name.to_string(),
            menu_open: false,
        });
    }
    // A new session reports its temperature source afresh, even if it is the same as last time.
    DIAGNOSTICS.lock().unwrap().take();
    crate::paths::applog(&format!("overlay: starting for {game_name} (pid {pid})"));
    #[cfg(windows)]
    crate::overlay_win::start(app.clone(), game_id.to_string(), pid);
    #[cfg(target_os = "linux")]
    if !crate::overlay_linux::start(app.clone(), game_id.to_string(), pid) {
        // The game was not started inside gamescope (not installed), so there is nothing to draw on.
        SESSION.lock().unwrap().take();
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = pid;
        SESSION.lock().unwrap().take();
    }
}

/// Called by the library when a game has exited.
pub fn game_exited(app: &AppHandle, game_id: &str) {
    let ours = SESSION
        .lock()
        .unwrap()
        .as_ref()
        .is_some_and(|s| s.game_id == game_id);
    if !ours {
        return;
    }
    crate::paths::applog("overlay: game exited, taking the overlay down");
    #[cfg(windows)]
    crate::overlay_win::stop(app);
    #[cfg(target_os = "linux")]
    crate::overlay_linux::stop(app);
    let _ = app;
    SESSION.lock().unwrap().take();
}

/// The launcher is closing: let a frozen game go and take the overlay down.
pub fn shutdown(app: &AppHandle) {
    #[cfg(windows)]
    crate::overlay_win::stop(app);
    #[cfg(target_os = "linux")]
    crate::overlay_linux::stop(app);
    let _ = app;
    SESSION.lock().unwrap().take();
}

/// The Guide button was pressed: open the menu, or close it if it is open.
pub fn toggle_menu(app: &AppHandle) {
    if !menu_wanted(app) {
        return;
    }
    let open = {
        let mut session = SESSION.lock().unwrap();
        let Some(s) = session.as_mut() else { return };
        s.menu_open = !s.menu_open;
        s.menu_open
    };
    #[cfg(windows)]
    crate::overlay_win::set_menu_open(app, open);
    #[cfg(target_os = "linux")]
    crate::overlay_linux::set_menu_open(app, open);
    emit_overlay(app, "overlay-menu", open);
    push_state(app);
}

/// The platform side closed the menu by itself (another program took the foreground) and has
/// already put its own things back; this records it and tells the overlay's page.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn menu_closed(app: &AppHandle) {
    {
        let mut session = SESSION.lock().unwrap();
        let Some(s) = session.as_mut() else { return };
        s.menu_open = false;
    }
    emit_overlay(app, "overlay-menu", false);
    push_state(app);
}

/// Whether the statistics should be on screen right now.
pub fn stats_visible(app: &AppHandle) -> bool {
    settings(app).show_stats
}

/// Whether the game should be frozen while the menu is open.
pub fn pause_wanted(app: &AppHandle) -> bool {
    settings(app).pause_game
}

#[tauri::command]
pub fn overlay_state(app: AppHandle) -> Option<OverlayState> {
    #[cfg(target_os = "linux")]
    if crate::overlay_linux::helper::active() {
        return crate::overlay_linux::helper::state().and_then(|v| serde_json::from_value(v).ok());
    }
    current_state(&app)
}

/// The menu changed position, level or visibility, or the settings page did. Saved and applied
/// to the running overlay at once.
#[tauri::command]
pub fn overlay_set(app: AppHandle, settings: OverlaySettings) -> Result<OverlaySettings, String> {
    if forward(serde_json::json!({ "cmd": "set", "settings": settings })) {
        return Ok(settings);
    }
    let saved = {
        let state = app.state::<AppState>();
        let mut current = state.settings.lock().unwrap();
        current.overlay = settings.clone();
        current.clone()
    };
    crate::store::save(&crate::paths::settings_file(), &saved)?;
    crate::emit_ui(&app, "settings-changed", &saved);
    #[cfg(windows)]
    crate::overlay_win::settings_changed(&app);
    #[cfg(target_os = "linux")]
    crate::overlay_linux::settings_changed(&app);
    // The menu was turned off while it was open: close it, so the game gets its input back.
    if !saved.overlay.guide_menu {
        overlay_menu(app.clone(), false);
    }
    // Windows: statistics turned on from Settings while a game already runs without an overlay.
    // (On Linux the game has to be started inside gamescope, so that waits for the next launch.)
    #[cfg(windows)]
    if wanted(&app) && SESSION.lock().unwrap().is_none() {
        let running = {
            let state = app.state::<AppState>();
            let running = state.running.lock().unwrap();
            let games = state.library.lock().unwrap();
            running.iter().next().map(|(id, r)| (id.clone(), games.iter().find(|g| &g.id == id).map(|g| g.name.clone()).unwrap_or_default(), r.pid as u32))
        };
        if let Some((id, name, pid)) = running {
            game_started(&app, &id, &name, pid);
        }
    }
    push_state(&app);
    Ok(settings)
}

/// The overlay webview opened or closed the menu itself (B button, "Return to game").
#[tauri::command]
pub fn overlay_menu(app: AppHandle, open: bool) {
    if forward(serde_json::json!({ "cmd": "menu", "open": open })) {
        return;
    }
    let changed = {
        let mut session = SESSION.lock().unwrap();
        match session.as_mut() {
            Some(s) if s.menu_open != open => {
                s.menu_open = open;
                true
            }
            _ => false,
        }
    };
    if changed {
        #[cfg(windows)]
        crate::overlay_win::set_menu_open(&app, open);
        #[cfg(target_os = "linux")]
        crate::overlay_linux::set_menu_open(&app, open);
        emit_overlay(&app, "overlay-menu", open);
        push_state(&app);
    }
}

/// A menu item that the platform has to carry out.
#[tauri::command]
pub fn overlay_action(app: AppHandle, action: String) -> Result<(), String> {
    if forward(serde_json::json!({ "cmd": "action", "action": action })) {
        return Ok(());
    }
    match action.as_str() {
        "desktop" => {
            overlay_menu(app.clone(), false);
            #[cfg(windows)]
            crate::overlay_win::return_to_desktop(&app);
            #[cfg(target_os = "linux")]
            crate::overlay_linux::return_to_desktop(&app);
            Ok(())
        }
        other => Err(format!("Unknown overlay action {other}")),
    }
}

/// Windows: PresentMon needs the user in the "Performance Log Users" group (or an elevated
/// launcher) to read frame times. This asks Windows, with its own elevation prompt, to add them.
/// Takes effect at the next sign-in.
#[tauri::command]
pub async fn overlay_allow_fps() -> Result<String, String> {
    #[cfg(windows)]
    {
        crate::overlay_win::allow_fps().await
    }
    #[cfg(not(windows))]
    Err("Only needed on Windows.".into())
}

// ---------------------------------------------------------------------------------------------
// LibreHardwareMonitor's sensor page, and what the overlay last knew
//
// Kept here rather than in `overlay_win.rs` so the reading of that page can be tested on any
// platform, and so the developer build's diagnostics can report on it.

/// One temperature sensor from LibreHardwareMonitor's `data.json`.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct TempSensor {
    /// Such as `/intelcpu/0/temperature/0` or `/gpu-nvidia/0/temperature/0`.
    pub id: String,
    pub name: String,
    pub celsius: f32,
}

/// CPU temperature sensors worth showing, by the name LibreHardwareMonitor gives them, best first.
const CPU_SENSORS: [&str; 5] = ["CPU Package", "Core (Tctl/Tdie)", "CPU Die (average)", "Core Max", "CPU Core"];

pub fn preferred_cpu_sensor(name: &str) -> bool {
    CPU_SENSORS.contains(&name)
}

/// The number at the front of a value such as "45.0 °C" (or "45,0 °C" in some locales).
pub fn leading_number(text: &str) -> Option<f32> {
    let digits: String = text.trim().chars().take_while(|c| c.is_ascii_digit() || *c == '.' || *c == ',' || *c == '-').collect();
    digits.replace(',', ".").parse().ok()
}

/// Every temperature sensor in the page, in the order the page lists them. The page is a tree
/// of nodes `{Text, Value, Type, SensorId, Children}`; sensors carry `Type` and `SensorId`.
pub fn lhm_temperatures(root: &serde_json::Value) -> Vec<TempSensor> {
    fn walk(node: &serde_json::Value, found: &mut Vec<TempSensor>) {
        let text = |key: &str| node.get(key).and_then(|v| v.as_str()).unwrap_or("");
        if text("Type") == "Temperature" {
            if let Some(celsius) = leading_number(text("Value")) {
                found.push(TempSensor { id: text("SensorId").to_string(), name: text("Text").to_string(), celsius });
            }
        }
        for child in node.get("Children").and_then(|c| c.as_array()).into_iter().flatten() {
            walk(child, found);
        }
    }
    let mut found = Vec::new();
    walk(root, &mut found);
    found
}

/// (CPU °C, GPU °C) out of the sensors: the best-named CPU sensor, else the first one; the
/// GPU's "GPU Core", else its first one.
pub fn pick_temperatures(sensors: &[TempSensor]) -> (Option<f32>, Option<f32>) {
    let cpus: Vec<&TempSensor> = sensors.iter().filter(|s| s.id.contains("cpu")).collect();
    let gpus: Vec<&TempSensor> = sensors.iter().filter(|s| !s.id.contains("cpu") && s.id.contains("gpu")).collect();
    let cpu = CPU_SENSORS
        .iter()
        .find_map(|wanted| cpus.iter().find(|s| s.name == *wanted))
        .or(cpus.first())
        .map(|s| s.celsius);
    let gpu = gpus.iter().find(|s| s.name == "GPU Core").or(gpus.first()).map(|s| s.celsius);
    (cpu, gpu)
}

/// What the statistics thread last knew, for the log and the developer build's diagnostics.
#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Diagnostics {
    /// Where temperatures come from right now, or "none".
    pub temperature_source: String,
    /// Why there is no temperature source, or why its last reading failed.
    pub temperature_problem: Option<String>,
    /// The statistics last sent to the HUD.
    pub last_stats: Option<Stats>,
    /// When they were sent (seconds since 1970).
    pub last_stats_at: Option<u64>,
}

static DIAGNOSTICS: Mutex<Option<Diagnostics>> = Mutex::new(None);

pub fn diagnostics() -> Diagnostics {
    DIAGNOSTICS.lock().unwrap().clone().unwrap_or_default()
}

/// Record the temperature source and what is wrong with it. A problem is written to the log
/// when it changes, not every second.
pub fn note_temperature_source(source: &str, problem: Option<String>) {
    let mut guard = DIAGNOSTICS.lock().unwrap();
    let diag = guard.get_or_insert_with(Diagnostics::default);
    if diag.temperature_source != source || diag.temperature_problem != problem {
        match &problem {
            Some(why) => crate::paths::applog(&format!("overlay: temperatures from {source}: {why}")),
            None => crate::paths::applog(&format!("overlay: temperatures from {source}: working")),
        }
    }
    diag.temperature_source = source.to_string();
    diag.temperature_problem = problem;
}

pub fn note_stats(stats: &Stats) {
    let mut guard = DIAGNOSTICS.lock().unwrap();
    let diag = guard.get_or_insert_with(Diagnostics::default);
    diag.last_stats = Some(stats.clone());
    diag.last_stats_at = Some(crate::paths::now_secs());
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The shape of LibreHardwareMonitor's data.json, cut down.
    fn page() -> serde_json::Value {
        serde_json::json!({
            "id": 0, "Text": "Sensor", "Children": [{
                "id": 1, "Text": "DESKTOP", "Children": [
                    { "id": 2, "Text": "Intel Core i7-13700K", "Children": [
                        { "id": 3, "Text": "Load", "Children": [
                            { "id": 4, "Text": "CPU Total", "Value": "12.0 %", "Type": "Load", "SensorId": "/intelcpu/0/load/0", "Children": [] }
                        ]},
                        { "id": 5, "Text": "Temperatures", "Children": [
                            { "id": 6, "Text": "CPU Core #1", "Value": "51.0 °C", "Type": "Temperature", "SensorId": "/intelcpu/0/temperature/0", "Children": [] },
                            { "id": 7, "Text": "Core Max", "Value": "63,5 °C", "Type": "Temperature", "SensorId": "/intelcpu/0/temperature/20", "Children": [] },
                            { "id": 8, "Text": "CPU Package", "Value": "62.0 °C", "Type": "Temperature", "SensorId": "/intelcpu/0/temperature/21", "Children": [] }
                        ]}
                    ]},
                    { "id": 9, "Text": "Radeon RX 7900 XT", "Children": [
                        { "id": 10, "Text": "Temperatures", "Children": [
                            { "id": 11, "Text": "GPU Hot Spot", "Value": "71.0 °C", "Type": "Temperature", "SensorId": "/gpu-amd/0/temperature/1", "Children": [] },
                            { "id": 12, "Text": "GPU Core", "Value": "58.0 °C", "Type": "Temperature", "SensorId": "/gpu-amd/0/temperature/0", "Children": [] }
                        ]}
                    ]},
                    { "id": 13, "Text": "Samsung SSD", "Children": [
                        { "id": 14, "Text": "Temperature", "Value": "39.0 °C", "Type": "Temperature", "SensorId": "/nvme/0/temperature/0", "Children": [] }
                    ]}
                ]
            }]
        })
    }

    #[test]
    fn the_menu_is_off_unless_asked_for() {
        let fresh = OverlaySettings::default();
        assert!(!fresh.guide_menu && !fresh.show_stats);
        // Settings saved by earlier versions had one switch, "enabled", on by default. It is
        // gone: an old file must not turn the experimental menu on.
        let old: OverlaySettings = serde_json::from_str(r#"{"enabled":true,"showStats":true,"position":"top-right","level":"full","pauseGame":true}"#).unwrap();
        assert!(!old.guide_menu);
        assert!(old.show_stats);
        assert_eq!(old.position, Corner::TopRight);
        let on: OverlaySettings = serde_json::from_str(r#"{"guideMenu":true}"#).unwrap();
        assert!(on.guide_menu);
    }

    #[test]
    fn reads_libre_hardware_monitor_page() {
        let sensors = lhm_temperatures(&page());
        assert_eq!(sensors.len(), 6);
        assert_eq!(sensors[1], TempSensor { id: "/intelcpu/0/temperature/20".into(), name: "Core Max".into(), celsius: 63.5 });
        // The package sensor wins over the others whatever order the page lists them in; the
        // drive's temperature is nobody's.
        assert_eq!(pick_temperatures(&sensors), (Some(62.0), Some(58.0)));

        // Unknown names: the first sensor of each kind.
        let plain = vec![
            TempSensor { id: "/amdcpu/0/temperature/3".into(), name: "CCD1".into(), celsius: 44.0 },
            TempSensor { id: "/gpu-intel-integrated/0/temperature/0".into(), name: "GPU".into(), celsius: 50.0 },
        ];
        assert_eq!(pick_temperatures(&plain), (Some(44.0), Some(50.0)));

        // A page with no sensors (the server answers while still starting) gives nothing.
        assert_eq!(pick_temperatures(&lhm_temperatures(&serde_json::json!({ "Text": "Sensor", "Children": [] }))), (None, None));
        assert_eq!(leading_number("-3.5 °C"), Some(-3.5));
        assert_eq!(leading_number("n/a"), None);
    }
}
