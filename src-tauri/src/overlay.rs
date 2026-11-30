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
//! - **Linux**: not wired yet. The plan is gamescope with mangoapp (MangoHud) drawing the HUD and
//!   the same `overlay.html` shown as a gamescope overlay window.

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
    /// Watch the controller's Guide button while a game runs, and open the menu when it is pressed.
    pub enabled: bool,
    /// Show the statistics as soon as a game starts. The menu can turn them on and off at any time.
    pub show_stats: bool,
    pub position: Corner,
    pub level: Level,
    /// Freeze the game while the menu is open. Windows hands controller input to every program
    /// that asks, so without this the menu's button presses reach the game too.
    pub pause_game: bool,
}

impl Default for OverlaySettings {
    fn default() -> Self {
        Self {
            enabled: true,
            show_stats: false,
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

/// Whether the overlay is turned on in the settings.
pub fn enabled(app: &AppHandle) -> bool {
    settings(app).enabled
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
    if !settings(app).enabled {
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
