//! Built-in browser with tabs. Each tab is its own child webview inside the main window,
//! layered over the launcher UI (see `gtk_layout`). Only the active tab is visible.
//!
//! Security: browser webviews have no capability (capabilities/default.json only grants the
//! "main" webview), and Tauri rejects app commands from remote origins, so web pages can't
//! call into the launcher. Events go to the launcher UI only (`emit_ui`).
//!
//! Downloads: when a page starts a download, the browser's own download is cancelled and
//! the URL goes to the download manager with the site's cookies and a Referer header, so
//! links that need a logged-in session still work. Magnet links go there too (and to a
//! debrid service if one is linked). If aria2 handoff is turned off in settings, or the
//! link is a blob:/data: URL, the browser downloads the file itself and it's
//! post-processed the same way.

use serde::Serialize;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};
use tauri::webview::{DownloadEvent, NewWindowResponse, PageLoadEvent, WebviewBuilder};
use tauri::{AppHandle, LogicalPosition, LogicalSize, Manager, Url, WebviewUrl};

use crate::downloads::{self, Kind, NewDownload};
use crate::{AppState, emit_ui, paths};

pub const USER_AGENT: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.4 Safari/605.1.15";

/// Serialises tab creation so two quick calls can't race.
static CREATE_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static NEXT_TAB: AtomicU32 = AtomicU32::new(1);

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Tab {
    pub id: String,
    pub url: String,
    pub title: String,
    pub loading: bool,
    /// Ad blocking for this tab (on by default; the shield button turns it off per tab).
    pub adblock: bool,
}

#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Tabs {
    pub tabs: Vec<Tab>,
    pub active: Option<String>,
    #[serde(skip)]
    visible: bool,
    #[serde(skip)]
    rect: (f64, f64, f64, f64),
}

static TABS: Mutex<Tabs> = Mutex::new(Tabs {
    tabs: Vec::new(),
    active: None,
    visible: false,
    rect: (0.0, 0.0, 1.0, 1.0),
});

/// Append to ~/.openlauncher/logs/browser.log: what each tab navigated to, popups,
/// downloads and blocked requests. Used to work out why a site misbehaves.
pub fn log_event(tab: &str, kind: &str, detail: &str) {
    use std::io::Write;
    let path = paths::logs().join("browser.log");
    if path.metadata().is_ok_and(|m| m.len() > 4 * 1024 * 1024) {
        let _ = std::fs::rename(&path, paths::logs().join("browser.old.log"));
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let secs = (now / 1000) % 86_400;
    let stamp = format!("{:02}:{:02}:{:02}.{:03}Z", secs / 3600, (secs / 60) % 60, secs % 60, now % 1000);
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{stamp} {tab:<7} {kind:<12} {detail}");
    }
}

fn emit_tabs(app: &AppHandle) {
    {
        let mut tabs = TABS.lock().unwrap();
        tabs.tabs.retain(|t| app.get_webview(&t.id).is_some());
        if tabs.active.as_ref().is_some_and(|a| !tabs.tabs.iter().any(|t| &t.id == a)) {
            tabs.active = tabs.tabs.last().map(|t| t.id.clone());
        }
    }
    let snapshot = TABS.lock().unwrap().clone();
    emit_ui(app, "browser-tabs", snapshot);
}

fn update_tab(app: &AppHandle, id: &str, f: impl FnOnce(&mut Tab)) {
    {
        let mut tabs = TABS.lock().unwrap();
        if let Some(tab) = tabs.tabs.iter_mut().find(|t| t.id == id) {
            f(tab);
        }
    }
    emit_tabs(app);
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct BrowserDownload {
    url: String,
    handled_by: String,
}

fn normalize(input: &str) -> Result<Url, String> {
    let s = input.trim();
    if s.starts_with("http://") || s.starts_with("https://") || s.starts_with("about:") {
        return Url::parse(s).map_err(|e| e.to_string());
    }
    if !s.contains(' ') && s.contains('.') {
        return Url::parse(&format!("https://{s}")).map_err(|e| e.to_string());
    }
    Url::parse_with_params("https://duckduckgo.com/", &[("q", s)]).map_err(|e| e.to_string())
}

fn allowed_scheme(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https" | "about" | "blob" | "data")
}

/// Hand a link to the download manager (which routes magnets/hoster links via debrid when linked).
fn submit(app: &AppHandle, url: String, headers: Vec<String>, source: &str) {
    submit_with_ua(app, url, headers, source, None)
}

/// The User-Agent the built-in browser really sends: WebView2's own on Windows (read from
/// the engine), the WebKit-style one we set on Linux.
static ENGINE_UA: Mutex<Option<String>> = Mutex::new(None);

#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn set_engine_ua(ua: String) {
    *ENGINE_UA.lock().unwrap() = Some(ua);
}

fn engine_ua() -> String {
    ENGINE_UA.lock().unwrap().clone().unwrap_or_else(|| USER_AGENT.to_string())
}

fn submit_with_ua(app: &AppHandle, url: String, headers: Vec<String>, source: &str, user_agent: Option<String>) {
    let app = app.clone();
    let source = source.to_string();
    tauri::async_runtime::spawn(async move {
        let result = downloads::submit(
            &app,
            NewDownload { url: url.clone(), headers, name: None, kind: Kind::Game, source, user_agent },
        )
        .await;
        match result {
            Ok(handled_by) => emit_ui(&app, "browser-download", BrowserDownload { url, handled_by }),
            Err(e) => emit_ui(&app, "browser-error", e),
        }
    });
}

fn handle_download(webview: tauri::Webview, event: DownloadEvent<'_>) -> bool {
    let app = webview.app_handle().clone();
    match event {
        DownloadEvent::Requested { url, destination } => {
            // A tab that exists only for this download (a popup whose link was the file):
            // close it, like other browsers do.
            let tab_id = webview.label().to_string();
            log_event(&tab_id, "DOWNLOAD", url.as_str());
            let only_download = TABS
                .lock()
                .unwrap()
                .tabs
                .iter()
                .any(|t| t.id == tab_id && t.title.is_empty() && (t.url == url.as_str() || t.url == "about:blank"));
            if only_download {
                let app = app.clone();
                tauri::async_runtime::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_millis(800)).await;
                    let _ = browser_close_tab(app, tab_id).await;
                });
            }
            let state = app.state::<AppState>();
            let to_manager = state.settings.lock().unwrap().send_browser_downloads_to_aria2
                && state.aria2.is_some()
                && matches!(url.scheme(), "http" | "https" | "ftp");
            if to_manager {
                let wv = webview.clone();
                tauri::async_runtime::spawn(async move {
                    let referer = wv.url().ok();
                    let cookies = {
                        let wv = wv.clone();
                        let u = url.clone();
                        tauri::async_runtime::spawn_blocking(move || wv.cookies_for_url(u))
                            .await
                            .ok()
                            .and_then(|r| r.ok())
                            .unwrap_or_default()
                    };
                    let mut headers = Vec::new();
                    if !cookies.is_empty() {
                        let line = cookies
                            .iter()
                            .map(|c| format!("{}={}", c.name(), c.value()))
                            .collect::<Vec<_>>()
                            .join("; ");
                        headers.push(format!("Cookie: {line}"));
                    }
                    if let Some(referer) = referer {
                        headers.push(format!("Referer: {referer}"));
                    }
                    submit_with_ua(&app, url.to_string(), headers, "browser", Some(engine_ua()));
                });
                false // cancel the browser's own download
            } else {
                let file_name = destination
                    .file_name()
                    .map(|n| n.to_os_string())
                    .unwrap_or_else(|| "download".into());
                let target = paths::unique_path(paths::downloads().join(file_name));
                *destination = target.clone();
                downloads::track_browser_download(&app, url.as_str(), &target);
                emit_ui(
                    &app,
                    "browser-download",
                    BrowserDownload { url: url.to_string(), handled_by: "browser".into() },
                );
                true
            }
        }
        DownloadEvent::Finished { url, path, success } => {
            log_event(webview.label(), if success { "DL-DONE" } else { "DL-FAILED" }, url.as_str());
            downloads::browser_download_finished(&app, url.as_str(), path, success);
            true
        }
        _ => true,
    }
}

type TabFuture<'a> = std::pin::Pin<Box<dyn std::future::Future<Output = Result<String, String>> + Send + 'a>>;

/// Create a tab, make it active, and load `url`. (Boxed because tabs can open tabs.)
fn create_tab(app: &AppHandle, url: Url) -> TabFuture<'_> {
    Box::pin(create_tab_inner(app, url, None))
}

/// New tab whose first request carries `referer` (a link a page opened in a new window).
#[cfg_attr(not(windows), allow(dead_code))]
fn create_tab_from(app: &AppHandle, url: Url, referer: Option<String>) -> TabFuture<'_> {
    Box::pin(create_tab_inner(app, url, referer))
}

/// The Referer Chrome sends by default (strict-origin-when-cross-origin): the full
/// address within the same site, only the origin when going to another site.
#[cfg_attr(not(windows), allow(dead_code))]
fn referer_for(opener: &str, target: &Url) -> Option<String> {
    let from = Url::parse(opener).ok().filter(|u| matches!(u.scheme(), "http" | "https"))?;
    if from.scheme() == "https" && target.scheme() == "http" {
        return None; // never leak an https page to http
    }
    if from.origin() == target.origin() {
        let mut full = from.clone();
        full.set_fragment(None);
        Some(full.to_string())
    } else {
        Some(format!("{}/", from.origin().ascii_serialization()))
    }
}

/// Windows: navigate with an explicit Referer. WebView2 sends headers set this way
/// (unlike headers added in the request hook, which it drops for Referer).
#[cfg(windows)]
async fn navigate_with_referer(webview: &tauri::Webview, url: &Url, referer: String) -> Result<(), String> {
    let target = url.to_string();
    let (tx, rx) = tokio::sync::oneshot::channel();
    webview
        .with_webview(move |pw| {
            use webview2_com::Microsoft::Web::WebView2::Win32::{ICoreWebView2Environment2, ICoreWebView2_2};
            use windows::core::{Interface, HSTRING, w};
            let result: windows::core::Result<()> = (|| unsafe {
                let core: ICoreWebView2_2 = pw.controller().CoreWebView2()?.cast()?;
                let env: ICoreWebView2Environment2 = pw.environment().cast()?;
                let request = env.CreateWebResourceRequest(
                    &HSTRING::from(target.as_str()),
                    w!("GET"),
                    None::<&windows::Win32::System::Com::IStream>,
                    &HSTRING::from(format!("Referer: {referer}")),
                )?;
                core.NavigateWithWebResourceRequest(&request)
            })();
            let _ = tx.send(result.map_err(|e| e.to_string()));
        })
        .map_err(|e| e.to_string())?;
    rx.await.map_err(|e| e.to_string())?
}

async fn create_tab_inner(app: &AppHandle, url: Url, referer: Option<String>) -> Result<String, String> {
    let _guard = CREATE_LOCK.lock().await;
    let id = format!("tab-{}", NEXT_TAB.fetch_add(1, Ordering::Relaxed));
    let window = app.get_window("main").ok_or("Main window not found")?;

    let app_title = app.clone();
    let id_load = id.clone();
    let id_title = id.clone();
    let builder = WebviewBuilder::new(&id, WebviewUrl::External("about:blank".parse().unwrap()))
        .data_directory(paths::browser_data())
        .on_navigation(navigation_handler(app.clone(), id.clone()))
        .on_new_window(new_window_handler(app.clone(), id.clone()))
        .on_page_load(move |wv, payload| {
            page_loaded(wv.app_handle(), &id_load, payload.url().to_string(), matches!(payload.event(), PageLoadEvent::Started));
        })
        .on_document_title_changed(move |_wv, title| {
            update_tab(&app_title, &id_title, |t| t.title = title);
        })
        .on_download(handle_download);
    #[cfg(not(windows))]
    let builder = builder.user_agent(USER_AGENT);

    let rect = TABS.lock().unwrap().rect;
    let webview = window
        .add_child(builder, LogicalPosition::new(rect.0, rect.1), LogicalSize::new(rect.2, rect.3))
        .map_err(|e| format!("Couldn't open a browser tab: {e}"))?;
    register_tab(&id, url.as_str());

    // Move it into the overlay and apply ad blocking *before* loading the real page.
    attach(app, &id, true).await?;
    #[cfg(windows)]
    {
        match referer {
            Some(referer) => {
                log_event(&id, "REFERER", &referer);
                if let Err(e) = navigate_with_referer(&webview, &url, referer).await {
                    log_event(&id, "REFERER-FAIL", &e);
                    webview.navigate(url).map_err(|e| e.to_string())?;
                }
            }
            None => webview.navigate(url).map_err(|e| e.to_string())?,
        }
    }
    #[cfg(not(windows))]
    {
        let _ = referer;
        webview.navigate(url).map_err(|e| e.to_string())?;
    }
    select(app, &id)?;
    Ok(id)
}

fn register_tab(id: &str, url: &str) {
    TABS.lock().unwrap().tabs.push(Tab {
        id: id.to_string(),
        url: url.to_string(),
        title: String::new(),
        loading: true,
        adblock: true,
    });
}

/// Finish setting up a tab webview that is already in the main window: on Linux, move it
/// into the overlay (and apply the content filter); on Windows, hook ad blocking.
async fn attach(app: &AppHandle, id: &str, hook_requests: bool) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        let window = app.get_window("main").ok_or("Main window not found")?;
        let tab_id = id.to_string();
        let (tx, rx) = tokio::sync::oneshot::channel();
        app.run_on_main_thread(move || {
            if let Ok(vbox) = window.default_vbox() {
                gtk_layout::adopt(&vbox, &tab_id);
            }
            let _ = tx.send(());
        })
        .map_err(|e| e.to_string())?;
        let _ = rx.await;
    }
    #[cfg(windows)]
    {
        let rect = TABS.lock().unwrap().rect;
        if let Some(webview) = app.get_webview(id) {
            let _ = webview.set_position(LogicalPosition::new(rect.0, rect.1));
            let _ = webview.set_size(LogicalSize::new(rect.2, rect.3));
            if hook_requests {
                let tab = id.to_string();
                let _ = webview.with_webview(move |pw| crate::adblock::webview2::install(pw, tab, None));
            }
        }
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    let _ = (app, id, hook_requests);
    #[cfg(target_os = "linux")]
    let _ = hook_requests;
    Ok(())
}

fn navigation_handler(app: AppHandle, tab: String) -> impl Fn(&Url) -> bool + Send + 'static {
    move |url| {
        if url.scheme() == "magnet" {
            log_event(&tab, "MAGNET", url.as_str());
            submit(&app, url.to_string(), vec![], "magnet");
            return false;
        }
        let allowed = allowed_scheme(url);
        log_event(&tab, if allowed { "NAVIGATE" } else { "NAV-DENIED" }, url.as_str());
        allowed
    }
}

fn new_window_handler(
    app: AppHandle,
    tab: String,
) -> impl Fn(Url, tauri::webview::NewWindowFeatures) -> NewWindowResponse<tauri::Wry> + Send + 'static {
    move |url, features| {
        log_event(&tab, "NEW-WINDOW", url.as_str());
        if url.scheme() == "magnet" {
            submit(&app, url.to_string(), vec![], "magnet");
            return NewWindowResponse::Deny;
        }
        if !allowed_scheme(&url) {
            return NewWindowResponse::Deny;
        }
        // Windows: WebView2 drops the Referer on windows the app takes over, so open the
        // link in a new tab ourselves and send the Referer explicitly.
        #[cfg(windows)]
        {
            let _ = features;
            let referer = referer_for(&tab_url(&tab), &url);
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                if let Ok(id) = create_tab_from(&app, url, referer).await {
                    let _ = select(&app, &id);
                }
            });
            return NewWindowResponse::Deny;
        }
        #[cfg(not(windows))]
        open_popup_tab(&app, url, features, &tab)
    }
}

fn page_loaded(app: &AppHandle, id: &str, url: String, loading: bool) {
    log_event(id, if loading { "LOAD-START" } else { "LOAD-DONE" }, &url);
    #[cfg(windows)]
    if !loading && crate::adblock::is_enabled() && tab_adblock(id) {
        if let (Some(js), Some(wv)) = (crate::adblock::engine::cosmetic_js(&url), app.get_webview(id)) {
            let _ = wv.eval(js);
        }
    }
    update_tab(app, id, |t| {
        if url != "about:blank" {
            t.url = url;
        }
        t.loading = loading;
    });
}

/// A page opened a new window (target=_blank link, window.open, a form posting to a new
/// window…). Let the browser create it for real, so form data, the Referer and
/// `window.opener` all carry over (download sites check these), then move it into the
/// main window as a tab. It's created in a hidden window first because that's what the
/// webview engine needs to hand the popup over.
fn open_popup_tab(
    app: &AppHandle,
    url: Url,
    features: tauri::webview::NewWindowFeatures,
    opener: &str,
) -> NewWindowResponse<tauri::Wry> {
    let id = format!("tab-{}", NEXT_TAB.fetch_add(1, Ordering::Relaxed));
    let app_title = app.clone();
    let id_load = id.clone();
    let id_title = id.clone();
    let built = tauri::WebviewWindowBuilder::new(app, &id, WebviewUrl::External("about:blank".parse().unwrap()))
        .window_features(features)
        .title("Open Launcher")
        .visible(false)
        .on_navigation(navigation_handler(app.clone(), id.clone()))
        .on_new_window(new_window_handler(app.clone(), id.clone()))
        .on_page_load(move |wv, payload| {
            page_loaded(wv.app_handle(), &id_load, payload.url().to_string(), matches!(payload.event(), PageLoadEvent::Started));
        })
        .on_document_title_changed(move |_wv, title| {
            update_tab(&app_title, &id_title, |t| t.title = title);
        })
        .on_download(handle_download);
    #[cfg(not(windows))]
    let built = built.user_agent(USER_AGENT);
    let built = built.build();
    let window = match built {
        Ok(w) => w,
        Err(e) => {
            eprintln!("Couldn't create a popup, opening it as a plain tab instead: {e}");
            log_event("-", "POPUP-FAIL", &e.to_string());
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                if let Ok(id) = create_tab(&app, url).await {
                    let _ = select(&app, &id);
                }
            });
            return NewWindowResponse::Deny;
        }
    };
    register_tab(&id, url.as_str());
    log_event(&id, "POPUP", &format!("opened by {opener}; moving into a tab"));
    // Hook the popup's requests right away (we're on the UI thread, so this runs before
    // its first request): ad blocking, plus the Referer WebView2 leaves out.
    #[cfg(windows)]
    {
        let referer = Url::parse(&tab_url(opener))
            .ok()
            .filter(|u| matches!(u.scheme(), "http" | "https"))
            .map(|u| format!("{}/", u.origin().ascii_serialization()));
        let tab = id.clone();
        let _ = window.with_webview(move |pw| crate::adblock::webview2::install(pw, tab, referer));
    }
    let app = app.clone();
    let tab_id = id.clone();
    tauri::async_runtime::spawn(async move {
        // Let the engine finish handing the popup over before moving it.
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let (Some(webview), Some(main)) = (app.get_webview(&tab_id), app.get_window("main")) else { return };
        #[cfg(windows)]
        let moved = move_into_main_windows(&webview, &main).await;
        #[cfg(not(windows))]
        let moved = webview.reparent(&main).map_err(|e| e.to_string());
        if let Err(e) = moved {
            log_event(&tab_id, "MOVE-FAIL", &e);
            eprintln!("Couldn't move popup into a tab: {e}");
            if let Some(host) = app.get_window(&tab_id) {
                let _ = host.show();
            }
            return;
        }
        let _ = attach(&app, &tab_id, false).await;
        let _ = select(&app, &tab_id);
    });
    NewWindowResponse::Create { window }
}

/// Windows: move a popup's webview into the main window as a plain child window.
/// (Tauri's reparent would also make it fill the whole main window on every resize.)
#[cfg(windows)]
async fn move_into_main_windows(webview: &tauri::Webview, main: &tauri::Window) -> Result<(), String> {
    let main_hwnd = main.hwnd().map_err(|e| e.to_string())?.0 as isize;
    let (tx, rx) = tokio::sync::oneshot::channel();
    webview
        .with_webview(move |pw| {
            use windows::Win32::Foundation::HWND;
            use windows::Win32::UI::WindowsAndMessaging::{SetParent, SetWindowPos, HWND_TOP, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE};
            let result = unsafe {
                let mut container = HWND::default();
                pw.controller()
                    .ParentWindow(&mut container)
                    .map_err(|e| e.to_string())
                    .and_then(|_| {
                        let parent = HWND(main_hwnd as *mut std::ffi::c_void);
                        SetParent(container, Some(parent)).map_err(|e| e.to_string())?;
                        let _ = SetWindowPos(container, Some(HWND_TOP), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                        Ok(())
                    })
            };
            let _ = tx.send(result);
        })
        .map_err(|e| e.to_string())?;
    rx.await.map_err(|e| e.to_string())?
}

/// Show `id`, hide the other tabs.
fn select(app: &AppHandle, id: &str) -> Result<(), String> {
    let (visible, ids) = {
        let mut tabs = TABS.lock().unwrap();
        if !tabs.tabs.iter().any(|t| t.id == id) {
            return Err("No such tab".into());
        }
        tabs.active = Some(id.to_string());
        (tabs.visible, tabs.tabs.iter().map(|t| t.id.clone()).collect::<Vec<_>>())
    };
    for tab in ids {
        if let Some(wv) = app.get_webview(&tab) {
            if visible && tab == id {
                let _ = wv.show();
            } else {
                let _ = wv.hide();
            }
        }
    }
    emit_tabs(app);
    Ok(())
}

fn active_webview(app: &AppHandle) -> Result<tauri::Webview, String> {
    let id = TABS.lock().unwrap().active.clone().ok_or("No tab open")?;
    app.get_webview(&id).ok_or_else(|| "Tab not found".into())
}

fn home(app: &AppHandle) -> Result<Url, String> {
    let home = app.state::<AppState>().settings.lock().unwrap().browser_home.clone();
    normalize(&home)
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

/// Show the browser in the given rectangle (window coordinates). Opens a home tab if none.
#[tauri::command]
pub async fn browser_show(app: AppHandle, x: f64, y: f64, width: f64, height: f64) -> Result<Tabs, String> {
    {
        let mut tabs = TABS.lock().unwrap();
        tabs.visible = true;
        tabs.rect = (x, y, width, height);
    }
    place(&app, x, y, width, height)?;
    let active = TABS.lock().unwrap().active.clone();
    match active {
        Some(id) => select(&app, &id)?,
        None => {
            create_tab(&app, home(&app)?).await?;
        }
    }
    Ok(TABS.lock().unwrap().clone())
}

#[tauri::command]
pub fn browser_bounds(app: AppHandle, x: f64, y: f64, width: f64, height: f64) -> Result<(), String> {
    TABS.lock().unwrap().rect = (x, y, width, height);
    place(&app, x, y, width, height)
}

#[tauri::command]
pub fn browser_hide(app: AppHandle) -> Result<(), String> {
    let ids: Vec<String> = {
        let mut tabs = TABS.lock().unwrap();
        tabs.visible = false;
        tabs.tabs.iter().map(|t| t.id.clone()).collect()
    };
    for id in ids {
        if let Some(wv) = app.get_webview(&id) {
            let _ = wv.hide();
        }
    }
    Ok(())
}

#[tauri::command]
pub fn browser_tabs() -> Tabs {
    TABS.lock().unwrap().clone()
}

#[tauri::command]
pub async fn browser_new_tab(app: AppHandle, url: Option<String>) -> Result<String, String> {
    let url = match url {
        Some(u) if !u.trim().is_empty() => normalize(&u)?,
        _ => home(&app)?,
    };
    create_tab(&app, url).await
}

#[tauri::command]
pub async fn browser_close_tab(app: AppHandle, id: String) -> Result<(), String> {
    let next = {
        let mut tabs = TABS.lock().unwrap();
        let Some(pos) = tabs.tabs.iter().position(|t| t.id == id) else {
            return Ok(());
        };
        tabs.tabs.remove(pos);
        if tabs.active.as_deref() == Some(id.as_str()) {
            tabs.active = None;
            tabs.tabs.get(pos.min(tabs.tabs.len().saturating_sub(1))).map(|t| t.id.clone())
        } else {
            tabs.active.clone()
        }
    };
    #[cfg(target_os = "linux")]
    {
        let id2 = id.clone();
        let _ = app.run_on_main_thread(move || gtk_layout::forget(&id2));
    }
    if let Some(wv) = app.get_webview(&id) {
        let _ = wv.close();
    }
    // Tabs that started as popups keep an empty, hidden host window.
    if let Some(host) = app.get_window(&id) {
        let _ = host.destroy();
    }
    match next {
        Some(next) => select(&app, &next)?,
        None => {
            // Never leave the browser with zero tabs.
            create_tab(&app, home(&app)?).await?;
        }
    }
    Ok(())
}

#[tauri::command]
pub fn browser_select_tab(app: AppHandle, id: String) -> Result<(), String> {
    select(&app, &id)
}

#[tauri::command]
pub fn browser_navigate(app: AppHandle, url: String) -> Result<(), String> {
    active_webview(&app)?.navigate(normalize(&url)?).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn browser_action(app: AppHandle, action: String) -> Result<(), String> {
    let wv = active_webview(&app)?;
    let js = match action.as_str() {
        "back" => "history.back()",
        "forward" => "history.forward()",
        "reload" => "location.reload()",
        "stop" => "window.stop()",
        _ => return Err("Unknown browser action".into()),
    };
    wv.eval(js).map_err(|e| e.to_string())
}

/// Turn ad blocking off/on for the active tab, then reload it.
#[tauri::command]
pub fn browser_toggle_tab_adblock(app: AppHandle) -> Result<bool, String> {
    let wv = active_webview(&app)?;
    let id = wv.label().to_string();
    let mut now_on = true;
    update_tab(&app, &id, |t| {
        t.adblock = !t.adblock;
        now_on = t.adblock;
    });
    #[cfg(target_os = "linux")]
    {
        let id2 = id.clone();
        let _ = app.run_on_main_thread(move || gtk_layout::apply_filter(&id2, now_on));
    }
    let _ = wv.eval("location.reload()");
    Ok(now_on)
}

/// The current page's URL (for "send this page to debrid").
#[tauri::command]
pub fn browser_current_url(app: AppHandle) -> Result<String, String> {
    active_webview(&app)?.url().map(|u| u.to_string()).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn browser_clear_data(app: AppHandle) -> Result<(), String> {
    active_webview(&app)?
        .clear_all_browsing_data()
        .map_err(|e| e.to_string())
}

/// The page a tab is showing (the "source" for ad-block decisions).
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn tab_url(id: &str) -> String {
    TABS.lock().unwrap().tabs.iter().find(|t| t.id == id).map(|t| t.url.clone()).unwrap_or_default()
}

pub(crate) fn tab_adblock(id: &str) -> bool {
    TABS.lock().unwrap().tabs.iter().find(|t| t.id == id).is_none_or(|t| t.adblock)
}

/// Put the browser at (x, y, width, height) in window coordinates (CSS pixels of the UI).
fn place(app: &AppHandle, x: f64, y: f64, width: f64, height: f64) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        let (x, y, w, h) = (x.round() as i32, y.round() as i32, width.round() as i32, height.round() as i32);
        app.run_on_main_thread(move || gtk_layout::place(x, y, w, h))
            .map_err(|e| e.to_string())
    }
    #[cfg(not(target_os = "linux"))]
    {
        for tab in TABS.lock().unwrap().tabs.iter() {
            if let Some(wv) = app.get_webview(&tab.id) {
                wv.set_position(LogicalPosition::new(x, y)).map_err(|e| e.to_string())?;
                wv.set_size(LogicalSize::new(width, height)).map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    }
}

/// On Linux, Tauri packs every child webview into the window's vertical GtkBox and ignores
/// positions, so webviews end up stacked top/bottom. We move the launcher UI and every
/// browser tab into a GtkOverlay instead: the UI fills the window and tabs float on top,
/// positioned with margins. All of this runs on the GTK main thread.
#[cfg(target_os = "linux")]
pub mod gtk_layout {
    use gtk::prelude::*;
    use std::cell::{Cell, RefCell};
    use std::collections::HashMap;

    thread_local! {
        static OVERLAY: RefCell<Option<gtk::Overlay>> = const { RefCell::new(None) };
        static TABS: RefCell<HashMap<String, gtk::Widget>> = RefCell::new(HashMap::new());
        static GEOMETRY: Cell<(i32, i32, i32, i32)> = const { Cell::new((0, 0, 1, 1)) };
    }

    /// Move a just-created tab webview (the last child of the window's vbox) into the overlay.
    pub fn adopt(vbox: &gtk::Box, tab_id: &str) {
        let overlay = OVERLAY.with(|o| {
            let mut o = o.borrow_mut();
            if o.is_none() {
                // First time: the launcher UI is the first child of the vbox.
                let children = vbox.children();
                let Some(main) = children.first().cloned() else { return None };
                vbox.remove(&main);
                let overlay = gtk::Overlay::new();
                overlay.add(&main);
                vbox.pack_start(&overlay, true, true, 0);
                overlay.show_all();
                *o = Some(overlay);
            }
            o.clone()
        });
        let Some(overlay) = overlay else { return };

        let new_child = vbox
            .children()
            .into_iter()
            .rev()
            .find(|c| c.clone().downcast::<gtk::Overlay>().is_err());
        let Some(tab) = new_child else { return };
        vbox.remove(&tab);
        overlay.add_overlay(&tab);
        overlay.set_overlay_pass_through(&tab, false);
        tab.set_halign(gtk::Align::Start);
        tab.set_valign(gtk::Align::Start);
        let (x, y, w, h) = GEOMETRY.with(|g| g.get());
        position(&tab, x, y, w, h);
        tab.show_all();

        allow_script_popups(&tab);
        crate::adblock::webkit::apply(&tab, crate::adblock::is_enabled() && crate::browser::tab_adblock(tab_id));
        TABS.with(|t| t.borrow_mut().insert(tab_id.to_string(), tab));
    }

    /// WebKit's popup blocker swallows links that open their target from a script (the
    /// usual "Download" button that sends you to Mega or another host). Let pages open new
    /// windows: they come to `on_new_window` and become tabs, and ad popups are already
    /// filtered by the ad blocker.
    fn allow_script_popups(widget: &gtk::Widget) {
        if widget.type_().name() != "WebKitWebView" {
            return;
        }
        let view = widget.as_ptr() as *mut webkit2gtk_sys::WebKitWebView;
        unsafe {
            let settings = webkit2gtk_sys::webkit_web_view_get_settings(view);
            if !settings.is_null() {
                webkit2gtk_sys::webkit_settings_set_javascript_can_open_windows_automatically(settings, 1);
            }
        }
    }

    fn position(widget: &gtk::Widget, x: i32, y: i32, w: i32, h: i32) {
        widget.set_margin_start(x.max(0));
        widget.set_margin_top(y.max(0));
        widget.set_size_request(w.max(1), h.max(1));
        widget.queue_resize();
    }

    pub fn place(x: i32, y: i32, w: i32, h: i32) {
        GEOMETRY.with(|g| g.set((x, y, w, h)));
        TABS.with(|t| {
            for widget in t.borrow().values() {
                position(widget, x, y, w, h);
            }
        });
    }

    pub fn forget(tab_id: &str) {
        TABS.with(|t| t.borrow_mut().remove(tab_id));
    }

    pub fn apply_filter(tab_id: &str, on: bool) {
        TABS.with(|t| {
            if let Some(widget) = t.borrow().get(tab_id) {
                crate::adblock::webkit::apply(widget, on && crate::adblock::is_enabled());
            }
        });
    }

    /// After the filter was (re)compiled or ad blocking was toggled globally.
    pub fn reapply_filters() {
        let enabled = crate::adblock::is_enabled();
        TABS.with(|t| {
            for (id, widget) in t.borrow().iter() {
                crate::adblock::webkit::apply(widget, enabled && crate::browser::tab_adblock(id));
            }
        });
    }
}

/// Open ~/.openlauncher/logs/browser.log in the default text editor.
#[tauri::command]
pub fn browser_open_log(app: AppHandle) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    let path = paths::logs().join("browser.log");
    if !path.exists() {
        std::fs::write(&path, "").map_err(|e| e.to_string())?;
    }
    app.opener()
        .open_path(path.display().to_string(), None::<&str>)
        .map_err(|e| e.to_string())
}
