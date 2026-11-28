//! Debrid services: Real-Debrid and TorBox.
//!
//! A debrid service downloads torrents (and files from one-click hosters like 1fichier,
//! Mega, Rapidgator …) on its own servers, then gives you fast direct HTTPS links. We use
//! it like this:
//!
//! - **Magnet links** → added to the debrid account → we poll until the service has the
//!   files → request direct links → aria2 downloads them into one folder → normal
//!   extraction into the library.
//! - **Hoster links** → Real-Debrid "unrestricts" them immediately into a direct link;
//!   TorBox creates a "web download" which we poll like a torrent.
//!
//! API tokens are stored in `~/.openlauncher/secrets.json` (permissions 0600) and are
//! never sent to the UI.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Mutex;
use tauri::{AppHandle, Manager, State};

use crate::{paths, store, AppState};

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    Realdebrid,
    Torbox,
}

impl Provider {
    pub fn label(self) -> &'static str {
        match self {
            Provider::Realdebrid => "Real-Debrid",
            Provider::Torbox => "TorBox",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum JobKind {
    Torrent,
    Webdl,
}

/// A download that is (or was) handled by a debrid service.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct DebridJob {
    pub provider: Provider,
    pub kind: JobKind,
    /// The service's id for the torrent / web download.
    pub remote_id: String,
    /// The original link (magnet or hoster URL) so links can be requested again.
    pub source_link: String,
    /// 0..1 progress on the debrid server.
    #[serde(default)]
    pub remote_progress: f64,
    #[serde(default)]
    pub remote_status: String,
}

// ---------------------------------------------------------------------------
// Secrets
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize, Default)]
struct Secrets {
    #[serde(default)]
    realdebrid: Option<String>,
    #[serde(default)]
    torbox: Option<String>,
}

fn secrets_file() -> std::path::PathBuf {
    paths::base().join("secrets.json")
}

fn load_secrets() -> Secrets {
    store::load(&secrets_file())
}

fn save_secrets(secrets: &Secrets) -> Result<(), String> {
    store::save(&secrets_file(), secrets)?;
    // Windows: the file is inside the user's profile, which other users can't read.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(secrets_file(), std::fs::Permissions::from_mode(0o600)).map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub fn token(provider: Provider) -> Option<String> {
    let s = load_secrets();
    match provider {
        Provider::Realdebrid => s.realdebrid,
        Provider::Torbox => s.torbox,
    }
    .filter(|t| !t.is_empty())
}

/// The provider to use right now, with its token, if one is linked and active.
pub fn active(state: &AppState) -> Option<(Provider, String)> {
    let provider = state.settings.lock().unwrap().debrid_provider?;
    token(provider).map(|t| (provider, t))
}

// ---------------------------------------------------------------------------
// HTTP helpers
// ---------------------------------------------------------------------------

const RD: &str = "https://api.real-debrid.com/rest/1.0";
const TB: &str = "https://api.torbox.app/v1/api";

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent("open-launcher")
        .timeout(std::time::Duration::from_secs(60))
        .build()
        .expect("http client")
}

async fn rd_response(resp: reqwest::Response) -> Result<Value, String> {
    let status = resp.status();
    let text = resp.text().await.map_err(|e| e.to_string())?;
    if status.is_success() {
        if text.trim().is_empty() {
            return Ok(Value::Null); // 204
        }
        return serde_json::from_str(&text).map_err(|e| format!("Real-Debrid sent bad JSON: {e}"));
    }
    let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    let msg = v["error"].as_str().unwrap_or("request failed");
    let hint = match v["error_code"].as_i64() {
        Some(8) => " Your API token is wrong or expired. Link the account again.",
        Some(16) => " That host isn't supported by Real-Debrid.",
        Some(20) => " A premium account is needed.",
        Some(21) => " Too many active downloads on your account.",
        Some(23) => " Your traffic is used up.",
        Some(24) => " The file is unavailable on the host.",
        _ => "",
    };
    Err(format!("Real-Debrid: {msg} (HTTP {status}).{hint}"))
}

async fn rd_get(token: &str, path: &str) -> Result<Value, String> {
    let resp = client()
        .get(format!("{RD}{path}"))
        .bearer_auth(token)
        .send()
        .await
        .map_err(|e| format!("Couldn't reach Real-Debrid: {e}"))?;
    rd_response(resp).await
}

async fn rd_post(token: &str, path: &str, form: &[(&str, &str)]) -> Result<Value, String> {
    let resp = client()
        .post(format!("{RD}{path}"))
        .bearer_auth(token)
        .form(form)
        .send()
        .await
        .map_err(|e| format!("Couldn't reach Real-Debrid: {e}"))?;
    rd_response(resp).await
}

/// TorBox wraps everything in {success, error, detail, data} and often uses 500 for client errors.
async fn tb_response(resp: reqwest::Response) -> Result<Value, String> {
    let status = resp.status();
    let text = resp.text().await.map_err(|e| e.to_string())?;
    let v: Value = serde_json::from_str(&text)
        .map_err(|_| format!("TorBox returned HTTP {status}: {}", text.chars().take(200).collect::<String>()))?;
    if v["success"].as_bool() == Some(true) {
        return Ok(v["data"].clone());
    }
    let code = v["error"].as_str().unwrap_or("ERROR");
    let detail = v["detail"].as_str().unwrap_or("");
    let hint = match code {
        "BAD_TOKEN" | "AUTH_ERROR" | "NO_AUTH" => " Your API key is wrong. Link the account again.",
        "PLAN_RESTRICTED_FEATURE" => " Your plan doesn't include this.",
        "UNSUPPORTED_SITE" => " TorBox doesn't support that site.",
        "MONTHLY_LIMIT" => " Monthly limit reached.",
        _ => "",
    };
    Err(format!("TorBox: {detail} ({code}).{hint}"))
}

async fn tb_get(token: &str, path: &str, query: &[(&str, String)]) -> Result<Value, String> {
    let resp = client()
        .get(format!("{TB}{path}"))
        .bearer_auth(token)
        .query(query)
        .send()
        .await
        .map_err(|e| format!("Couldn't reach TorBox: {e}"))?;
    tb_response(resp).await
}

async fn tb_post_multipart(token: &str, path: &str, fields: &[(&str, &str)]) -> Result<Value, String> {
    let mut form = reqwest::multipart::Form::new();
    for (k, v) in fields {
        form = form.text(k.to_string(), v.to_string());
    }
    let resp = client()
        .post(format!("{TB}{path}"))
        .bearer_auth(token)
        .multipart(form)
        .send()
        .await
        .map_err(|e| format!("Couldn't reach TorBox: {e}"))?;
    tb_response(resp).await
}

/// TorBox `mylist?id=` may return the item itself or a one-element list.
fn single(v: Value) -> Value {
    match v {
        Value::Array(mut a) if !a.is_empty() => a.remove(0),
        other => other,
    }
}

// ---------------------------------------------------------------------------
// Account
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    pub provider: Provider,
    pub user: String,
    pub premium: bool,
    pub expires: Option<String>,
}

pub async fn verify(provider: Provider, token: &str) -> Result<Account, String> {
    match provider {
        Provider::Realdebrid => {
            let v = rd_get(token, "/user").await?;
            Ok(Account {
                provider,
                user: v["username"].as_str().unwrap_or("?").to_string(),
                premium: v["type"].as_str() == Some("premium"),
                expires: v["expiration"].as_str().map(str::to_string),
            })
        }
        Provider::Torbox => {
            let v = tb_get(token, "/user/me", &[("settings", "false".into())]).await?;
            Ok(Account {
                provider,
                user: v["email"].as_str().unwrap_or("?").to_string(),
                premium: v["is_subscribed"].as_bool().unwrap_or(false) || v["plan"].as_i64().unwrap_or(0) > 0,
                expires: v["premium_expires_at"].as_str().map(str::to_string),
            })
        }
    }
}

// ---------------------------------------------------------------------------
// Supported hosters (cached)
// ---------------------------------------------------------------------------

static HOSTERS: Mutex<Option<HashMap<Provider, (u64, Vec<String>)>>> = Mutex::new(None);

async fn hosters(provider: Provider, token: &str) -> Vec<String> {
    if let Some((at, list)) = HOSTERS.lock().unwrap().as_ref().and_then(|m| m.get(&provider)).cloned() {
        if paths::now_secs() - at < 12 * 3600 {
            return list;
        }
    }
    let list: Vec<String> = match provider {
        Provider::Realdebrid => rd_get(token, "/hosts/domains")
            .await
            .ok()
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default()
            .iter()
            .filter_map(|d| d.as_str().map(str::to_lowercase))
            .collect(),
        Provider::Torbox => tb_get(token, "/webdl/hosters", &[])
            .await
            .ok()
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default()
            .iter()
            .filter(|h| h["status"].as_bool().unwrap_or(true) && h["type"].as_str() != Some("stream"))
            .flat_map(|h| h["domains"].as_array().cloned().unwrap_or_default())
            .filter_map(|d| d.as_str().map(str::to_lowercase))
            .collect(),
    };
    if !list.is_empty() {
        HOSTERS
            .lock()
            .unwrap()
            .get_or_insert_with(HashMap::new)
            .insert(provider, (paths::now_secs(), list.clone()));
    }
    list
}

/// Is `url` on a one-click hoster the provider supports?
pub async fn is_supported_hoster(provider: Provider, token: &str, url: &str) -> bool {
    let Ok(parsed) = tauri::Url::parse(url) else { return false };
    let Some(host) = parsed.host_str().map(|h| h.trim_start_matches("www.").to_lowercase()) else {
        return false;
    };
    if parsed.path().len() <= 1 {
        return false; // a hoster's home page, not a file link
    }
    hosters(provider, token)
        .await
        .iter()
        .any(|d| host == *d || host.ends_with(&format!(".{d}")))
}

// ---------------------------------------------------------------------------
// Jobs
// ---------------------------------------------------------------------------

pub enum Started {
    /// Real-Debrid unrestricted the link right away.
    Direct { url: String, name: String },
    /// The service is fetching it; poll with `poll`.
    Remote(DebridJob),
}

pub async fn add_magnet(provider: Provider, token: &str, magnet: &str) -> Result<DebridJob, String> {
    let remote_id = match provider {
        Provider::Realdebrid => {
            let v = rd_post(token, "/torrents/addMagnet", &[("magnet", magnet)]).await?;
            v["id"].as_str().ok_or("Real-Debrid returned no torrent id")?.to_string()
        }
        Provider::Torbox => {
            let v = tb_post_multipart(
                token,
                "/torrents/createtorrent",
                &[("magnet", magnet), ("seed", "3"), ("allow_zip", "true")],
            )
            .await?;
            v["torrent_id"]
                .as_i64()
                .map(|i| i.to_string())
                .or_else(|| v["torrent_id"].as_str().map(str::to_string))
                .ok_or("TorBox returned no torrent id")?
        }
    };
    Ok(DebridJob {
        provider,
        kind: JobKind::Torrent,
        remote_id,
        source_link: magnet.to_string(),
        remote_progress: 0.0,
        remote_status: "queued".into(),
    })
}

pub async fn add_link(provider: Provider, token: &str, link: &str) -> Result<Started, String> {
    match provider {
        Provider::Realdebrid => {
            let v = rd_post(token, "/unrestrict/link", &[("link", link)]).await?;
            let url = v["download"].as_str().ok_or("Real-Debrid returned no download link")?.to_string();
            let name = v["filename"].as_str().unwrap_or("download").to_string();
            Ok(Started::Direct { url, name })
        }
        Provider::Torbox => {
            let v = tb_post_multipart(token, "/webdl/createwebdownload", &[("link", link)]).await?;
            let remote_id = v["webdownload_id"]
                .as_i64()
                .map(|i| i.to_string())
                .ok_or("TorBox returned no web download id")?;
            Ok(Started::Remote(DebridJob {
                provider,
                kind: JobKind::Webdl,
                remote_id,
                source_link: link.to_string(),
                remote_progress: 0.0,
                remote_status: "queued".into(),
            }))
        }
    }
}

pub struct RemoteState {
    pub done: bool,
    pub progress: f64,
    pub status: String,
    pub name: Option<String>,
    pub size: u64,
    pub error: Option<String>,
}

fn tb_progress(v: &Value) -> f64 {
    let p = v["progress"].as_f64().unwrap_or(0.0);
    if p > 1.0 { p / 100.0 } else { p }
}

pub async fn poll(token: &str, job: &DebridJob) -> Result<RemoteState, String> {
    match (job.provider, job.kind) {
        (Provider::Realdebrid, _) => {
            let v = rd_get(token, &format!("/torrents/info/{}", job.remote_id)).await?;
            let status = v["status"].as_str().unwrap_or("").to_string();
            if status == "waiting_files_selection" {
                rd_post(token, &format!("/torrents/selectFiles/{}", job.remote_id), &[("files", "all")]).await?;
            }
            let error = matches!(status.as_str(), "magnet_error" | "error" | "virus" | "dead")
                .then(|| format!("Real-Debrid reports the torrent as \"{status}\"."));
            Ok(RemoteState {
                done: status == "downloaded",
                progress: v["progress"].as_f64().unwrap_or(0.0) / 100.0,
                name: v["filename"].as_str().map(str::to_string).filter(|s| !s.is_empty()),
                size: v["bytes"].as_u64().unwrap_or(0),
                status,
                error,
            })
        }
        (Provider::Torbox, kind) => {
            let path = if kind == JobKind::Torrent { "/torrents/mylist" } else { "/webdl/mylist" };
            let v = single(
                tb_get(token, path, &[("id", job.remote_id.clone()), ("bypass_cache", "true".into())]).await?,
            );
            let finished = v["download_finished"].as_bool().unwrap_or(false);
            let present = v["download_present"].as_bool().unwrap_or(false);
            let status = v["download_state"].as_str().unwrap_or("").to_string();
            let error = v["error"]
                .as_str()
                .filter(|e| !e.is_empty())
                .map(|e| format!("TorBox: {e}"))
                .or_else(|| status.starts_with("failed").then(|| format!("TorBox reports \"{status}\".")));
            Ok(RemoteState {
                done: finished && present,
                progress: if finished { 1.0 } else { tb_progress(&v) },
                name: v["name"].as_str().map(str::to_string).filter(|s| !s.is_empty()),
                size: v["size"].as_u64().unwrap_or(0),
                status,
                error,
            })
        }
    }
}

/// Direct download links for a finished job: (url, suggested file name).
pub async fn links(token: &str, job: &DebridJob) -> Result<Vec<(String, Option<String>)>, String> {
    match job.provider {
        Provider::Realdebrid => {
            let v = rd_get(token, &format!("/torrents/info/{}", job.remote_id)).await?;
            let mut out = Vec::new();
            for link in v["links"].as_array().cloned().unwrap_or_default() {
                let Some(link) = link.as_str() else { continue };
                let u = rd_post(token, "/unrestrict/link", &[("link", link)]).await?;
                if let Some(url) = u["download"].as_str() {
                    out.push((url.to_string(), u["filename"].as_str().map(str::to_string)));
                }
            }
            if out.is_empty() {
                return Err("Real-Debrid has no links for this torrent yet.".into());
            }
            Ok(out)
        }
        Provider::Torbox => {
            let (list_path, dl_path, id_param) = match job.kind {
                JobKind::Torrent => ("/torrents/mylist", "/torrents/requestdl", "torrent_id"),
                JobKind::Webdl => ("/webdl/mylist", "/webdl/requestdl", "web_id"),
            };
            let item = single(
                tb_get(token, list_path, &[("id", job.remote_id.clone()), ("bypass_cache", "true".into())]).await?,
            );
            let files = item["files"].as_array().cloned().unwrap_or_default();
            // One file: download it directly. Several: ask for one zip of everything.
            let mut query = vec![("token", token.to_string()), (id_param, job.remote_id.clone())];
            let name = if files.len() == 1 {
                query.push(("file_id", files[0]["id"].as_i64().unwrap_or(0).to_string()));
                query.push(("zip_link", "false".into()));
                files[0]["short_name"].as_str().or(files[0]["name"].as_str()).map(|n| {
                    n.rsplit('/').next().unwrap_or(n).to_string()
                })
            } else {
                query.push(("zip_link", "true".into()));
                item["name"].as_str().map(|n| format!("{n}.zip"))
            };
            let resp = client()
                .get(format!("{TB}{dl_path}"))
                .query(&query)
                .send()
                .await
                .map_err(|e| format!("Couldn't reach TorBox: {e}"))?;
            let v = tb_response(resp).await?;
            let url = v.as_str().ok_or("TorBox returned no download link")?.to_string();
            Ok(vec![(url, name)])
        }
    }
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DebridStatus {
    active: Option<Provider>,
    realdebrid_linked: bool,
    torbox_linked: bool,
}

#[tauri::command]
pub fn debrid_status(state: State<'_, AppState>) -> DebridStatus {
    let s = load_secrets();
    DebridStatus {
        active: state.settings.lock().unwrap().debrid_provider,
        realdebrid_linked: s.realdebrid.is_some_and(|t| !t.is_empty()),
        torbox_linked: s.torbox.is_some_and(|t| !t.is_empty()),
    }
}

/// Check a token, store it, and make that provider active.
#[tauri::command]
pub async fn debrid_link(app: AppHandle, provider: Provider, token: String) -> Result<Account, String> {
    let token = token.trim().to_string();
    if token.is_empty() {
        return Err("Paste your API token first.".into());
    }
    let account = verify(provider, &token).await?;
    let mut secrets = load_secrets();
    match provider {
        Provider::Realdebrid => secrets.realdebrid = Some(token),
        Provider::Torbox => secrets.torbox = Some(token),
    }
    save_secrets(&secrets)?;
    set_active(&app, Some(provider))?;
    Ok(account)
}

#[tauri::command]
pub fn debrid_unlink(app: AppHandle, provider: Provider) -> Result<(), String> {
    let mut secrets = load_secrets();
    match provider {
        Provider::Realdebrid => secrets.realdebrid = None,
        Provider::Torbox => secrets.torbox = None,
    }
    save_secrets(&secrets)?;
    let state = app.state::<AppState>();
    let active = state.settings.lock().unwrap().debrid_provider;
    if active == Some(provider) {
        set_active(&app, None)?;
    }
    Ok(())
}

#[tauri::command]
pub fn debrid_set_active(app: AppHandle, provider: Option<Provider>) -> Result<(), String> {
    if let Some(p) = provider {
        if token(p).is_none() {
            return Err(format!("Link your {} account first.", p.label()));
        }
    }
    set_active(&app, provider)
}

fn set_active(app: &AppHandle, provider: Option<Provider>) -> Result<(), String> {
    let state = app.state::<AppState>();
    let mut settings = state.settings.lock().unwrap();
    settings.debrid_provider = provider;
    store::save(&paths::settings_file(), &*settings)
}

#[tauri::command]
pub async fn debrid_account(provider: Provider) -> Result<Account, String> {
    let token = token(provider).ok_or("Not linked")?;
    verify(provider, &token).await
}
