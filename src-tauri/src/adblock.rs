//! Native ad blocking for the built-in browser.
//!
//! WebKitGTK can't run browser extensions (so not uBlock Origin itself), but it has a
//! built-in content blocker that understands Safari-style JSON rules. We download the
//! same filter lists uBlock Origin enables by default, convert them to those rules with
//! Brave's `adblock` crate, and have WebKit compile them once into a store on disk.
//! On later starts the compiled rules load instantly; lists refresh every few days.
//!
//! Network blocking and element hiding work. uBlock's scriptlet injection (used against
//! YouTube ads and some anti-adblock walls) has no equivalent here.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Mutex;
use tauri::{AppHandle, Manager};

use crate::{emit_ui, paths, AppState};

struct FilterList {
    name: &'static str,
    url: &'static str,
}

const LISTS: &[FilterList] = &[
    FilterList { name: "uBlock filters", url: "https://ublockorigin.github.io/uAssets/filters/filters.min.txt" },
    FilterList { name: "uBlock filters – Badware risks", url: "https://ublockorigin.github.io/uAssets/filters/badware.min.txt" },
    FilterList { name: "uBlock filters – Privacy", url: "https://ublockorigin.github.io/uAssets/filters/privacy.min.txt" },
    FilterList { name: "uBlock filters – Quick fixes", url: "https://ublockorigin.github.io/uAssets/filters/quick-fixes.min.txt" },
    FilterList { name: "uBlock filters – Unbreak", url: "https://ublockorigin.github.io/uAssets/filters/unbreak.min.txt" },
    FilterList { name: "EasyList", url: "https://easylist.to/easylist/easylist.txt" },
    FilterList { name: "EasyPrivacy", url: "https://easylist.to/easylist/easyprivacy.txt" },
    FilterList {
        name: "Peter Lowe's Ad and tracking server list",
        url: "https://pgl.yoyo.org/adservers/serverlist.php?hostformat=adblockplus&showintro=0&mimetype=plaintext",
    },
];

const REFRESH_SECS: u64 = 4 * 24 * 3600;
const STORE_ID: &str = "open-launcher-adblock";

#[derive(Serialize, Deserialize, Clone, Default, Debug)]
#[serde(rename_all = "camelCase")]
pub struct AdblockStatus {
    pub enabled: bool,
    /// "off", "updating", "compiling", "ready" or "error".
    pub state: String,
    pub rule_count: usize,
    pub updated_at: Option<u64>,
    pub message: Option<String>,
    pub lists: Vec<String>,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct Meta {
    updated_at: u64,
    rule_count: usize,
    lists: Vec<String>,
}

static STATUS: Mutex<Option<AdblockStatus>> = Mutex::new(None);

fn dir() -> PathBuf {
    paths::base().join("adblock")
}
fn meta_file() -> PathBuf {
    dir().join("meta.json")
}
fn rules_file() -> PathBuf {
    dir().join("rules.json")
}
fn store_dir() -> PathBuf {
    dir().join("store")
}

fn set_status(app: &AppHandle, f: impl FnOnce(&mut AdblockStatus)) {
    let snapshot = {
        let mut guard = STATUS.lock().unwrap();
        let status = guard.get_or_insert_with(AdblockStatus::default);
        f(status);
        status.clone()
    };
    emit_ui(app, "adblock-status", snapshot);
}

pub fn status() -> AdblockStatus {
    STATUS.lock().unwrap().clone().unwrap_or_default()
}

pub fn is_enabled() -> bool {
    STATUS.lock().unwrap().as_ref().is_some_and(|s| s.enabled)
}

/// Called once at startup (by the old built-in browser; unused while Chromium is the browser).
#[allow(dead_code)]
pub fn start(app: &AppHandle) {
    let enabled = app.state::<AppState>().settings.lock().unwrap().adblock_enabled;
    let meta: Meta = crate::store::load(&meta_file());
    set_status(app, |s| {
        s.enabled = enabled;
        s.state = if enabled { "updating".into() } else { "off".into() };
        s.rule_count = meta.rule_count;
        s.updated_at = (meta.updated_at > 0).then_some(meta.updated_at);
        s.lists = LISTS.iter().map(|l| l.name.to_string()).collect();
    });
    if enabled {
        let app = app.clone();
        tauri::async_runtime::spawn(async move { refresh(&app, false).await });
    }
}

pub fn set_enabled(app: &AppHandle, enabled: bool) {
    set_status(app, |s| {
        s.enabled = enabled;
        if !enabled {
            s.state = "off".into();
        }
    });
    if enabled {
        let app2 = app.clone();
        tauri::async_runtime::spawn(async move { refresh(&app2, false).await });
    }
    #[cfg(target_os = "linux")]
    let _ = app.run_on_main_thread(|| crate::browser::gtk_layout::reapply_filters());
}

async fn download_lists() -> Result<Vec<String>, String> {
    let client = reqwest::Client::builder()
        .user_agent("open-launcher")
        .timeout(std::time::Duration::from_secs(60))
        .build()
        .map_err(|e| e.to_string())?;
    let lists_dir = dir().join("lists");
    std::fs::create_dir_all(&lists_dir).map_err(|e| e.to_string())?;
    let mut texts = Vec::new();
    let mut failures = Vec::new();
    for (i, list) in LISTS.iter().enumerate() {
        let cache = lists_dir.join(format!("{i}.txt"));
        let fetched = async {
            client
                .get(list.url)
                .send()
                .await
                .and_then(|r| r.error_for_status())
                .map_err(|e| e.to_string())?
                .text()
                .await
                .map_err(|e| e.to_string())
        }
        .await;
        match fetched {
            Ok(text) => {
                let _ = std::fs::write(&cache, &text);
                texts.push(text);
            }
            Err(e) => {
                // Fall back to the last copy we downloaded.
                if let Ok(text) = std::fs::read_to_string(&cache) {
                    texts.push(text);
                } else {
                    failures.push(format!("{}: {e}", list.name));
                }
            }
        }
    }
    if texts.is_empty() {
        return Err(format!("Couldn't download any filter list. {}", failures.join("; ")));
    }
    Ok(texts)
}

fn convert(texts: Vec<String>) -> Result<(String, usize), String> {
    let mut set = adblock::lists::FilterSet::new(true);
    for text in texts {
        set.add_filter_list(text, adblock::lists::ParseOptions::default());
    }
    let (rules, _unsupported) = set
        .into_content_blocking()
        .map_err(|_| "Couldn't convert the filter lists".to_string())?;
    let count = rules.len();
    let json = serde_json::to_string(&rules).map_err(|e| e.to_string())?;
    Ok((json, count))
}

/// Download (if stale or forced), convert and compile. Safe to call any time.
pub async fn refresh(app: &AppHandle, force: bool) {
    #[cfg(windows)]
    {
        refresh_engine(app, force).await;
        return;
    }
    #[allow(unreachable_code)]
    let _ = std::fs::create_dir_all(dir());
    let meta: Meta = crate::store::load(&meta_file());
    let stale = paths::now_secs().saturating_sub(meta.updated_at) > REFRESH_SECS;

    if !force && !stale && rules_file().exists() {
        // Rules are fresh: load the compiled copy, and compile only if that copy is missing.
        set_status(app, |s| s.state = "compiling".into());
        load_or_compile(app, None, meta.rule_count);
        return;
    }

    set_status(app, |s| {
        s.state = "updating".into();
        s.message = Some("Downloading filter lists…".into());
    });
    let result = async {
        let texts = download_lists().await?;
        tauri::async_runtime::spawn_blocking(move || convert(texts))
            .await
            .map_err(|e| e.to_string())?
    }
    .await;

    match result {
        Ok((json, count)) => {
            let _ = std::fs::write(rules_file(), &json);
            let meta = Meta {
                updated_at: paths::now_secs(),
                rule_count: count,
                lists: LISTS.iter().map(|l| l.name.to_string()).collect(),
            };
            let _ = crate::store::save(&meta_file(), &meta);
            set_status(app, |s| {
                s.state = "compiling".into();
                s.message = Some(format!("Compiling {count} rules (only needed after an update)…"));
                s.rule_count = count;
                s.updated_at = Some(meta.updated_at);
            });
            load_or_compile(app, Some(json), count);
        }
        Err(e) => {
            if rules_file().exists() {
                // Keep using the old rules.
                load_or_compile(app, None, meta.rule_count);
                set_status(app, |s| s.message = Some(format!("Update failed, using the previous lists: {e}")));
            } else {
                set_status(app, |s| {
                    s.state = "error".into();
                    s.message = Some(e);
                });
            }
        }
    }
}

/// `fresh_json` = newly converted rules that must be compiled; None = try the compiled store first.
fn load_or_compile(app: &AppHandle, fresh_json: Option<String>, count: usize) {
    #[cfg(target_os = "linux")]
    {
        let app2 = app.clone();
        let _ = app.run_on_main_thread(move || {
            let done_app = app2.clone();
            let done = Box::new(move |result: Result<(), String>| {
                set_status(&done_app, |s| match result {
                    Ok(()) => {
                        s.state = "ready".into();
                        s.message = None;
                        s.rule_count = count;
                    }
                    Err(e) => {
                        s.state = "error".into();
                        s.message = Some(format!("WebKit couldn't compile the rules: {e}"));
                    }
                });
            });
            match fresh_json {
                Some(json) => webkit::compile(json, done),
                None => webkit::load_or_compile_file(done),
            }
        });
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (fresh_json, count);
        set_status(app, |s| {
            s.state = "error".into();
            s.message = Some("Ad blocking is only implemented on Linux".into());
        });
    }
}

// ---------------------------------------------------------------------------
// WebKitGTK content filter FFI (main thread only)
// ---------------------------------------------------------------------------

#[cfg(target_os = "linux")]
pub mod webkit {
    use glib::translate::{from_glib_full, ToGlibPtr};
    use gtk::prelude::*;
    use std::cell::Cell;
    use std::ffi::CString;
    use std::ptr;
    use webkit2gtk_sys as wk;

    type Done = Box<dyn FnOnce(Result<(), String>)>;

    thread_local! {
        static STORE: Cell<*mut wk::WebKitUserContentFilterStore> = const { Cell::new(ptr::null_mut()) };
        static FILTER: Cell<*mut wk::WebKitUserContentFilter> = const { Cell::new(ptr::null_mut()) };
    }

    fn store() -> *mut wk::WebKitUserContentFilterStore {
        STORE.with(|s| {
            if s.get().is_null() {
                let path = super::store_dir();
                let _ = std::fs::create_dir_all(&path);
                let c = CString::new(path.display().to_string()).unwrap();
                s.set(unsafe { wk::webkit_user_content_filter_store_new(c.as_ptr()) });
            }
            s.get()
        })
    }

    fn set_filter(filter: *mut wk::WebKitUserContentFilter) {
        let old = FILTER.with(|f| f.replace(filter));
        if !old.is_null() {
            unsafe { wk::webkit_user_content_filter_unref(old) };
        }
        crate::browser::gtk_layout::reapply_filters();
    }

    unsafe fn finish(
        filter: *mut wk::WebKitUserContentFilter,
        error: *mut glib::ffi::GError,
    ) -> Result<(), String> {
        if filter.is_null() {
            let err: glib::Error = unsafe { from_glib_full(error) };
            Err(err.message().to_string())
        } else {
            set_filter(filter);
            Ok(())
        }
    }

    unsafe extern "C" fn save_cb(
        source: *mut glib::gobject_ffi::GObject,
        res: *mut gio::ffi::GAsyncResult,
        data: glib::ffi::gpointer,
    ) {
        let done: Box<Done> = unsafe { Box::from_raw(data as *mut Done) };
        let mut error = ptr::null_mut();
        let filter = unsafe { wk::webkit_user_content_filter_store_save_finish(source as *mut _, res, &mut error) };
        done(unsafe { finish(filter, error) });
    }

    unsafe extern "C" fn load_cb(
        source: *mut glib::gobject_ffi::GObject,
        res: *mut gio::ffi::GAsyncResult,
        data: glib::ffi::gpointer,
    ) {
        let done: Box<Done> = unsafe { Box::from_raw(data as *mut Done) };
        let mut error = ptr::null_mut();
        let filter = unsafe { wk::webkit_user_content_filter_store_load_finish(source as *mut _, res, &mut error) };
        if filter.is_null() {
            if !error.is_null() {
                unsafe { glib::ffi::g_error_free(error) };
            }
            // Not compiled yet (or the store was cleared): compile from rules.json.
            match std::fs::read_to_string(super::rules_file()) {
                Ok(json) => compile(json, *done),
                Err(e) => done(Err(e.to_string())),
            }
        } else {
            set_filter(filter);
            done(Ok(()));
        }
    }

    pub fn compile(json: String, done: Done) {
        let bytes = glib::Bytes::from_owned(json.into_bytes());
        let id = CString::new(super::STORE_ID).unwrap();
        let data = Box::into_raw(Box::new(done)) as glib::ffi::gpointer;
        unsafe {
            wk::webkit_user_content_filter_store_save(
                store(),
                id.as_ptr(),
                bytes.to_glib_none().0,
                ptr::null_mut(),
                Some(save_cb),
                data,
            );
        }
    }

    pub fn load_or_compile_file(done: Done) {
        let id = CString::new(super::STORE_ID).unwrap();
        let data = Box::into_raw(Box::new(done)) as glib::ffi::gpointer;
        unsafe {
            wk::webkit_user_content_filter_store_load(store(), id.as_ptr(), ptr::null_mut(), Some(load_cb), data);
        }
    }

    /// Add or remove the compiled filter on one browser tab's WebKitWebView.
    pub fn apply(widget: &gtk::Widget, on: bool) {
        if widget.type_().name() != "WebKitWebView" {
            return;
        }
        let view = widget.as_ptr() as *mut wk::WebKitWebView;
        unsafe {
            let manager = wk::webkit_web_view_get_user_content_manager(view);
            if manager.is_null() {
                return;
            }
            wk::webkit_user_content_manager_remove_all_filters(manager);
            let filter = FILTER.with(|f| f.get());
            if on && !filter.is_null() {
                wk::webkit_user_content_manager_add_filter(manager, filter);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn adblock_status() -> AdblockStatus {
    status()
}

#[tauri::command]
pub async fn adblock_update(app: AppHandle) -> Result<(), String> {
    if !is_enabled() {
        return Err("Turn ad blocking on first.".into());
    }
    refresh(&app, true).await;
    Ok(())
}

// ---------------------------------------------------------------------------
// Windows: WebView2 has no content blocker, so every request a browser tab makes is
// checked against Brave's adblock engine (the same uBlock/EasyList lists), and matching
// requests get an empty "blocked" response. Per-site element hiding is injected as CSS.
// ---------------------------------------------------------------------------

/// The last downloaded copy of each list, if all of them are on disk.
#[cfg_attr(not(windows), allow(dead_code))]
fn cached_texts() -> Option<Vec<String>> {
    let lists_dir = dir().join("lists");
    let texts: Vec<String> = (0..LISTS.len())
        .filter_map(|i| std::fs::read_to_string(lists_dir.join(format!("{i}.txt"))).ok())
        .collect();
    (texts.len() == LISTS.len()).then_some(texts)
}

#[cfg(windows)]
async fn refresh_engine(app: &AppHandle, force: bool) {
    let _ = std::fs::create_dir_all(dir());
    let meta: Meta = crate::store::load(&meta_file());
    let stale = paths::now_secs().saturating_sub(meta.updated_at) > REFRESH_SECS;
    let cached = if force || stale { None } else { cached_texts() };
    let (texts, downloaded) = match cached {
        Some(t) => (t, false),
        None => {
            set_status(app, |s| {
                s.state = "updating".into();
                s.message = Some("Downloading filter lists…".into());
            });
            match download_lists().await {
                Ok(t) => (t, true),
                Err(e) => {
                    set_status(app, |s| {
                        s.state = "error".into();
                        s.message = Some(e);
                    });
                    return;
                }
            }
        }
    };
    let count: usize = texts
        .iter()
        .map(|t| t.lines().filter(|l| !l.trim().is_empty() && !l.starts_with('!') && !l.starts_with('[')).count())
        .sum();
    set_status(app, |s| {
        s.state = "compiling".into();
        s.message = Some(format!("Loading {count} filter rules…"));
    });
    let built = tauri::async_runtime::spawn_blocking(move || {
        let mut set = adblock::lists::FilterSet::new(false);
        for text in texts {
            set.add_filter_list(text, adblock::lists::ParseOptions::default());
        }
        adblock::Engine::new_with_filter_set(set)
    })
    .await;
    match built {
        Ok(engine) => {
            engine::set(engine);
            let updated_at = if downloaded { paths::now_secs() } else { meta.updated_at };
            let _ = crate::store::save(
                &meta_file(),
                &Meta { updated_at, rule_count: count, lists: LISTS.iter().map(|l| l.name.to_string()).collect() },
            );
            set_status(app, |s| {
                s.state = "ready".into();
                s.message = None;
                s.rule_count = count;
                s.updated_at = Some(updated_at);
            });
        }
        Err(e) => set_status(app, |s| {
            s.state = "error".into();
            s.message = Some(e.to_string());
        }),
    }
}

#[cfg(windows)]
pub mod engine {
    use std::sync::{Arc, RwLock};

    static ENGINE: RwLock<Option<Arc<adblock::Engine>>> = RwLock::new(None);

    pub fn set(engine: adblock::Engine) {
        *ENGINE.write().unwrap() = Some(Arc::new(engine));
    }

    fn get() -> Option<Arc<adblock::Engine>> {
        ENGINE.read().unwrap().clone()
    }

    pub fn should_block(url: &str, source: &str, kind: &str) -> bool {
        let Some(engine) = get() else { return false };
        match adblock::request::Request::new(url, source, kind, "GET") {
            Ok(request) => engine.check_network_request(&request).should_block(),
            Err(_) => false,
        }
    }

    /// JavaScript that adds a stylesheet hiding this site's ad elements.
    pub fn cosmetic_js(url: &str) -> Option<String> {
        let engine = get()?;
        let resources = engine.url_cosmetic_resources(url);
        if resources.hide_selectors.is_empty() {
            return None;
        }
        // One rule per selector: a single unsupported selector can't disable the rest.
        let css: String = resources
            .hide_selectors
            .iter()
            .map(|s| format!("{s}{{display:none!important}}\n"))
            .collect();
        let css = serde_json::to_string(&css).ok()?;
        Some(format!(
            "(function(){{var c={css};function a(){{if(document.getElementById('ol-adblock'))return;\
             var s=document.createElement('style');s.id='ol-adblock';s.textContent=c;\
             (document.head||document.documentElement).appendChild(s);}}a();\
             document.addEventListener('DOMContentLoaded',a);}})();"
        ))
    }
}

#[cfg(windows)]
pub mod webview2 {
    use webview2_com::Microsoft::Web::WebView2::Win32::*;
    use webview2_com::{take_pwstr, WebResourceRequestedEventHandler};
    use windows::core::{w, PWSTR};

    fn kind(ctx: COREWEBVIEW2_WEB_RESOURCE_CONTEXT) -> &'static str {
        match ctx {
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT => "document",
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_STYLESHEET => "stylesheet",
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_IMAGE => "image",
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_MEDIA => "media",
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FONT => "font",
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_SCRIPT => "script",
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_XML_HTTP_REQUEST | COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FETCH => "xmlhttprequest",
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_WEBSOCKET => "websocket",
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_PING => "ping",
            _ => "other",
        }
    }

    /// Hook a browser tab's requests. Runs on the UI thread (via `with_webview`).
    ///
    /// `referer`: for tabs a page opened as a new window. WebView2 sends no Referer on the
    /// first request of a window the app takes over, and file hosts reject that
    /// ("Referrer not allowed"), so it's added the way Chrome would send it.
    pub fn install(pw: tauri::webview::PlatformWebview, tab_id: String, referer: Option<String>) {
        let result: windows::core::Result<()> = (|| {
            let core = unsafe { pw.controller().CoreWebView2()? };
            let env = pw.environment();
            // Remember the engine's real User-Agent for handing downloads to aria2.
            if let Ok(settings) = unsafe { core.Settings() }.and_then(|s| windows::core::Interface::cast::<ICoreWebView2Settings2>(&s)) {
                let mut ua = PWSTR::null();
                if unsafe { settings.UserAgent(&mut ua) }.is_ok() {
                    crate::browser::set_engine_ua(take_pwstr(ua));
                }
            }
            unsafe { core.AddWebResourceRequestedFilter(w!("*"), COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL)? };
            let mut pending_referer = referer;
            let handler = WebResourceRequestedEventHandler::create(Box::new(move |_webview, args| {
                let Some(args) = args else { return Ok(()) };
                let mut ctx = COREWEBVIEW2_WEB_RESOURCE_CONTEXT::default();
                unsafe { args.ResourceContext(&mut ctx)? };
                // Never block the page itself, only what it loads.
                if ctx == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT {
                    if let Some(referer) = pending_referer.take() {
                        let request = unsafe { args.Request()? };
                        let headers = unsafe { request.Headers()? };
                        let mut has = windows::core::BOOL(0);
                        unsafe { headers.Contains(w!("Referer"), &mut has)? };
                        if !has.as_bool() {
                            unsafe { headers.SetHeader(w!("Referer"), &windows::core::HSTRING::from(referer.as_str()))? };
                            crate::browser::log_event(&tab_id, "REFERER", &referer);
                        }
                    }
                    return Ok(());
                }
                if !super::is_enabled() || !crate::browser::tab_adblock(&tab_id) {
                    return Ok(());
                }
                let request = unsafe { args.Request()? };
                let mut uri = PWSTR::null();
                unsafe { request.Uri(&mut uri)? };
                let uri = take_pwstr(uri);
                let source = crate::browser::tab_url(&tab_id);
                if super::engine::should_block(&uri, &source, kind(ctx)) {
                    crate::browser::log_event(&tab_id, "AD-BLOCKED", &format!("{} {uri}", kind(ctx)));
                    let response = unsafe {
                        env.CreateWebResourceResponse(None::<&windows::Win32::System::Com::IStream>, 403, w!("Blocked"), w!(""))?
                    };
                    unsafe { args.SetResponse(&response)? };
                }
                Ok(())
            }));
            let mut token = 0i64;
            unsafe { core.add_WebResourceRequested(&handler, &mut token)? };
            Ok(())
        })();
        if let Err(e) = result {
            eprintln!("ad blocker: couldn't hook the tab: {e}");
        }
    }
}
