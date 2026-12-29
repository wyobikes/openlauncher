use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use tauri::State;

use crate::{AppState, paths, store};

/// The window's look: blurred game artwork behind everything, or plain dark.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    #[default]
    Light,
    Dark,
}

/// How a game gets started.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Runner {
    /// umu-launcher: runs Proton inside the Steam Linux Runtime, no Steam needed.
    Umu,
    /// Call Proton's `proton` script directly (what the original Qt launcher does).
    Proton,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    pub library_path: PathBuf,
    /// Directory of the default Proton build (the folder containing the `proton` script).
    pub default_proton: Option<String>,
    pub default_runner: Runner,
    /// Steam-style launch options applied when a game has none of its own.
    pub default_launch_options: String,
    pub browser_home: String,
    /// When true, files the built-in browser wants to download are handed to aria2.
    /// When false, the browser downloads them itself; they're still extracted afterwards.
    pub send_browser_downloads_to_aria2: bool,
    pub delete_archive_after_extract: bool,
    pub max_concurrent_downloads: u32,
    pub connections_per_server: u32,
    /// Native ad blocking in the built-in browser.
    pub adblock_enabled: bool,
    /// Which linked debrid account to use (None = don't use debrid).
    pub debrid_provider: Option<crate::debrid::Provider>,
    /// Send magnet links to the debrid service instead of torrenting locally.
    pub debrid_for_magnets: bool,
    /// Send links to supported one-click hosters (1fichier, Mega, …) to the debrid service.
    pub debrid_for_hosters: bool,
    /// Bundled Syncthing for save sync and copying games between your machines.
    pub sync_enabled: bool,
    /// TCP (Syncthing) and UDP (discovery) port for sync.
    pub sync_port: u16,
    /// How this machine shows up on your other machines.
    pub device_name: String,
    /// The in-game overlay: Guide-button menu and statistics HUD.
    pub overlay: crate::overlay::OverlaySettings,
    pub theme: Theme,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            library_path: paths::default_library(),
            default_proton: None,
            default_runner: if paths::which_prefer_system("umu-run").is_some() {
                Runner::Umu
            } else {
                Runner::Proton
            },
            default_launch_options: String::new(),
            browser_home: "https://duckduckgo.com/".into(),
            send_browser_downloads_to_aria2: true,
            delete_archive_after_extract: false,
            max_concurrent_downloads: 3,
            connections_per_server: 8,
            adblock_enabled: true,
            debrid_provider: None,
            debrid_for_magnets: true,
            debrid_for_hosters: true,
            sync_enabled: false,
            sync_port: 9999,
            device_name: crate::sync::default_device_name(),
            overlay: Default::default(),
            theme: Theme::Light,
        }
    }
}

#[tauri::command]
pub fn get_settings(state: State<'_, AppState>) -> Settings {
    state.settings.lock().unwrap().clone()
}

#[tauri::command]
pub async fn save_settings(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    mut settings: Settings,
) -> Result<Settings, String> {
    std::fs::create_dir_all(&settings.library_path).map_err(|e| {
        format!(
            "Can't create library folder {}: {e}",
            settings.library_path.display()
        )
    })?;
    store::save(&paths::settings_file(), &settings)?;
    let changed_sync = {
        let c = state.settings.lock().unwrap();
        c.sync_enabled != settings.sync_enabled || c.sync_port != settings.sync_port || c.device_name != settings.device_name
    };
    if settings.sync_port < 1024 {
        return Err("Pick a sync port of 1024 or higher.".into());
    }
    if settings.device_name.trim().is_empty() {
        settings.device_name = crate::sync::default_device_name();
    }
    let (changed_limits, changed_adblock) = {
        let mut current = state.settings.lock().unwrap();
        // The debrid account is chosen in the debrid section, not by this form.
        settings.debrid_provider = current.debrid_provider;
        let changed = current.max_concurrent_downloads != settings.max_concurrent_downloads;
        let adblock = current.adblock_enabled != settings.adblock_enabled;
        *current = settings.clone();
        (changed, adblock)
    };
    store::save(&paths::settings_file(), &settings)?;
    if changed_adblock {
        crate::adblock::set_enabled(&app, settings.adblock_enabled);
    }
    if changed_sync {
        crate::sync::apply_settings(&app).await?;
    }
    if changed_limits {
        if let Some(aria2) = state.aria2.as_ref() {
            let _ = aria2
                .call(
                    "aria2.changeGlobalOption",
                    vec![serde_json::json!({
                        "max-concurrent-downloads": settings.max_concurrent_downloads.to_string()
                    })],
                )
                .await;
        }
    }
    Ok(settings)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemInfo {
    /// "linux" or "windows".
    os: String,
    version: String,
    /// Commit and build time, to tell builds of one version apart.
    build: String,
    /// The developer build's diagnostics server: its address, the command that connects to it,
    /// and what is wrong with it if anything. Null in the ordinary build.
    dev_server: Option<serde_json::Value>,
    umu_available: bool,
    aria2_available: bool,
    unrar_available: bool,
    seven_zip_available: bool,
    /// Linux: gamescope, which the in-game overlay runs games inside.
    gamescope_available: bool,
    base_dir: String,
    prefixes_dir: String,
    compat_tools_dir: String,
    downloads_dir: String,
}

#[tauri::command]
pub fn system_info(state: State<'_, AppState>) -> SystemInfo {
    SystemInfo {
        os: std::env::consts::OS.to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        build: env!("OPEN_LAUNCHER_BUILD").to_string(),
        #[cfg(feature = "dev-mcp")]
        dev_server: serde_json::to_value(crate::devmcp::info()).ok(),
        #[cfg(not(feature = "dev-mcp"))]
        dev_server: None,
        umu_available: paths::which_prefer_system("umu-run").is_some(),
        aria2_available: state.aria2.is_some(),
        unrar_available: paths::which("unrar").is_some(),
        seven_zip_available: paths::which("7z").is_some() || paths::which("7zz").is_some(),
        gamescope_available: paths::which("gamescope").is_some(),
        base_dir: paths::base().display().to_string(),
        prefixes_dir: paths::prefixes().display().to_string(),
        compat_tools_dir: paths::compat_tools().display().to_string(),
        downloads_dir: paths::downloads().display().to_string(),
    }
}
