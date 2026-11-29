//! Download manager built on aria2.
//!
//! The app starts its own `aria2c` with JSON-RPC on a random localhost port, protected
//! by a random secret, and tied to the app's lifetime with `--stop-with-process`.
//! The app keeps its own record of each download (in `downloads.json`) so downloads
//! survive restarts: unfinished ones are re-added to aria2 on startup and aria2
//! continues the partial files.
//!
//! When a game download finishes it is post-processed: archives are extracted into the
//! library, plain files (like an installer `.exe`) get their own folder. The result is
//! then "ready" for the user to pick the executable and add it to the library.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tauri::{AppHandle, Manager, State};

use crate::settings::Settings;
use crate::debrid::{self, DebridJob, JobKind, Provider, Started};
use crate::{AppState, extract, library, paths, proton, store};

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Kind {
    Game,
    Proton { checksum_url: Option<String> },
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Status {
    /// Being downloaded on the debrid service's servers.
    Remote,
    Waiting,
    Active,
    Paused,
    Error,
    /// Extracting / installing.
    Processing,
    /// One volume of a multi-part archive; extract when all parts are downloaded.
    Multipart,
    /// Extracted into the library; waiting for the user to add it as a game.
    Ready,
    Done,
    Failed,
}

impl Status {
    fn in_aria2(self) -> bool {
        matches!(self, Status::Waiting | Status::Active | Status::Paused)
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Download {
    pub id: String,
    #[serde(default)]
    pub gid: Option<String>,
    pub url: String,
    #[serde(default)]
    pub headers: Vec<String>,
    pub kind: Kind,
    /// "browser", "manual", "magnet" or "proton".
    pub source: String,
    pub name: String,
    pub status: Status,
    #[serde(default)]
    pub total: u64,
    #[serde(default)]
    pub completed: u64,
    #[serde(default)]
    pub speed: u64,
    #[serde(default)]
    pub files: Vec<PathBuf>,
    #[serde(default)]
    pub error: Option<String>,
    pub dir: PathBuf,
    #[serde(default)]
    pub result: Option<PathBuf>,
    #[serde(default)]
    pub torrent_name: Option<String>,
    pub created: u64,
    /// Downloaded by the built-in browser itself rather than aria2.
    #[serde(default)]
    pub browser_managed: bool,
    /// Set when a debrid service handles this download.
    #[serde(default)]
    pub debrid: Option<DebridJob>,
    #[serde(default)]
    pub user_agent: Option<String>,
    /// Debrid downloads can have several files; each is its own aria2 download.
    #[serde(default)]
    pub parts: Vec<Part>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Part {
    pub url: String,
    #[serde(default)]
    pub out: Option<String>,
    #[serde(default)]
    pub gid: Option<String>,
    #[serde(default)]
    pub total: u64,
    #[serde(default)]
    pub completed: u64,
    #[serde(default)]
    pub speed: u64,
    #[serde(default)]
    pub done: bool,
    #[serde(default)]
    pub file: Option<PathBuf>,
}

pub struct NewDownload {
    pub url: String,
    pub headers: Vec<String>,
    pub name: Option<String>,
    pub kind: Kind,
    pub source: String,
    /// The browser's User-Agent, so the site sees the same client that holds its cookies
    /// (Cloudflare ties its clearance cookie to the User-Agent).
    pub user_agent: Option<String>,
}

// ---------------------------------------------------------------------------
// aria2 process + RPC
// ---------------------------------------------------------------------------

pub struct Aria2 {
    port: u16,
    secret: String,
    http: reqwest::Client,
    child: Mutex<Option<std::process::Child>>,
}

impl Aria2 {
    pub fn spawn(settings: &Settings) -> Result<Self, String> {
        let bin = paths::which("aria2c").ok_or("aria2c is missing. It ships next to the launcher; if you moved the launcher's files, put them back together, or install aria2 from your package manager.")?;
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .and_then(|l| l.local_addr())
            .map(|a| a.port())
            .map_err(|e| e.to_string())?;
        let secret = uuid::Uuid::new_v4().simple().to_string();
        let log =
            std::fs::File::create(paths::logs().join("aria2.log")).map_err(|e| e.to_string())?;
        let connections = settings.connections_per_server.clamp(1, 16).to_string();
        let mut command = std::process::Command::new(bin);
        let child = paths::quiet_std(&mut command)
            .arg("--enable-rpc=true")
            .arg("--rpc-listen-all=false")
            .arg(format!("--rpc-listen-port={port}"))
            .arg(format!("--rpc-secret={secret}"))
            .arg(format!("--dir={}", paths::downloads().display()))
            .arg(format!("--stop-with-process={}", std::process::id()))
            .arg(format!(
                "--max-concurrent-downloads={}",
                settings.max_concurrent_downloads.max(1)
            ))
            .arg(format!("--max-connection-per-server={connections}"))
            .arg(format!("--split={connections}"))
            .arg("--min-split-size=4M")
            .arg("--continue=true")
            .arg("--file-allocation=none")
            .arg("--auto-file-renaming=true")
            .arg("--content-disposition-default-utf8=true")
            .arg("--max-tries=5")
            .arg("--retry-wait=5")
            .arg("--follow-torrent=mem")
            .arg("--seed-time=0")
            .arg("--console-log-level=warn")
            .arg("--summary-interval=0")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(log)
            .spawn()
            .map_err(|e| format!("Couldn't start aria2c: {e}"))?;
        Ok(Self {
            port,
            secret,
            http: reqwest::Client::new(),
            child: Mutex::new(Some(child)),
        })
    }

    pub async fn call(&self, method: &str, params: Vec<Value>) -> Result<Value, String> {
        let mut all = vec![json!(format!("token:{}", self.secret))];
        all.extend(params);
        let body = json!({ "jsonrpc": "2.0", "id": "tl", "method": method, "params": all });
        let url = format!("http://127.0.0.1:{}/jsonrpc", self.port);
        let mut last_err = String::new();
        // aria2 takes a moment to open its port after starting.
        for _ in 0..40 {
            match self.http.post(&url).json(&body).send().await {
                Ok(resp) => {
                    let value: Value = resp.json().await.map_err(|e| e.to_string())?;
                    if let Some(err) = value.get("error") {
                        return Err(err["message"].as_str().unwrap_or("aria2 error").to_string());
                    }
                    return Ok(value["result"].clone());
                }
                Err(e) if e.is_connect() => {
                    last_err = e.to_string();
                    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                }
                Err(e) => return Err(e.to_string()),
            }
        }
        Err(format!("aria2 isn't responding: {last_err}"))
    }

    pub fn kill(&self) {
        if let Some(mut child) = self.child.lock().unwrap().take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn aria2(state: &AppState) -> Result<&Aria2, String> {
    state
        .aria2
        .as_ref()
        .ok_or_else(|| "aria2 isn't running. Install it with: sudo pacman -S aria2".to_string())
}

async fn add_to_aria2(
    aria2: &Aria2,
    url: &str,
    headers: &[String],
    dir: &Path,
    out: Option<&str>,
    paused: bool,
    user_agent: Option<&str>,
) -> Result<String, String> {
    let mut opts = json!({
        "dir": dir.display().to_string(),
        "user-agent": user_agent.unwrap_or(crate::browser::USER_AGENT),
    });
    if !headers.is_empty() {
        opts["header"] = json!(headers);
    }
    if let Some(out) = out {
        opts["out"] = json!(out);
    }
    if paused {
        opts["pause"] = json!("true");
    }
    let gid = aria2.call("aria2.addUri", vec![json!([url]), opts]).await?;
    gid.as_str()
        .map(str::to_string)
        .ok_or_else(|| "aria2 returned no id".into())
}

// ---------------------------------------------------------------------------
// Bookkeeping
// ---------------------------------------------------------------------------

pub fn save(state: &AppState) {
    let list = state.downloads.lock().unwrap().clone();
    if let Err(e) = store::save(&paths::downloads_file(), &list) {
        eprintln!("Failed to save downloads: {e}");
    }
}

pub fn emit_list(app: &AppHandle) {
    let list = app.state::<AppState>().downloads.lock().unwrap().clone();
    crate::emit_ui(&app, "downloads", list);
}

fn update<F: FnOnce(&mut Download)>(app: &AppHandle, id: &str, f: F) {
    let state = app.state::<AppState>();
    {
        let mut list = state.downloads.lock().unwrap();
        if let Some(dl) = list.iter_mut().find(|d| d.id == id) {
            f(dl);
        }
    }
    save(&state);
    emit_list(app);
}

fn get(state: &AppState, id: &str) -> Result<Download, String> {
    state
        .downloads
        .lock()
        .unwrap()
        .iter()
        .find(|d| d.id == id)
        .cloned()
        .ok_or_else(|| "Download not found".into())
}

fn new_record(new: &NewDownload, dir: PathBuf, status: Status) -> Download {
    let name = new.name.clone().unwrap_or_else(|| {
        tauri::Url::parse(&new.url)
            .ok()
            .and_then(|u| {
                u.path_segments()
                    .and_then(|mut s| s.next_back().map(str::to_string))
                    .filter(|s| !s.is_empty())
            })
            .map(|s| percent_decode(&s))
            .unwrap_or_else(|| new.url.chars().take(80).collect())
    });
    Download {
        id: uuid::Uuid::new_v4().to_string(),
        gid: None,
        url: new.url.clone(),
        headers: new.headers.clone(),
        kind: new.kind.clone(),
        source: new.source.clone(),
        name,
        status,
        total: 0,
        completed: 0,
        speed: 0,
        files: vec![],
        error: None,
        dir,
        result: None,
        torrent_name: None,
        created: paths::now_secs(),
        browser_managed: false,
        debrid: None,
        parts: vec![],
        user_agent: new.user_agent.clone(),
    }
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
            if let Ok(b) = u8::from_str_radix(hex, 16) {
                out.push(b);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn dir_for(kind: &Kind) -> PathBuf {
    match kind {
        Kind::Game => paths::downloads(),
        Kind::Proton { .. } => paths::proton_downloads(),
    }
}

/// Queue a download in aria2 and start tracking it.
pub async fn enqueue(app: &AppHandle, new: NewDownload) -> Result<Download, String> {
    let state = app.state::<AppState>();
    let aria2 = aria2(&state)?;
    let dir = dir_for(&new.kind);
    // Browser downloads keep the name the site gave the file.
    let out = match new.kind {
        Kind::Proton { .. } => new.name.as_deref(),
        Kind::Game if new.source == "browser" => new.name.as_deref(),
        Kind::Game => None,
    };
    let gid = add_to_aria2(aria2, &new.url, &new.headers, &dir, out, false, new.user_agent.as_deref()).await?;
    let mut record = new_record(&new, dir, Status::Waiting);
    record.gid = Some(gid);
    state.downloads.lock().unwrap().insert(0, record.clone());
    save(&state);
    emit_list(app);
    crate::emit_ui(&app, "download-added", record.clone());
    Ok(record)
}

/// Track a download the browser performs itself (fallback mode, or blob:/data: URLs).
pub fn track_browser_download(app: &AppHandle, url: &str, destination: &Path) -> String {
    let state = app.state::<AppState>();
    let new = NewDownload {
        url: url.to_string(),
        headers: vec![],
        name: destination
            .file_name()
            .map(|n| n.to_string_lossy().into_owned()),
        kind: Kind::Game,
        source: "browser".into(),
        user_agent: None,
    };
    let mut record = new_record(&new, paths::downloads(), Status::Active);
    record.browser_managed = true;
    record.files = vec![destination.to_path_buf()];
    let id = record.id.clone();
    state.downloads.lock().unwrap().insert(0, record.clone());
    save(&state);
    emit_list(app);
    crate::emit_ui(&app, "download-added", record);
    id
}

pub fn rename_record(app: &AppHandle, id: &str, name: Option<String>) {
    if let Some(name) = name {
        update(app, id, |d| d.name = name);
    }
}

/// Progress of a download the bundled browser does itself; `finished` = the saved file.
pub fn browser_download_progress(app: &AppHandle, id: &str, total: u64, received: u64, finished: Option<PathBuf>) {
    let done = finished.is_some();
    update(app, id, |d| {
        d.total = total;
        d.completed = received;
        if let Some(path) = finished {
            d.files = vec![path];
            d.status = Status::Processing;
        }
    });
    if done {
        spawn_postprocess(app.clone(), id.to_string(), false);
    }
}

pub fn browser_download_failed(app: &AppHandle, id: &str, message: &str) {
    update(app, id, |d| {
        d.status = Status::Failed;
        d.error = Some(message.to_string());
    });
}

pub fn browser_download_finished(app: &AppHandle, url: &str, path: Option<PathBuf>, success: bool) {
    let id = {
        let state = app.state::<AppState>();
        let list = state.downloads.lock().unwrap();
        list.iter()
            .find(|d| d.browser_managed && d.status == Status::Active && d.url == url)
            .map(|d| d.id.clone())
    };
    let Some(id) = id else { return };
    if success {
        update(app, &id, |d| {
            if let Some(p) = path {
                d.files = vec![p];
            }
            if let Some(size) = d
                .files
                .first()
                .and_then(|f| f.metadata().ok())
                .map(|m| m.len())
            {
                d.total = size;
                d.completed = size;
            }
            d.status = Status::Processing;
        });
        spawn_postprocess(app.clone(), id, false);
    } else {
        update(app, &id, |d| {
            d.status = Status::Failed;
            d.error = Some("The browser download failed or was cancelled.".into());
        });
    }
}

// ---------------------------------------------------------------------------
// Polling loop
// ---------------------------------------------------------------------------

pub fn start(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        resume_unfinished(&app).await;
        loop {
            poll(&app).await;
            tokio::time::sleep(std::time::Duration::from_millis(1000)).await;
        }
    });
}

async fn resume_unfinished(app: &AppHandle) {
    let state = app.state::<AppState>();
    let pending: Vec<Download> = state.downloads.lock().unwrap().clone();
    for dl in pending {
        if dl.browser_managed && dl.status == Status::Active {
            update(app, &dl.id, |d| {
                d.status = Status::Failed;
                d.error = Some(
                    "Interrupted when the app closed. Download it again from the browser.".into(),
                );
            });
        } else if dl.status.in_aria2() && !dl.parts.is_empty() {
            if let Err(e) = start_parts(app, dl.clone(), dl.status == Status::Paused).await {
                update(app, &dl.id, |d| {
                    d.status = Status::Error;
                    d.error = Some(e);
                });
            }
        } else if dl.status.in_aria2() {
            let Ok(aria2) = aria2(&state) else { continue };
            // Re-use the known file name so aria2 continues the partial file.
            let out = if dl.torrent_name.is_none() {
                dl.files
                    .first()
                    .and_then(|f| f.file_name())
                    .map(|n| n.to_string_lossy().into_owned())
            } else {
                None
            };
            let result = add_to_aria2(aria2, &dl.url, &dl.headers, &dl.dir, out.as_deref(), dl.status == Status::Paused, dl.user_agent.as_deref())
            .await;
            update(app, &dl.id, |d| match result {
                Ok(gid) => d.gid = Some(gid),
                Err(e) => {
                    d.status = Status::Error;
                    d.error = Some(e);
                }
            });
        } else if dl.status == Status::Processing {
            // The app closed mid-extraction: run it again.
            spawn_postprocess(app.clone(), dl.id.clone(), false);
        }
    }
    emit_list(app);
}

fn num(v: &Value) -> u64 {
    v.as_str().and_then(|s| s.parse().ok()).unwrap_or(0)
}

async fn poll(app: &AppHandle) {
    let state = app.state::<AppState>();
    let Some(aria2) = state.aria2.as_ref() else {
        return;
    };
    let tracked: Vec<(String, String)> = state
        .downloads
        .lock()
        .unwrap()
        .iter()
        .filter(|d| d.status.in_aria2() && !d.browser_managed && d.parts.is_empty())
        .filter_map(|d| d.gid.clone().map(|g| (d.id.clone(), g)))
        .collect();
    poll_parts(app, aria2).await;
    if TICK.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % 5 == 0 {
        poll_remote(app).await;
    }
    if tracked.is_empty() {
        return;
    }

    let keys = json!([
        "status",
        "totalLength",
        "completedLength",
        "downloadSpeed",
        "errorMessage",
        "files",
        "followedBy",
        "bittorrent"
    ]);
    let mut dirty = false;
    let mut finished = Vec::new();
    for (id, gid) in tracked {
        let result = aria2
            .call("aria2.tellStatus", vec![json!(gid), keys.clone()])
            .await;
        let mut list = state.downloads.lock().unwrap();
        let Some(dl) = list.iter_mut().find(|d| d.id == id) else {
            continue;
        };
        let before = dl.status;
        match result {
            Ok(v) => {
                dl.total = num(&v["totalLength"]);
                dl.completed = num(&v["completedLength"]);
                dl.speed = num(&v["downloadSpeed"]);
                if let Some(name) = v["bittorrent"]["info"]["name"].as_str() {
                    dl.torrent_name = Some(name.to_string());
                    dl.name = name.to_string();
                }
                let files: Vec<PathBuf> = v["files"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|f| f["path"].as_str())
                            .filter(|p| !p.is_empty() && !p.starts_with("[METADATA]"))
                            .map(PathBuf::from)
                            .collect()
                    })
                    .unwrap_or_default();
                if !files.is_empty() {
                    if dl.torrent_name.is_none() {
                        if let Some(n) = files[0].file_name() {
                            dl.name = n.to_string_lossy().into_owned();
                        }
                    }
                    dl.files = files;
                }
                let followed_by = v["followedBy"]
                    .as_array()
                    .and_then(|a| a.first())
                    .and_then(|g| g.as_str())
                    .map(str::to_string);
                match v["status"].as_str().unwrap_or("") {
                    "active" => dl.status = Status::Active,
                    "waiting" => dl.status = Status::Waiting,
                    "paused" => dl.status = Status::Paused,
                    "complete" => {
                        if let Some(next) = followed_by {
                            // Magnet metadata or a .torrent file finished; the real download continues under a new id.
                            dl.gid = Some(next);
                            dirty = true;
                        } else {
                            dl.status = Status::Processing;
                            dl.speed = 0;
                            finished.push(id.clone());
                        }
                    }
                    "error" => {
                        dl.status = Status::Error;
                        dl.speed = 0;
                        dl.error = v["errorMessage"].as_str().map(str::to_string);
                    }
                    "removed" => {
                        dl.status = Status::Failed;
                        dl.error = Some("Removed from aria2".into());
                    }
                    _ => {}
                }
            }
            Err(e) if e.contains("not found") => {
                dl.status = Status::Error;
                dl.error = Some("aria2 lost track of this download. Press Retry.".into());
            }
            Err(_) => {}
        }
        if dl.status != before {
            dirty = true;
        }
    }
    if dirty {
        save(&state);
    }
    emit_list(app);
    for id in finished {
        spawn_postprocess(app.clone(), id, false);
    }
}

// ---------------------------------------------------------------------------
// Post-processing (extract / install)
// ---------------------------------------------------------------------------

pub fn spawn_postprocess(app: AppHandle, id: String, force_multipart: bool) {
    tauri::async_runtime::spawn(async move {
        postprocess(&app, &id, force_multipart).await;
    });
}

async fn postprocess(app: &AppHandle, id: &str, force_multipart: bool) {
    let state = app.state::<AppState>();
    let Ok(dl) = get(&state, id) else { return };
    update(app, id, |d| {
        d.status = Status::Processing;
        d.error = None;
    });

    let outcome = match &dl.kind {
        Kind::Proton { checksum_url } => match dl.files.first() {
            Some(file) => proton::install_downloaded(app, file, checksum_url.as_deref())
                .await
                .map(|p| (Status::Done, Some(p), vec![])),
            None => Err("Downloaded file is missing".into()),
        },
        Kind::Game => process_game(app, &dl, force_multipart).await,
    };

    let sibling_files: Vec<PathBuf>;
    match outcome {
        Ok((status, result, consumed)) => {
            sibling_files = consumed;
            update(app, id, |d| {
                d.status = status;
                d.result = result.clone();
            });
            // Other parts of the same multi-volume set are handled too.
            if !sibling_files.is_empty() {
                {
                    let mut list = state.downloads.lock().unwrap();
                    for d in list
                        .iter_mut()
                        .filter(|d| d.id != id && d.status == Status::Multipart)
                    {
                        if d.files.iter().any(|f| sibling_files.contains(f)) {
                            d.status = Status::Done;
                            d.result = result.clone();
                        }
                    }
                }
                save(&state);
                emit_list(app);
            }
            match &dl.kind {
                Kind::Proton { .. } => {
                    crate::emit_ui(&app, "proton-installed", ());
                }
                Kind::Game if status == Status::Ready => {
                    crate::emit_ui(&app, "download-ready", id.to_string());
                }
                _ => {}
            }
        }
        Err(e) => update(app, id, |d| {
            d.status = Status::Failed;
            d.error = Some(e);
        }),
    }
}

async fn move_path(from: &Path, to: &Path) -> Result<(), String> {
    // Same drive: an instant rename. Different drive: copy, then delete the original.
    if std::fs::rename(from, to).is_ok() {
        return Ok(());
    }
    let (from, to) = (from.to_path_buf(), to.to_path_buf());
    tauri::async_runtime::spawn_blocking(move || {
        copy_tree(&from, &to)?;
        if from.is_dir() {
            std::fs::remove_dir_all(&from)
        } else {
            std::fs::remove_file(&from)
        }
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| format!("Couldn't move the files: {e}"))
}

fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    if from.is_file() {
        std::fs::copy(from, to)?;
        return Ok(());
    }
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

/// Returns (status, result folder, archive files that were consumed).
async fn process_game(
    app: &AppHandle,
    dl: &Download,
    force_multipart: bool,
) -> Result<(Status, Option<PathBuf>, Vec<PathBuf>), String> {
    let settings = app.state::<AppState>().settings.lock().unwrap().clone();
    let library = settings.library_path.clone();
    std::fs::create_dir_all(&library).map_err(|e| e.to_string())?;

    let files: Vec<PathBuf> = dl.files.iter().filter(|f| f.exists()).cloned().collect();
    if files.is_empty() {
        return Err("The downloaded file is missing.".into());
    }

    let root = match &dl.torrent_name {
        Some(name) if dl.dir.join(name).exists() => dl.dir.join(name),
        _ if files.len() > 1 => files[0].parent().map(Path::to_path_buf).unwrap_or_default(),
        _ => files[0].clone(),
    };

    let extract_archive = |archive: PathBuf| {
        let library = library.clone();
        async move {
            let set = if extract::is_multivolume(&archive) {
                extract::volume_set(&archive)
            } else {
                vec![archive.clone()]
            };
            let out = extract::extract_into(&archive, &library, None).await?;
            if settings.delete_archive_after_extract {
                for f in &set {
                    let _ = std::fs::remove_file(f);
                }
            }
            Ok::<_, String>((Status::Ready, Some(out), set))
        }
    };

    if root.is_file() {
        if extract::is_multivolume(&root) && !force_multipart {
            return Ok((Status::Multipart, None, vec![]));
        }
        if extract::is_archive(&root) {
            return extract_archive(root).await;
        }
        // A plain file (e.g. an installer .exe): give it its own folder in the library.
        let stem = root
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Game".into());
        let folder = paths::unique_path(library.join(paths::sanitize_name(&stem)));
        std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
        move_path(&root, &folder.join(root.file_name().unwrap_or_default())).await?;
        return Ok((Status::Ready, Some(folder), vec![]));
    }

    // A folder (multi-file torrent). If it holds one archive (or one multi-part set), extract it.
    let mut firsts: Vec<PathBuf> = Vec::new();
    for entry in std::fs::read_dir(&root)
        .map_err(|e| e.to_string())?
        .flatten()
    {
        let path = entry.path();
        if path.is_file() && extract::is_archive(&path) {
            let first = extract::volume_set(&path)
                .into_iter()
                .next()
                .unwrap_or(path);
            if !firsts.contains(&first) {
                firsts.push(first);
            }
        }
    }
    if firsts.len() == 1 {
        return extract_archive(firsts.remove(0)).await;
    }
    let name = root
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Game".into());
    let target = paths::unique_path(library.join(paths::sanitize_name(&name)));
    move_path(&root, &target).await?;
    Ok((Status::Ready, Some(target), vec![]))
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn list_downloads(state: State<'_, AppState>) -> Vec<Download> {
    state.downloads.lock().unwrap().clone()
}

#[tauri::command]
pub async fn add_download(app: AppHandle, url: String) -> Result<String, String> {
    let url = url.trim().to_string();
    let source = if url.starts_with("magnet:") {
        "magnet"
    } else if url.starts_with("http://") || url.starts_with("https://") || url.starts_with("ftp://")
    {
        "manual"
    } else {
        return Err("Enter an http(s), ftp or magnet link.".into());
    };
    submit(
        &app,
        NewDownload {
            url,
            headers: vec![],
            name: None,
            kind: Kind::Game,
            source: source.into(),
            user_agent: None,
        },
    )
    .await
}

/// Send a link through the active debrid service, even if it isn't a known hoster.
#[tauri::command]
pub async fn debrid_send(app: AppHandle, url: String) -> Result<String, String> {
    let state = app.state::<AppState>();
    let (provider, token) = debrid::active(&state).ok_or("Link a debrid account in Settings first.")?;
    let new = NewDownload {
        url: url.trim().to_string(),
        headers: vec![],
        name: None,
        kind: Kind::Game,
        source: "debrid".into(),
        user_agent: None,
    };
    if new.url.starts_with("magnet:") {
        start_debrid_magnet(&app, provider, &token, new).await?;
    } else if new.url.starts_with("http://") || new.url.starts_with("https://") {
        start_debrid_link(&app, provider, &token, new).await?;
    } else {
        return Err("Only http(s) and magnet links can be sent to debrid.".into());
    }
    Ok(provider.label().to_string())
}

#[tauri::command]
pub async fn pause_download(app: AppHandle, id: String) -> Result<(), String> {
    let state = app.state::<AppState>();
    let dl = get(&state, &id)?;
    let aria2 = aria2(&state)?;
    if !dl.parts.is_empty() {
        for gid in dl.parts.iter().filter(|p| !p.done).filter_map(|p| p.gid.clone()) {
            let _ = aria2.call("aria2.pause", vec![json!(gid)]).await;
        }
    } else {
        let gid = dl.gid.ok_or("Not an aria2 download")?;
        aria2.call("aria2.pause", vec![json!(gid)]).await?;
    }
    update(&app, &id, |d| d.status = Status::Paused);
    Ok(())
}

#[tauri::command]
pub async fn resume_download(app: AppHandle, id: String) -> Result<(), String> {
    let state = app.state::<AppState>();
    let dl = get(&state, &id)?;
    let aria2 = aria2(&state)?;
    if dl.status == Status::Paused && !dl.parts.is_empty() {
        for gid in dl.parts.iter().filter(|p| !p.done).filter_map(|p| p.gid.clone()) {
            let _ = aria2.call("aria2.unpause", vec![json!(gid)]).await;
        }
        update(&app, &id, |d| d.status = Status::Waiting);
        return Ok(());
    }
    if dl.debrid.is_some() {
        return retry_debrid(&app, dl).await;
    }
    if dl.status == Status::Paused {
        if let Some(gid) = &dl.gid {
            aria2.call("aria2.unpause", vec![json!(gid)]).await?;
            update(&app, &id, |d| d.status = Status::Waiting);
            return Ok(());
        }
    }
    if dl.browser_managed {
        return Err(
            "Browser downloads can't be retried here. Download it again from the browser.".into(),
        );
    }
    // Retry: hand it to aria2 again (it continues any partial file).
    if let Some(gid) = &dl.gid {
        let _ = aria2
            .call("aria2.removeDownloadResult", vec![json!(gid)])
            .await;
    }
    let out = if dl.torrent_name.is_none() {
        dl.files
            .first()
            .and_then(|f| f.file_name())
            .map(|n| n.to_string_lossy().into_owned())
    } else {
        None
    };
    let gid = add_to_aria2(aria2, &dl.url, &dl.headers, &dl.dir, out.as_deref(), false, dl.user_agent.as_deref()).await?;
    update(&app, &id, |d| {
        d.gid = Some(gid);
        d.status = Status::Waiting;
        d.error = None;
    });
    Ok(())
}

#[tauri::command]
pub async fn cancel_download(app: AppHandle, id: String, delete_files: bool) -> Result<(), String> {
    let state = app.state::<AppState>();
    let dl = get(&state, &id)?;
    if dl.status == Status::Processing {
        return Err("Wait for extraction to finish.".into());
    }
    if let Ok(aria2) = aria2(&state) {
        let unfinished = !dl.parts.iter().all(|p| p.done);
        for gid in dl.parts.iter().filter_map(|p| p.gid.clone()) {
            if unfinished {
                let _ = aria2.call("aria2.forceRemove", vec![json!(gid.clone())]).await;
            }
            let _ = aria2.call("aria2.removeDownloadResult", vec![json!(gid)]).await;
        }
    }
    if let (Some(gid), Ok(aria2)) = (&dl.gid, aria2(&state)) {
        if dl.status.in_aria2() {
            let _ = aria2.call("aria2.forceRemove", vec![json!(gid)]).await;
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        }
        let _ = aria2
            .call("aria2.removeDownloadResult", vec![json!(gid)])
            .await;
    }
    if delete_files {
        for f in &dl.files {
            if paths::is_inside(f, &paths::downloads()) {
                let _ = std::fs::remove_file(f);
                let _ = std::fs::remove_file(PathBuf::from(format!("{}.aria2", f.display())));
            }
        }
        if let Some(name) = &dl.torrent_name {
            let dir = dl.dir.join(name);
            if paths::is_inside(&dir, &paths::downloads()) && dir.is_dir() {
                let _ = std::fs::remove_dir_all(&dir);
            }
        }
    }
    state.downloads.lock().unwrap().retain(|d| d.id != id);
    save(&state);
    emit_list(&app);
    Ok(())
}

#[tauri::command]
pub fn clear_finished_downloads(app: AppHandle) {
    let state = app.state::<AppState>();
    state
        .downloads
        .lock()
        .unwrap()
        .retain(|d| !matches!(d.status, Status::Done | Status::Failed));
    save(&state);
    emit_list(&app);
}

/// Manually extract (multi-part sets, or retry after a failure).
#[tauri::command]
pub fn extract_download(app: AppHandle, id: String) -> Result<(), String> {
    let state = app.state::<AppState>();
    let dl = get(&state, &id)?;
    if !matches!(dl.status, Status::Multipart | Status::Failed) {
        return Err("Nothing to extract".into());
    }
    spawn_postprocess(app.clone(), id, true);
    Ok(())
}

/// Turn a ready download into a library game.
#[tauri::command]
pub fn import_download(
    app: AppHandle,
    id: String,
    name: String,
    executable: String,
) -> Result<library::Game, String> {
    let state = app.state::<AppState>();
    let dl = get(&state, &id)?;
    let folder = dl
        .result
        .clone()
        .ok_or("This download has no extracted folder")?;
    let exe = PathBuf::from(&executable);
    if !paths::is_inside(&exe, &folder) {
        return Err("Pick an executable inside the downloaded folder.".into());
    }
    let game = library::create_game(&state, name, exe, Some(folder))?;
    update(&app, &id, |d| d.status = Status::Done);
    crate::emit_ui(&app, "library-changed", ());
    Ok(game)
}

// ---------------------------------------------------------------------------
// Routing and debrid jobs
// ---------------------------------------------------------------------------

static TICK: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Route a link: magnets and supported hoster links go through the active debrid service
/// (when enabled in settings), everything else straight to aria2. Returns who handles it.
pub async fn submit(app: &AppHandle, new: NewDownload) -> Result<String, String> {
    let state = app.state::<AppState>();
    let (for_magnets, for_hosters) = {
        let s = state.settings.lock().unwrap();
        (s.debrid_for_magnets, s.debrid_for_hosters)
    };
    if let Some((provider, token)) = debrid::active(&state) {
        let is_magnet = new.url.starts_with("magnet:");
        if is_magnet && for_magnets {
            start_debrid_magnet(app, provider, &token, new).await?;
            return Ok(provider.label().to_string());
        }
        if !is_magnet && for_hosters && debrid::is_supported_hoster(provider, &token, &new.url).await {
            let fallback = NewDownload {
                url: new.url.clone(),
                headers: new.headers.clone(),
                name: new.name.clone(),
                kind: new.kind.clone(),
                source: new.source.clone(),
                user_agent: new.user_agent.clone(),
            };
            match start_debrid_link(app, provider, &token, new).await {
                Ok(()) => return Ok(provider.label().to_string()),
                // e.g. a hoster's own CDN link after a free-download wait: just download it.
                Err(_) => {
                    enqueue(app, fallback).await?;
                    return Ok("aria2".into());
                }
            }
        }
    }
    enqueue(app, new).await?;
    Ok("aria2".into())
}

fn magnet_name(magnet: &str) -> Option<String> {
    tauri::Url::parse(magnet)
        .ok()?
        .query_pairs()
        .find(|(k, _)| k == "dn")
        .map(|(_, v)| v.into_owned())
}

fn insert_record(app: &AppHandle, record: Download) {
    let state = app.state::<AppState>();
    let is_new = {
        let mut list = state.downloads.lock().unwrap();
        if let Some(existing) = list.iter_mut().find(|d| d.id == record.id) {
            *existing = record.clone();
            false
        } else {
            list.insert(0, record.clone());
            true
        }
    };
    save(&state);
    emit_list(app);
    if is_new {
        crate::emit_ui(app, "download-added", record);
    }
}

async fn start_debrid_magnet(
    app: &AppHandle,
    provider: Provider,
    token: &str,
    new: NewDownload,
) -> Result<(), String> {
    let job = debrid::add_magnet(provider, token, &new.url).await?;
    let mut record = new_record(&new, paths::downloads(), Status::Remote);
    record.name = magnet_name(&new.url).unwrap_or_else(|| "Torrent".into());
    record.debrid = Some(job);
    insert_record(app, record);
    Ok(())
}

async fn start_debrid_link(
    app: &AppHandle,
    provider: Provider,
    token: &str,
    new: NewDownload,
) -> Result<(), String> {
    let mut record = new_record(&new, paths::downloads(), Status::Remote);
    match debrid::add_link(provider, token, &new.url).await? {
        Started::Direct { url, name } => {
            record.name = name.clone();
            record.debrid = Some(DebridJob {
                provider,
                kind: JobKind::Webdl,
                remote_id: String::new(),
                source_link: new.url.clone(),
                remote_progress: 1.0,
                remote_status: "unrestricted".into(),
            });
            record.parts = vec![Part { url, out: Some(name), ..Default::default() }];
            start_parts(app, record, false).await
        }
        Started::Remote(job) => {
            record.debrid = Some(job);
            insert_record(app, record);
            Ok(())
        }
    }
}

/// Hand every unfinished part to aria2, in the record's own folder under downloads/.
async fn start_parts(app: &AppHandle, mut record: Download, paused: bool) -> Result<(), String> {
    let state = app.state::<AppState>();
    let aria2 = aria2(&state)?;
    if record.torrent_name.is_none() {
        let stem = std::path::Path::new(&record.name)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| record.name.clone());
        let folder = paths::unique_path(record.dir.join(paths::sanitize_name(&stem)));
        record.torrent_name = folder.file_name().map(|n| n.to_string_lossy().into_owned());
    }
    let folder = record.dir.join(record.torrent_name.clone().unwrap_or_default());
    std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
    for part in record.parts.iter_mut().filter(|p| !p.done) {
        part.gid = Some(add_to_aria2(aria2, &part.url, &[], &folder, part.out.as_deref(), paused, None).await?);
    }
    record.status = if paused { Status::Paused } else { Status::Waiting };
    record.error = None;
    insert_record(app, record);
    Ok(())
}

async fn poll_parts(app: &AppHandle, aria2: &Aria2) {
    let state = app.state::<AppState>();
    let records: Vec<Download> = state
        .downloads
        .lock()
        .unwrap()
        .iter()
        .filter(|d| d.status.in_aria2() && !d.parts.is_empty())
        .cloned()
        .collect();
    let keys = json!(["status", "totalLength", "completedLength", "downloadSpeed", "errorMessage", "files"]);
    let mut changed = false;
    for mut dl in records {
        let before = dl.status;
        let mut any_active = false;
        let mut error = None;
        for part in dl.parts.iter_mut().filter(|p| !p.done) {
            let Some(gid) = part.gid.clone() else { continue };
            match aria2.call("aria2.tellStatus", vec![json!(gid), keys.clone()]).await {
                Ok(v) => {
                    part.total = num(&v["totalLength"]);
                    part.completed = num(&v["completedLength"]);
                    part.speed = num(&v["downloadSpeed"]);
                    if let Some(path) = v["files"][0]["path"].as_str().filter(|p| !p.is_empty()) {
                        part.file = Some(PathBuf::from(path));
                    }
                    match v["status"].as_str().unwrap_or("") {
                        "complete" => {
                            part.done = true;
                            part.speed = 0;
                        }
                        "active" => any_active = true,
                        "error" => {
                            error = Some(v["errorMessage"].as_str().unwrap_or("Download failed").to_string())
                        }
                        _ => {}
                    }
                }
                Err(e) if e.contains("not found") => {
                    error = Some("aria2 lost track of this download. Press Retry.".into());
                }
                Err(_) => {}
            }
        }
        dl.total = dl.parts.iter().map(|p| p.total).sum();
        dl.completed = dl.parts.iter().map(|p| p.completed).sum();
        dl.speed = dl.parts.iter().map(|p| p.speed).sum();
        dl.files = dl.parts.iter().filter_map(|p| p.file.clone()).collect();
        let all_done = dl.parts.iter().all(|p| p.done);
        if let Some(e) = error {
            dl.status = Status::Error;
            dl.error = Some(format!("{e} (debrid links expire; Retry asks for fresh ones)"));
            dl.speed = 0;
        } else if all_done {
            dl.status = Status::Processing;
        } else if dl.status != Status::Paused {
            dl.status = if any_active { Status::Active } else { Status::Waiting };
        }
        if dl.status != before {
            changed = true;
        }
        let id = dl.id.clone();
        let finished = all_done && dl.status == Status::Processing;
        {
            let mut list = state.downloads.lock().unwrap();
            if let Some(existing) = list.iter_mut().find(|d| d.id == id) {
                // Don't overwrite a pause/cancel that happened while we were polling.
                if existing.status.in_aria2() {
                    *existing = dl;
                }
            }
        }
        if finished {
            spawn_postprocess(app.clone(), id, false);
        }
    }
    if changed {
        save(&state);
    }
}

async fn poll_remote(app: &AppHandle) {
    let state = app.state::<AppState>();
    let jobs: Vec<(String, DebridJob)> = state
        .downloads
        .lock()
        .unwrap()
        .iter()
        .filter(|d| d.status == Status::Remote)
        .filter_map(|d| d.debrid.clone().map(|j| (d.id.clone(), j)))
        .collect();
    for (id, job) in jobs {
        let Some(token) = debrid::token(job.provider) else {
            update(app, &id, |d| {
                d.status = Status::Error;
                d.error = Some(format!("Your {} account isn't linked any more.", job.provider.label()));
            });
            continue;
        };
        let remote = match debrid::poll(&token, &job).await {
            Ok(r) => r,
            Err(e) => {
                update(app, &id, |d| d.error = Some(e));
                continue;
            }
        };
        if let Some(e) = remote.error {
            update(app, &id, |d| {
                d.status = Status::Error;
                d.error = Some(e);
            });
            continue;
        }
        update(app, &id, |d| {
            if let Some(job) = d.debrid.as_mut() {
                job.remote_progress = remote.progress;
                job.remote_status = remote.status.clone();
            }
            if let Some(name) = &remote.name {
                d.name = name.clone();
            }
            d.total = remote.size;
            d.completed = (remote.size as f64 * remote.progress) as u64;
            d.error = None;
        });
        if remote.done {
            match debrid::links(&token, &job).await {
                Ok(links) => {
                    let Ok(mut record) = get(&state, &id) else { continue };
                    record.parts = links
                        .into_iter()
                        .map(|(url, out)| Part { url, out, ..Default::default() })
                        .collect();
                    record.total = 0;
                    record.completed = 0;
                    if let Err(e) = start_parts(app, record, false).await {
                        update(app, &id, |d| {
                            d.status = Status::Error;
                            d.error = Some(e);
                        });
                    }
                }
                Err(e) => update(app, &id, |d| {
                    d.status = Status::Error;
                    d.error = Some(e);
                }),
            }
        }
    }
}

/// Retry a debrid download: re-poll the remote job, or ask for fresh direct links.
async fn retry_debrid(app: &AppHandle, dl: Download) -> Result<(), String> {
    let job = dl.debrid.clone().ok_or("Not a debrid download")?;
    let token = debrid::token(job.provider).ok_or("Link the debrid account again first.")?;
    let state = app.state::<AppState>();
    if let Ok(aria2) = aria2(&state) {
        for part in dl.parts.iter().filter(|p| !p.done) {
            if let Some(gid) = &part.gid {
                let _ = aria2.call("aria2.forceRemove", vec![json!(gid)]).await;
                let _ = aria2.call("aria2.removeDownloadResult", vec![json!(gid)]).await;
            }
        }
    }
    if dl.parts.is_empty() {
        // Failed while still on the debrid server: just poll again.
        update(app, &dl.id, |d| {
            d.status = Status::Remote;
            d.error = None;
        });
        return Ok(());
    }
    let links = if job.remote_id.is_empty() {
        match debrid::add_link(job.provider, &token, &job.source_link).await? {
            Started::Direct { url, name } => vec![(url, Some(name))],
            Started::Remote(j) => {
                update(app, &dl.id, |d| {
                    d.debrid = Some(j);
                    d.parts.clear();
                    d.status = Status::Remote;
                });
                return Ok(());
            }
        }
    } else {
        debrid::links(&token, &job).await?
    };
    let mut record = dl;
    // Keep finished files; same file names so aria2 continues partial ones.
    let done: Vec<String> = record
        .parts
        .iter()
        .filter(|p| p.done)
        .filter_map(|p| p.out.clone())
        .collect();
    let old_files: Vec<(Option<String>, Option<PathBuf>)> =
        record.parts.iter().map(|p| (p.out.clone(), p.file.clone())).collect();
    record.parts = links
        .into_iter()
        .map(|(url, out)| {
            let finished = out.as_ref().is_some_and(|o| done.contains(o));
            let file = old_files.iter().find(|(o, _)| *o == out && finished).and_then(|(_, f)| f.clone());
            Part { url, out, done: finished, file, ..Default::default() }
        })
        .collect();
    start_parts(app, record, false).await
}
