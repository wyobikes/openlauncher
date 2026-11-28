//! The bundled browser: official open-source Chromium from Google's build server
//! (the build at the current stable version), installed automatically the first time it's
//! opened into `~/.openlauncher/chromium/`.
//!
//! It's an ordinary browser, not a remote-controlled one: no debugging port, nothing
//! injected into pages. It runs with its own profile and two extensions:
//! - uBlock Origin Lite (ad blocking);
//! - the Open Launcher companion (see companion.rs), which hands downloads and magnet
//!   links to the launcher the way download-manager extensions do.
//!
//! On Windows the browser window is docked inside the launcher's Browser page.
//! On Linux (Wayland) apps can't embed other apps' windows, so it's its own window.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tauri::{AppHandle, Manager};

use crate::{emit_ui, paths, AppState};

#[cfg(windows)]
const PLATFORM: (&str, &str) = ("Win_x64", "Windows");
#[cfg(not(windows))]
const PLATFORM: (&str, &str) = ("Linux_x64", "Linux");

#[cfg(windows)]
const ZIP: &str = "chrome-win.zip";
#[cfg(not(windows))]
const ZIP: &str = "chrome-linux.zip";

#[cfg(windows)]
const EXE: &str = "chrome-win/chrome.exe";
#[cfg(not(windows))]
const EXE: &str = "chrome-linux/chrome";

const SNAPSHOTS: &str = "https://commondatastorage.googleapis.com/chromium-browser-snapshots";

fn root() -> PathBuf {
    paths::base().join("chromium")
}
fn profile_dir() -> PathBuf {
    root().join("profile")
}
fn installed_file() -> PathBuf {
    root().join("installed.json")
}
pub fn browser_downloads() -> PathBuf {
    paths::downloads().join("browser")
}

#[derive(Serialize, Deserialize, Default, Clone)]
#[serde(rename_all = "camelCase")]
struct Installed {
    version: String,
    #[serde(default)]
    revision: u64,
    dir: PathBuf,
}

#[derive(Serialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct ChromiumStatus {
    /// "missing", "installing", "ready", "starting", "running" or "error".
    pub state: String,
    pub version: Option<String>,
    pub latest: Option<String>,
    pub progress: f64,
    pub message: Option<String>,
    pub adblock: bool,
    /// The browser window is docked in the launcher (Windows).
    pub docked: bool,
}

static STATUS: Mutex<Option<ChromiumStatus>> = Mutex::new(None);
static CHILD: Mutex<Option<std::process::Child>> = Mutex::new(None);
static BUSY: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn installed() -> Option<Installed> {
    let i: Installed = crate::store::load(&installed_file());
    (!i.version.is_empty() && i.dir.join(EXE).is_file()).then_some(i)
}

fn default_status() -> ChromiumStatus {
    ChromiumStatus {
        state: if installed().is_some() { "ready".into() } else { "missing".into() },
        version: installed().map(|i| i.version),
        ..Default::default()
    }
}

fn set_status(app: &AppHandle, f: impl FnOnce(&mut ChromiumStatus)) {
    let snapshot = {
        let mut guard = STATUS.lock().unwrap();
        let s = guard.get_or_insert_with(default_status);
        f(s);
        s.clone()
    };
    emit_ui(app, "chromium-status", snapshot);
}

fn is_running() -> bool {
    let mut child = CHILD.lock().unwrap();
    match child.as_mut() {
        Some(c) => match c.try_wait() {
            Ok(None) => true,
            _ => {
                *child = None;
                false
            }
        },
        None => false,
    }
}

// ---------------------------------------------------------------------------
// Install / update
// ---------------------------------------------------------------------------

fn client() -> reqwest::Client {
    reqwest::Client::builder().user_agent("open-launcher").build().expect("http client")
}

struct Release {
    version: String,
    revision: u64,
    url: String,
    md5: Option<Vec<u8>>,
}

/// The Chromium build that matches the current stable Chrome on this platform.
async fn latest_release() -> Result<Release, String> {
    let (folder, dash_platform) = PLATFORM;
    let releases: Value = client()
        .get(format!("https://chromiumdash.appspot.com/fetch_releases?channel=Stable&platform={dash_platform}&num=1"))
        .send()
        .await
        .map_err(|e| format!("Couldn't check for the browser: {e}"))?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    let version = releases[0]["version"].as_str().ok_or("No stable Chromium version found")?.to_string();
    let position = releases[0]["chromium_main_branch_position"].as_u64().ok_or("No stable Chromium position")?;

    // Builds exist for many (not all) revisions: take the newest one at or below stable.
    let digits = position.to_string();
    let mut revision = None;
    let mut prefix_len = digits.len().saturating_sub(1);
    while revision.is_none() && prefix_len >= 3 {
        let listing: Value = client()
            .get("https://www.googleapis.com/storage/v1/b/chromium-browser-snapshots/o")
            .query(&[
                ("prefix", format!("{folder}/{}", &digits[..prefix_len])),
                ("delimiter", "/".into()),
                ("fields", "prefixes".into()),
            ])
            .send()
            .await
            .map_err(|e| e.to_string())?
            .json()
            .await
            .map_err(|e| e.to_string())?;
        revision = listing["prefixes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|p| p.as_str()?.trim_end_matches('/').rsplit('/').next()?.parse::<u64>().ok())
            .filter(|r| *r <= position)
            .max();
        prefix_len -= 1;
    }
    let revision = revision.ok_or("No Chromium build found for the current stable version")?;
    let object = format!("{folder}/{revision}/{ZIP}");
    let meta: Value = client()
        .get(format!(
            "https://www.googleapis.com/storage/v1/b/chromium-browser-snapshots/o/{}",
            object.replace('/', "%2F")
        ))
        .query(&[("fields", "md5Hash,size")])
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    use base64::Engine;
    let md5 = meta["md5Hash"]
        .as_str()
        .and_then(|h| base64::engine::general_purpose::STANDARD.decode(h).ok());
    Ok(Release { version, revision, url: format!("{SNAPSHOTS}/{object}"), md5 })
}

async fn install(app: &AppHandle) -> Result<Installed, String> {
    set_status(app, |s| {
        s.state = "installing".into();
        s.progress = 0.0;
        s.message = Some("Checking the latest Chromium version…".into());
    });
    let release = latest_release().await?;
    std::fs::create_dir_all(root()).map_err(|e| e.to_string())?;
    let zip = root().join("download.zip");
    {
        use md5::{Digest, Md5};
        use tokio::io::AsyncWriteExt;
        let mut resp = client()
            .get(&release.url)
            .send()
            .await
            .and_then(|r| r.error_for_status())
            .map_err(|e| format!("Couldn't download Chromium: {e}"))?;
        let total = resp.content_length().unwrap_or(0);
        let mut file = tokio::fs::File::create(&zip).await.map_err(|e| e.to_string())?;
        let mut hasher = Md5::new();
        let (mut done, mut last) = (0u64, 0.0f64);
        while let Some(chunk) = resp.chunk().await.map_err(|e| format!("Download interrupted: {e}"))? {
            hasher.update(&chunk);
            file.write_all(&chunk).await.map_err(|e| e.to_string())?;
            done += chunk.len() as u64;
            let progress = if total > 0 { done as f64 / total as f64 } else { 0.0 };
            if progress - last > 0.01 {
                last = progress;
                set_status(app, |s| {
                    s.progress = progress;
                    s.message = Some(format!(
                        "Downloading Chromium {}: {} of {} MB",
                        release.version,
                        done / 1_048_576,
                        total / 1_048_576
                    ));
                });
            }
        }
        file.flush().await.map_err(|e| e.to_string())?;
        if let Some(expected) = &release.md5 {
            if hasher.finalize().as_slice() != expected.as_slice() {
                let _ = std::fs::remove_file(&zip);
                return Err("The Chromium download was corrupted (checksum mismatch). Try again.".into());
            }
        }
    }
    set_status(app, |s| s.message = Some("Unpacking Chromium…".into()));
    let dir = root().join(format!("r{}", release.revision));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    crate::extract::extract_raw(&zip, &dir).await?;
    let _ = std::fs::remove_file(&zip);
    if !dir.join(EXE).is_file() {
        return Err("The Chromium download didn't contain the browser program.".into());
    }
    let info = Installed { version: release.version.clone(), revision: release.revision, dir: dir.clone() };
    crate::store::save(&installed_file(), &info)?;
    // Remove older versions (and the "Chrome for Testing" build from an earlier version).
    if let Ok(entries) = std::fs::read_dir(root()) {
        for e in entries.flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            let versioned = (name.starts_with('r') && name.len() > 1 && name[1..].chars().all(|c| c.is_ascii_digit()))
                || name.chars().next().is_some_and(|c| c.is_ascii_digit());
            if p.is_dir() && p != dir && versioned {
                let _ = std::fs::remove_dir_all(p);
            }
        }
    }
    set_status(app, |s| {
        s.state = "ready".into();
        s.version = Some(release.version);
        s.progress = 1.0;
        s.message = None;
    });
    Ok(info)
}

/// uBlock Origin Lite, shipped with the launcher as an unpacked extension.
fn ublock_dir(app: &AppHandle) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(res) = app.path().resource_dir() {
        candidates.push(res.join("ubol"));
    }
    if let Some(exe_dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)) {
        candidates.push(exe_dir.join("ubol"));
    }
    candidates.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../vendor/ubol"));
    candidates.into_iter().find(|p| p.join("manifest.json").is_file())
}

/// Profile preferences: downloads go to the launcher's folder without asking, and magnet
/// links (which the companion handles) aren't offered to other apps.
fn prepare_profile() {
    let default = profile_dir().join("Default");
    let _ = std::fs::create_dir_all(&default);
    let path = default.join("Preferences");
    let mut prefs: Value = std::fs::read_to_string(&path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_else(|| json!({}));
    prefs["download"]["default_directory"] = json!(browser_downloads().display().to_string());
    prefs["download"]["prompt_for_download"] = json!(false);
    prefs["savefile"]["default_directory"] = json!(browser_downloads().display().to_string());
    prefs["protocol_handler"]["excluded_schemes"]["magnet"] = json!(true);
    let _ = std::fs::write(&path, prefs.to_string());
}

fn command(info: &Installed, extensions: &[PathBuf], url: &str) -> std::process::Command {
    let mut cmd = std::process::Command::new(info.dir.join(EXE));
    paths::host_env_std(&mut cmd);
    cmd.arg(format!("--user-data-dir={}", profile_dir().display()))
        .arg("--no-first-run")
        .arg("--no-default-browser-check");
    if !extensions.is_empty() {
        let list: Vec<String> = extensions.iter().map(|p| p.display().to_string()).collect();
        cmd.arg(format!("--load-extension={}", list.join(",")));
    }
    #[cfg(target_os = "linux")]
    cmd.arg("--ozone-platform-hint=auto");
    // Chromium builds without Google API keys otherwise show a "keys are missing" bar.
    cmd.env("GOOGLE_API_KEY", "no")
        .env("GOOGLE_DEFAULT_CLIENT_ID", "no")
        .env("GOOGLE_DEFAULT_CLIENT_SECRET", "no");
    cmd.arg(url).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null());
    cmd.stderr(
        std::fs::File::create(paths::logs().join("chromium.log"))
            .map(std::process::Stdio::from)
            .unwrap_or(std::process::Stdio::null()),
    );
    cmd
}

async fn launch(app: &AppHandle, url: &str) -> Result<(), String> {
    let info = match installed() {
        Some(i) => i,
        None => install(app).await?,
    };
    if is_running() {
        // A second launch with the same profile hands the URL to the running browser.
        let _ = command(&info, &[], url).spawn();
        #[cfg(windows)]
        dock::show(true);
        return Ok(());
    }
    set_status(app, |s| {
        s.state = "starting".into();
        s.message = Some("Starting the browser…".into());
    });
    std::fs::create_dir_all(browser_downloads()).map_err(|e| e.to_string())?;
    prepare_profile();
    let mut extensions = vec![crate::companion::write_extension()?];
    let ublock = ublock_dir(app);
    if let Some(dir) = &ublock {
        extensions.push(dir.clone());
    }
    let mut child = command(&info, &extensions, url)
        .spawn()
        .map_err(|e| format!("Couldn't start the browser: {e}"))?;
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    if let Ok(Some(status)) = child.try_wait() {
        let log = std::fs::read_to_string(paths::logs().join("chromium.log")).unwrap_or_default();
        let hint = if log.contains("No usable sandbox") {
            " This system blocks the browser's sandbox (unprivileged user namespaces)."
        } else {
            ""
        };
        return Err(format!("The browser closed right away ({status}).{hint} See ~/.openlauncher/logs/chromium.log."));
    }
    let pid = child.id();
    *CHILD.lock().unwrap() = Some(child);
    set_status(app, |s| {
        s.state = "running".into();
        s.message = None;
        s.version = Some(info.version.clone());
        s.adblock = ublock.is_some();
    });

    #[cfg(windows)]
    {
        let app2 = app.clone();
        tauri::async_runtime::spawn(async move {
            let docked = dock::attach(&app2, pid).await;
            set_status(&app2, |s| s.docked = docked);
        });
    }
    #[cfg(not(windows))]
    let _ = pid;

    // Notice when the browser is closed.
    let app2 = app.clone();
    tauri::async_runtime::spawn(async move {
        while is_running() {
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        }
        #[cfg(windows)]
        dock::forget();
        set_status(&app2, |s| {
            s.state = "ready".into();
            s.docked = false;
        });
    });
    Ok(())
}

fn normalize(input: &str) -> String {
    let s = input.trim();
    if s.starts_with("http://") || s.starts_with("https://") {
        return s.to_string();
    }
    if !s.contains(' ') && s.contains('.') {
        return format!("https://{s}");
    }
    tauri::Url::parse_with_params("https://duckduckgo.com/", &[("q", s)])
        .map(|u| u.to_string())
        .unwrap_or_else(|_| "https://duckduckgo.com/".into())
}

// ---------------------------------------------------------------------------
// Windows: dock the browser window into the launcher
// ---------------------------------------------------------------------------

#[cfg(windows)]
mod dock {
    //! The browser stays a real top-level window (so Windows activates it and the page gets
    //! keyboard focus), owned by the launcher window and kept exactly over the Browser page's
    //! area. An owned window stacks, minimizes and restores with its owner and has no taskbar
    //! button. (As a child window Chromium never became active, so typing went nowhere.)
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Mutex;
    use tauri::{AppHandle, Manager, WindowEvent};
    use windows::core::BOOL;
    use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
    use windows::Win32::Graphics::Gdi::ClientToScreen;
    use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
    use windows::Win32::UI::WindowsAndMessaging::*;

    struct Dock {
        hwnd: isize,
        owner: isize,
        hook: isize,
        /// Client coordinates of the launcher window, physical pixels.
        rect: (i32, i32, i32, i32),
        visible: bool,
    }
    static DOCK: Mutex<Dock> = Mutex::new(Dock { hwnd: 0, owner: 0, hook: 0, rect: (0, 0, 800, 600), visible: true });
    static WINDOW_EVENTS: AtomicBool = AtomicBool::new(false);

    fn h(v: isize) -> HWND {
        HWND(v as *mut std::ffi::c_void)
    }

    unsafe extern "system" fn find(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let state = unsafe { &mut *(lparam.0 as *mut (u32, isize)) };
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        if pid == state.0 && unsafe { IsWindowVisible(hwnd) }.as_bool() {
            let mut class = [0u16; 64];
            let len = unsafe { GetClassNameW(hwnd, &mut class) } as usize;
            let owned = unsafe { GetWindow(hwnd, GW_OWNER) }.is_ok_and(|o| !o.0.is_null());
            if String::from_utf16_lossy(&class[..len]) == "Chrome_WidgetWin_1" && !owned {
                state.1 = hwnd.0 as isize;
                return BOOL(0);
            }
        }
        BOOL(1)
    }

    /// Wait for the browser's main window and place it over the launcher's Browser page.
    pub async fn attach(app: &AppHandle, pid: u32) -> bool {
        let Some(main) = app.get_window("main") else { return false };
        let Ok(main_hwnd) = main.hwnd() else { return false };
        let owner = main_hwnd.0 as isize;
        if !WINDOW_EVENTS.swap(true, Ordering::SeqCst) {
            main.on_window_event(|e| {
                if matches!(e, WindowEvent::Moved(_) | WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. }) {
                    apply();
                }
            });
        }
        for _ in 0..60 {
            let mut state = (pid, 0isize);
            unsafe {
                let _ = EnumWindows(Some(find), LPARAM(&mut state as *mut _ as isize));
            }
            if state.1 != 0 {
                let hwnd = h(state.1);
                unsafe {
                    if IsZoomed(hwnd).as_bool() {
                        let _ = ShowWindow(hwnd, SW_RESTORE);
                    }
                    let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
                    let popup = (style
                        & !(WS_CHILD.0 | WS_CAPTION.0 | WS_THICKFRAME.0 | WS_MINIMIZEBOX.0 | WS_MAXIMIZEBOX.0 | WS_SYSMENU.0))
                        | WS_POPUP.0
                        | WS_VISIBLE.0;
                    SetWindowLongPtrW(hwnd, GWL_STYLE, popup as isize);
                    let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
                    SetWindowLongPtrW(hwnd, GWL_EXSTYLE, (ex & !WS_EX_APPWINDOW.0) as isize);
                    // For a top-level window this sets the owner, not a parent.
                    SetWindowLongPtrW(hwnd, GWLP_HWNDPARENT, owner);
                }
                {
                    let mut d = DOCK.lock().unwrap();
                    d.hwnd = state.1;
                    d.owner = owner;
                }
                // Snap back if the browser moves or maximizes itself (dragging its tab strip,
                // double-clicking it). The hook needs the main thread's message loop.
                let _ = app.run_on_main_thread(move || watch(pid));
                apply();
                return true;
            }
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
        false
    }

    fn watch(pid: u32) {
        unhook();
        let hook = unsafe {
            SetWinEventHook(EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE, None, Some(moved), pid, 0, WINEVENT_OUTOFCONTEXT)
        };
        DOCK.lock().unwrap().hook = hook.0 as isize;
    }

    fn unhook() {
        let old = std::mem::take(&mut DOCK.lock().unwrap().hook);
        if old != 0 {
            unsafe {
                let _ = UnhookWinEvent(HWINEVENTHOOK(old as *mut std::ffi::c_void));
            }
        }
    }

    unsafe extern "system" fn moved(_: HWINEVENTHOOK, _: u32, hwnd: HWND, object: i32, _: i32, _: u32, _: u32) {
        if object != OBJID_WINDOW.0 || hwnd.0 as isize != DOCK.lock().unwrap().hwnd {
            return;
        }
        if let Some((x, y, w, h)) = target() {
            let mut r = RECT::default();
            let _ = unsafe { GetWindowRect(hwnd, &mut r) };
            if (r.left, r.top, r.right - r.left, r.bottom - r.top) != (x, y, w, h) {
                apply();
            }
        }
    }

    /// Where the browser belongs on screen, or None when it shouldn't be shown.
    fn target() -> Option<(i32, i32, i32, i32)> {
        let d = DOCK.lock().unwrap();
        if d.hwnd == 0 || d.owner == 0 || !d.visible || unsafe { IsIconic(h(d.owner)) }.as_bool() {
            return None;
        }
        let (x, y, w, hh) = d.rect;
        let mut p = POINT { x, y };
        let _ = unsafe { ClientToScreen(h(d.owner), &mut p) };
        Some((p.x, p.y, w.max(1), hh.max(1)))
    }

    fn apply() {
        let (hwnd, visible, owner) = {
            let d = DOCK.lock().unwrap();
            (d.hwnd, d.visible, d.owner)
        };
        if hwnd == 0 {
            return;
        }
        let hwnd = h(hwnd);
        unsafe {
            match target() {
                Some((x, y, w, hh)) => {
                    if IsZoomed(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
                        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                    }
                    let _ = SetWindowPos(hwnd, None, x, y, w, hh, SWP_NOACTIVATE | SWP_NOZORDER | SWP_FRAMECHANGED | SWP_SHOWWINDOW);
                }
                // A minimized owner hides its owned windows by itself.
                None if !visible || owner == 0 => {
                    let _ = ShowWindow(hwnd, SW_HIDE);
                }
                None => {}
            }
        }
    }

    pub fn set_bounds(rect: (i32, i32, i32, i32)) {
        DOCK.lock().unwrap().rect = rect;
        apply();
    }

    pub fn show(visible: bool) {
        DOCK.lock().unwrap().visible = visible;
        apply();
    }

    pub fn forget() {
        DOCK.lock().unwrap().hwnd = 0;
    }

    /// Ask the docked browser to close (before the launcher window goes away).
    pub fn close() {
        let hwnd = DOCK.lock().unwrap().hwnd;
        if hwnd != 0 {
            unsafe {
                let _ = PostMessageW(Some(h(hwnd)), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn chromium_status() -> ChromiumStatus {
    let mut s = STATUS.lock().unwrap().clone().unwrap_or_else(default_status);
    if s.state == "running" && !is_running() {
        s.state = "ready".into();
    }
    s
}

/// Open the browser (installing it first if needed), optionally at `url`.
#[tauri::command]
pub async fn chromium_open(app: AppHandle, url: Option<String>) -> Result<(), String> {
    let _busy = BUSY.lock().await;
    let home = app.state::<AppState>().settings.lock().unwrap().browser_home.clone();
    let url = normalize(url.filter(|u| !u.trim().is_empty()).as_deref().unwrap_or(&home));
    if let Err(e) = launch(&app, &url).await {
        set_status(&app, |s| {
            s.state = if installed().is_some() { "error".into() } else { "missing".into() };
            s.message = Some(e.clone());
        });
        return Err(e);
    }
    Ok(())
}

#[tauri::command]
pub async fn chromium_update(app: AppHandle) -> Result<(), String> {
    let _busy = BUSY.lock().await;
    if is_running() {
        return Err("Close the browser first.".into());
    }
    match install(&app).await {
        Ok(_) => Ok(()),
        Err(e) => {
            set_status(&app, |s| {
                s.state = if installed().is_some() { "ready".into() } else { "missing".into() };
                s.message = Some(e.clone());
            });
            Err(e)
        }
    }
}

/// Is a newer browser available? Sets the status's `latest`.
#[tauri::command]
pub async fn chromium_check_update(app: AppHandle) -> Result<Option<String>, String> {
    let latest = latest_release().await?;
    let newer = installed().is_some_and(|i| i.revision != latest.revision);
    set_status(&app, |s| s.latest = Some(latest.version.clone()));
    Ok(newer.then_some(latest.version))
}

/// Where the Browser page wants the docked browser (window coordinates, CSS pixels).
#[tauri::command]
pub fn chromium_dock(app: AppHandle, x: f64, y: f64, width: f64, height: f64, visible: bool) {
    #[cfg(windows)]
    {
        let scale = app.get_window("main").and_then(|w| w.scale_factor().ok()).unwrap_or(1.0);
        dock::set_bounds((
            (x * scale).round() as i32,
            (y * scale).round() as i32,
            (width * scale).round() as i32,
            (height * scale).round() as i32,
        ));
        dock::show(visible);
    }
    #[cfg(not(windows))]
    let _ = (app, x, y, width, height, visible);
}

/// Open a download's link in the browser again (after the fast downloader failed); the
/// companion lets the browser keep it if the fast downloader still can't get it.
#[tauri::command]
pub async fn chromium_download_in_browser(app: AppHandle, id: String) -> Result<(), String> {
    let url = app
        .state::<AppState>()
        .downloads
        .lock()
        .unwrap()
        .iter()
        .find(|d| d.id == id)
        .map(|d| d.url.clone())
        .ok_or("Download not found")?;
    let _ = crate::downloads::cancel_download(app.clone(), id, true).await;
    chromium_open(app, Some(url)).await
}

/// Close the browser when the launcher exits (on Windows it lives inside the launcher).
pub fn shutdown() {
    #[cfg(windows)]
    {
        dock::close();
        std::thread::sleep(std::time::Duration::from_millis(800));
        if let Some(mut child) = CHILD.lock().unwrap().take() {
            if child.try_wait().ok().flatten().is_none() {
                let _ = child.kill();
            }
        }
    }
}
