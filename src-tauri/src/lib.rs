#![cfg_attr(windows, allow(dead_code, unused_imports, unreachable_code))]

mod adblock;
mod bridge;
mod browser;
mod chromium;
mod companion;
mod debrid;
#[cfg(feature = "dev-mcp")]
mod devmcp;
mod downloads;
mod extract;
mod library;
mod overlay;
#[cfg(target_os = "linux")]
mod overlay_linux;
#[cfg(windows)]
mod overlay_win;
mod paths;
mod proton;
mod settings;
mod saves;
mod steam;
mod sync;
mod store;

use std::collections::HashMap;
use std::sync::Mutex;

use serde::Serialize;
use tauri::{AppHandle, Emitter, EventTarget, LogicalPosition, Manager, RunEvent, WebviewUrl};

pub struct AppState {
    pub settings: Mutex<settings::Settings>,
    pub library: Mutex<Vec<library::Game>>,
    pub running: Mutex<HashMap<String, library::Running>>,
    pub downloads: Mutex<Vec<downloads::Download>>,
    pub aria2: Option<downloads::Aria2>,
    pub sync: Mutex<Option<std::sync::Arc<sync::Runtime>>>,
}

/// Send an event to the launcher UI only (never to the browser webview).
pub fn emit_ui<S: Serialize + Clone>(app: &AppHandle, event: &str, payload: S) {
    bridge::broadcast(event, &payload);
    let _ = app.emit_to(EventTarget::webview("main"), event, payload);
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // A panic anywhere is written down before anything else happens to it, so a crash on a
    // Windows machine leaves a trace in logs/launcher.log.
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current().name().unwrap_or("?").to_string();
        let message = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "(no message)".into());
        let location = info.location().map(|l| format!("{}:{}", l.file(), l.line())).unwrap_or_default();
        paths::applog(&format!("panic on thread '{thread}' at {location}: {message}"));
        default_hook(info);
    }));
    let context = tauri::generate_context!();
    #[cfg(target_os = "linux")]
    let helper = overlay_linux::helper::args().is_some();
    #[cfg(not(target_os = "linux"))]
    let helper = false;
    if !helper {
        paths::applog(&format!("Open Launcher {} (build {}) starting", env!("CARGO_PKG_VERSION"), env!("OPEN_LAUNCHER_BUILD")));
    }
    // Linux: gamescope starts this same binary as the overlay helper for a game (see overlay_linux.rs).
    #[cfg(target_os = "linux")]
    if let Some(args) = overlay_linux::helper::args() {
        overlay_linux::helper::main(args, context);
        return;
    }
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            paths::migrate_old_data();
            paths::ensure_dirs()?;
            // Both editions (Tauri and Electron) share ~/.openlauncher: only one may run.
            if !paths::lock_instance() {
                let message = "Open Launcher is already running (the Tauri or the Electron edition). Close it first.";
                eprintln!("OPEN_LAUNCHER_ALREADY_RUNNING");
                if !bridge::enabled() {
                    use tauri_plugin_dialog::{DialogExt, MessageDialogKind};
                    app.dialog().message(message).kind(MessageDialogKind::Error).title("Open Launcher").blocking_show();
                }
                std::process::exit(4);
            }
            let settings: settings::Settings = store::load(&paths::settings_file());
            std::fs::create_dir_all(&settings.library_path)?;
            let aria2 = match downloads::Aria2::spawn(&settings) {
                Ok(a) => Some(a),
                Err(e) => {
                    eprintln!("aria2 unavailable: {e}");
                    None
                }
            };
            app.manage(AppState {
                settings: Mutex::new(settings),
                library: Mutex::new(store::load(&paths::library_file())),
                running: Mutex::new(HashMap::new()),
                downloads: Mutex::new(store::load(&paths::downloads_file())),
                aria2,
                sync: Mutex::new(None),
            });

            if let Some((port, token)) = bridge::config() {
                // Electron edition: no window here; the UI talks to us over the bridge.
                tauri::async_runtime::spawn(bridge::serve(app.handle().clone(), port, token));
                bridge::exit_with_parent(app.handle().clone());
            } else {
                // A plain window with the UI as a child webview, so the browser can be a second
                // child webview in the same window.
                let window = tauri::window::WindowBuilder::new(app, "main")
                    .title("Open Launcher")
                    .inner_size(1280.0, 820.0)
                    .min_inner_size(960.0, 620.0)
                    .build()?;
                let size = window
                    .inner_size()?
                    .to_logical::<f64>(window.scale_factor()?);
                window.add_child(
                    tauri::webview::WebviewBuilder::new("main", WebviewUrl::App("index.html".into()))
                        .auto_resize(),
                    LogicalPosition::new(0.0, 0.0),
                    size,
                )?;
                tauri::async_runtime::spawn(companion::start(app.handle().clone()));
            }
            library::settle_prefixes(&app.state::<AppState>());
            #[cfg(feature = "dev-mcp")]
            devmcp::start(app.handle().clone());

            downloads::start(app.handle().clone());
            // Ad blocking is uBlock Origin Lite inside the bundled Chromium now; the old
            // built-in-webview blocker isn't started.
            {
                let handle = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    if let Err(e) = sync::apply_settings(&handle).await {
                        eprintln!("sync: {e}");
                        emit_ui(&handle, "sync-error", e);
                    }
                });
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            settings::get_settings,
            settings::save_settings,
            settings::system_info,
            overlay::overlay_state,
            overlay::overlay_set,
            overlay::overlay_menu,
            overlay::overlay_action,
            overlay::overlay_allow_fps,
            library::list_games,
            library::running_games,
            library::add_game,
            library::update_game,
            library::remove_game,
            library::scan_executables,
            library::game_executables,
            library::launch_game,
            library::run_in_prefix,
            library::stop_game,
            library::game_log,
            library::open_folder,
            proton::list_proton,
            proton::remove_proton,
            proton::proton_releases,
            proton::install_proton,
            downloads::list_downloads,
            downloads::add_download,
            downloads::pause_download,
            downloads::resume_download,
            downloads::cancel_download,
            downloads::clear_finished_downloads,
            downloads::extract_download,
            downloads::import_download,
            downloads::debrid_send,
            debrid::debrid_status,
            debrid::debrid_link,
            debrid::debrid_unlink,
            debrid::debrid_set_active,
            debrid::debrid_account,
            steam::steam_search,
            steam::steam_guess,
            steam::steam_apply,
            steam::steam_clear,
            steam::steam_info,
            saves::detect_saves,
            saves::set_save_paths,
            saves::add_save_folder,
            saves::push_saves_now,
            saves::open_save_backups,
            sync::sync_status,
            sync::sync_pair,
            sync::sync_unpair,
            sync::sync_dismiss,
            sync::sync_request_game,
            sync::sync_cancel_transfer,
            adblock::adblock_status,
            adblock::adblock_update,
            browser::browser_show,
            browser::browser_tabs,
            browser::browser_new_tab,
            browser::browser_close_tab,
            browser::browser_select_tab,
            browser::browser_toggle_tab_adblock,
            browser::browser_current_url,
            browser::browser_open_log,
            chromium::chromium_status,
            chromium::chromium_open,
            chromium::chromium_update,
            chromium::chromium_check_update,
            chromium::chromium_dock,
            chromium::chromium_download_in_browser,
            browser::browser_bounds,
            browser::browser_hide,
            browser::browser_navigate,
            browser::browser_action,
            browser::browser_clear_data,
        ])
        .build(context)
        .expect("error while building tauri application");

    app.run(|app, event| {
        if let RunEvent::ExitRequested { api, code, .. } = &event {
            if bridge::enabled() && code.is_none() {
                api.prevent_exit();
                return;
            }
        }
        if let RunEvent::Exit = event {
            if let Some(aria2) = app.state::<AppState>().aria2.as_ref() {
                aria2.kill();
            }
            sync::stop(&app.state::<AppState>());
            chromium::shutdown();
            overlay::shutdown(app);
        }
    });
}
