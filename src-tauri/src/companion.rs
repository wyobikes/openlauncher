//! The launcher's side of the browser companion extension.
//!
//! A tiny HTTP endpoint on 127.0.0.1 (random port, random key). Only the companion
//! extension knows the key: it's written into the extension's `config.js`, which lives in
//! the launcher's own data folder. Web pages can't read it, so they can't use the endpoint.
//!
//! - `POST /download`: the browser started (and paused) a download. We try the fast
//!   downloader; the answer tells the extension to cancel the browser's copy (we have it)
//!   or resume it (the host refused us, so the browser finishes it itself).
//! - `POST /browser-download/start|update`: a download the browser is doing itself; when
//!   it completes, the file is extracted into the library like any other download.
//! - `POST /magnet`, `/link`, `/debrid`: magnet clicks and the right-click menu items.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Mutex;
use tauri::{AppHandle, Manager};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::downloads::{self, Kind, NewDownload, Status};
use crate::{emit_ui, paths, AppState};

const MANIFEST: &str = include_str!("../companion/manifest.json");
const BACKGROUND: &str = include_str!("../companion/background.js");
const MAGNET: &str = include_str!("../companion/magnet.js");

#[derive(Serialize, Deserialize, Default, Clone)]
struct Endpoint {
    port: u16,
    token: String,
}

static ENDPOINT: Mutex<Option<Endpoint>> = Mutex::new(None);
/// Browser download id → launcher download record id.
static BROWSER_DOWNLOADS: Mutex<Option<HashMap<i64, String>>> = Mutex::new(None);

pub fn extension_dir() -> PathBuf {
    paths::base().join("chromium").join("companion")
}
fn endpoint_file() -> PathBuf {
    paths::base().join("chromium").join("companion.json")
}

/// Write the extension (with the current port and key) where Chromium loads it from.
pub fn write_extension() -> Result<PathBuf, String> {
    let endpoint = ENDPOINT.lock().unwrap().clone().ok_or("The browser link isn't running")?;
    let dir = extension_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let config = format!(
        "const OPEN_LAUNCHER = {};\n",
        json!({ "port": endpoint.port, "token": endpoint.token })
    );
    for (name, text) in [("manifest.json", MANIFEST), ("background.js", BACKGROUND), ("magnet.js", MAGNET), ("config.js", config.as_str())] {
        let path = dir.join(name);
        if std::fs::read_to_string(&path).ok().as_deref() != Some(text) {
            std::fs::write(&path, text).map_err(|e| e.to_string())?;
        }
    }
    Ok(dir)
}

/// Start the endpoint (at app start). Reuses the last port and key when possible, so a
/// browser that's already open keeps working across launcher restarts.
pub async fn start(app: AppHandle) {
    let saved: Endpoint = crate::store::load(&endpoint_file());
    let listener = match tokio::net::TcpListener::bind(("127.0.0.1", saved.port)).await {
        Ok(l) if saved.port != 0 => l,
        _ => match tokio::net::TcpListener::bind(("127.0.0.1", 0)).await {
            Ok(l) => l,
            Err(e) => {
                eprintln!("browser link: can't listen: {e}");
                return;
            }
        },
    };
    let port = listener.local_addr().map(|a| a.port()).unwrap_or(0);
    let token = if saved.token.len() >= 32 && saved.port == port {
        saved.token
    } else {
        format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple())
    };
    let endpoint = Endpoint { port, token };
    let _ = std::fs::create_dir_all(paths::base().join("chromium"));
    let _ = crate::store::save(&endpoint_file(), &endpoint);
    *ENDPOINT.lock().unwrap() = Some(endpoint.clone());
    let _ = write_extension();

    loop {
        let Ok((stream, peer)) = listener.accept().await else { continue };
        if !peer.ip().is_loopback() {
            continue;
        }
        let app = app.clone();
        let token = endpoint.token.clone();
        tauri::async_runtime::spawn(async move {
            let _ = serve(app, stream, &token).await;
        });
    }
}

async fn serve(app: AppHandle, mut stream: tokio::net::TcpStream, token: &str) -> std::io::Result<()> {
    // Read the request head.
    let mut buf = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
        if buf.len() > 64 * 1024 {
            return respond(&mut stream, 431, json!({ "error": "headers too large" })).await;
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
    let mut lines = head.lines();
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("").to_string();
    let mut content_length = 0usize;
    let mut given_token = String::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            match k.trim().to_ascii_lowercase().as_str() {
                "content-length" => content_length = v.trim().parse().unwrap_or(0),
                "x-open-launcher-token" => given_token = v.trim().to_string(),
                _ => {}
            }
        }
    }
    if method == "OPTIONS" {
        return respond(&mut stream, 204, Value::Null).await;
    }
    if method != "POST" || given_token != token || content_length > 1024 * 1024 {
        return respond(&mut stream, 403, json!({ "error": "forbidden" })).await;
    }
    let mut body = buf[head_end..].to_vec();
    while body.len() < content_length {
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    let request: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let reply = route(&app, &path, &request).await;
    respond(&mut stream, 200, reply).await
}

async fn respond(stream: &mut tokio::net::TcpStream, status: u16, body: Value) -> std::io::Result<()> {
    let text = if body.is_null() { String::new() } else { body.to_string() };
    let head = format!(
        "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        text.len()
    );
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(text.as_bytes()).await?;
    stream.shutdown().await
}

/// The same calls the companion extension makes, for Electron's embedded browser.
pub async fn call(app: &AppHandle, path: &str, body: &Value) -> Value {
    route(app, path, body).await
}

fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or("")
}

async fn route(app: &AppHandle, path: &str, req: &Value) -> Value {
    match path {
        "/download" => json!({ "action": take_download(app, req).await }),
        "/browser-download/start" => {
            let id = req["downloadId"].as_i64().unwrap_or(-1);
            let url = s(req, "url");
            let file = PathBuf::from(s(req, "filename"));
            let record = downloads::track_browser_download(app, url, &file);
            if file.as_os_str().is_empty() {
                downloads::rename_record(app, &record, Some(display_name(url)));
            }
            BROWSER_DOWNLOADS.lock().unwrap().get_or_insert_with(HashMap::new).insert(id, record);
            emit_ui(app, "browser-download", json!({ "url": url, "handledBy": "browser" }));
            json!({ "ok": true })
        }
        "/browser-download/update" => {
            let id = req["downloadId"].as_i64().unwrap_or(-1);
            let Some(record) = BROWSER_DOWNLOADS.lock().unwrap().as_ref().and_then(|m| m.get(&id).cloned()) else {
                return json!({ "ok": false });
            };
            let total = req["totalBytes"].as_u64().unwrap_or(0);
            let received = req["bytesReceived"].as_u64().unwrap_or(0);
            let file = s(req, "filename");
            if !file.is_empty() {
                downloads::rename_record(app, &record, PathBuf::from(file).file_name().map(|n| n.to_string_lossy().into_owned()));
            }
            match s(req, "state") {
                "complete" => {
                    BROWSER_DOWNLOADS.lock().unwrap().as_mut().map(|m| m.remove(&id));
                    downloads::browser_download_progress(app, &record, total, received, Some(PathBuf::from(file)));
                }
                "interrupted" => {
                    BROWSER_DOWNLOADS.lock().unwrap().as_mut().map(|m| m.remove(&id));
                    let reason = s(req, "error");
                    downloads::browser_download_failed(app, &record, &format!("The browser's download stopped ({reason})."));
                }
                _ => downloads::browser_download_progress(app, &record, total, received, None),
            }
            json!({ "ok": true })
        }
        "/magnet" => {
            let url = s(req, "url");
            if url.starts_with("magnet:?") && url.len() < 8192 {
                submit(app, url.to_string(), vec![], "magnet", None).await;
            }
            json!({ "ok": true })
        }
        "/link" => {
            let url = s(req, "url");
            let referrer = s(req, "referrer");
            let headers = if referrer.starts_with("http") { vec![format!("Referer: {referrer}")] } else { vec![] };
            if url.starts_with("http") || url.starts_with("magnet:") {
                submit(app, url.to_string(), headers, "browser", None).await;
            }
            json!({ "ok": true })
        }
        "/debrid" => {
            match downloads::debrid_send(app.clone(), s(req, "url").to_string()).await {
                Ok(via) => emit_ui(app, "browser-download", json!({ "url": s(req, "url"), "handledBy": via })),
                Err(e) => emit_ui(app, "browser-error", e),
            }
            json!({ "ok": true })
        }
        _ => json!({ "error": "unknown" }),
    }
}

fn display_name(url: &str) -> String {
    url.split('?').next().and_then(|u| u.rsplit('/').next()).filter(|s| !s.is_empty()).unwrap_or("download").to_string()
}

async fn submit(app: &AppHandle, url: String, headers: Vec<String>, source: &str, user_agent: Option<String>) -> Option<String> {
    let new = NewDownload { url: url.clone(), headers, name: None, kind: Kind::Game, source: source.into(), user_agent };
    match downloads::submit(app, new).await {
        Ok(via) => {
            emit_ui(app, "browser-download", json!({ "url": url, "handledBy": via }));
            Some(via)
        }
        Err(e) => {
            emit_ui(app, "browser-error", e);
            None
        }
    }
}

/// Decide whether the launcher takes a download ("cancel" the browser's copy) or the
/// browser keeps it ("resume"). We take it once aria2 is actually receiving data (or a
/// debrid service has it); if the host refuses aria2, the browser finishes it.
async fn take_download(app: &AppHandle, req: &Value) -> &'static str {
    let state = app.state::<AppState>();
    let to_aria2 = state.settings.lock().unwrap().send_browser_downloads_to_aria2 && state.aria2.is_some();
    if !to_aria2 {
        return "resume";
    }
    let url = s(req, "url").to_string();
    let mut headers = Vec::new();
    if !s(req, "cookie").is_empty() {
        headers.push(format!("Cookie: {}", s(req, "cookie")));
    }
    if s(req, "referrer").starts_with("http") {
        headers.push(format!("Referer: {}", s(req, "referrer")));
    }
    let before: HashSet<String> = state.downloads.lock().unwrap().iter().map(|d| d.id.clone()).collect();
    let new = NewDownload {
        url: url.clone(),
        headers,
        name: Some(s(req, "filename").to_string()).filter(|n| !n.is_empty()),
        kind: Kind::Game,
        source: "browser".into(),
        user_agent: Some(s(req, "userAgent").to_string()).filter(|u| !u.is_empty()),
    };
    let via = match downloads::submit(app, new).await {
        Ok(via) => via,
        Err(_) => return "resume",
    };
    if via != "aria2" {
        // A debrid service took it.
        emit_ui(app, "browser-download", json!({ "url": url, "handledBy": via }));
        return "cancel";
    }
    let Some(id) = state.downloads.lock().unwrap().iter().find(|d| !before.contains(&d.id)).map(|d| d.id.clone()) else {
        return "resume";
    };
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        let current = state.downloads.lock().unwrap().iter().find(|d| d.id == id).map(|d| (d.status, d.completed));
        match current {
            None => return "resume",
            Some((Status::Active, done)) if done > 0 => break,
            Some((Status::Processing | Status::Ready | Status::Done | Status::Multipart, _)) => break,
            Some((Status::Error | Status::Failed, _)) => {
                // The host refused aria2 (e.g. 403): drop our copy, let the browser do it.
                let _ = downloads::cancel_download(app.clone(), id, true).await;
                crate::browser::log_event("browser", "FALLBACK", &format!("host refused the fast downloader: {url}"));
                return "resume";
            }
            _ => {}
        }
        if tokio::time::Instant::now() > deadline {
            break; // queued behind other downloads: aria2 keeps it.
        }
        tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    }
    emit_ui(app, "browser-download", json!({ "url": url, "handledBy": "aria2" }));
    "cancel"
}
