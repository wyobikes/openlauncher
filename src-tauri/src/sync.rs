//! Syncing between your machines, built on a bundled Syncthing.
//!
//! When sync is turned on, the launcher starts its own private Syncthing (config in
//! `~/.openlauncher/syncthing/`, control API on 127.0.0.1 with a random key) and
//! configures it for LAN only:
//! - Sync traffic on TCP `<port>` (default 9999). Internet discovery, relays and NAT
//!   traversal are off, and paired devices may only connect from private address ranges.
//! - The launcher announces itself with a small UDP broadcast on the same port number, so
//!   launchers on the network find each other (and don't see ordinary Syncthing installs).
//! - Finding isn't trusting: each machine shows a PIN, and two machines pair only after each
//!   has had the other's PIN typed into it (see "PIN pairing" below).
//!
//! Shared folders between paired machines:
//! - `tl-saves`: game saves (see saves.rs), send-receive, with Syncthing keeping old versions.
//! - `tl-catalog-<device>`: each machine's library list, send-only from its owner. It also
//!   carries "please send me game X" requests.
//! - `tl-game-<source>-<game>`: a one-way share of one game folder while it's being copied.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Manager};

use crate::library::{self, Game};
use crate::{emit_ui, paths, AppState};

const LAN_NETWORKS: &[&str] = &["10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16", "127.0.0.0/8", "fd00::/8", "fe80::/10"];

fn st_home() -> PathBuf {
    paths::base().join("syncthing")
}
fn sync_dir() -> PathBuf {
    paths::base().join("sync")
}
fn catalog_dir(short: &str) -> PathBuf {
    sync_dir().join("catalog").join(short)
}
fn transfers_file() -> PathBuf {
    sync_dir().join("transfers.json")
}

pub fn short(device_id: &str) -> String {
    device_id.split('-').next().unwrap_or(device_id).to_string()
}

fn hostname() -> String {
    std::env::var("COMPUTERNAME")
        .ok()
        .or_else(|| std::fs::read_to_string("/etc/hostname").ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Linux PC".into())
}

pub fn default_device_name() -> String {
    hostname()
}

static IDENTITY: Mutex<(String, String)> = Mutex::new((String::new(), String::new()));

/// (device id, device name) of this machine; the id is empty until sync has run once.
pub fn my_identity() -> (String, String) {
    IDENTITY.lock().unwrap().clone()
}

/// Pairing code both machines show: the same for A↔B and B↔A.
pub fn pair_code(a: &str, b: &str) -> String {
    use sha2::{Digest, Sha256};
    let (x, y) = if a < b { (a, b) } else { (b, a) };
    let hash = hex::encode(Sha256::digest(format!("{x}|{y}").as_bytes())).to_uppercase();
    format!("{}-{}", &hash[0..4], &hash[4..8])
}

// ---------------------------------------------------------------------------
// PIN pairing
// ---------------------------------------------------------------------------
//
// Every machine shows a six-digit PIN on its Devices page. To pair A and B, A's PIN is typed
// into B and B's PIN into A, in either order. Neither machine trusts the other until both
// have happened: seeing a machine on the network, or knowing its PIN, is not enough.
//
// Typing A's PIN into B sends A a proof: a hash over the PIN, both device IDs and a one-time
// number. A, which knows its own PIN, checks it and answers yes or no. The PIN itself never
// travels, a PIN is used up by one correct proof, and five wrong ones replace it.
//
// What this is for: keeping machines on a shared network (flatmates, a dorm, guests) from
// being paired by accident or without someone at the keyboard of each. It is not armour
// against an attacker who can intercept and rewrite traffic on your network.

/// How long one half of a pairing waits for the other half.
const PAIR_WINDOW_SECS: u64 = 15 * 60;
const PIN_TRIES: u32 = 5;

fn new_pin() -> String {
    let n = uuid::Uuid::new_v4().as_u128() % 1_000_000;
    format!("{n:06}")
}

/// Digits only, so "123 456" and "123-456" are the PIN 123456.
pub fn clean_pin(text: &str) -> String {
    text.chars().filter(|c| c.is_ascii_digit()).collect()
}

/// Proof that the sender knows `pin`, the PIN of machine `to`.
fn pin_proof(pin: &str, to: &str, from: &str, nonce: &str) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(format!("open-launcher-pair|{pin}|{to}|{from}|{nonce}").as_bytes()))
}

#[derive(Clone, Debug, PartialEq)]
struct PairPeer {
    name: String,
    address: String,
    at: u64,
}

/// This machine's PIN and the half-finished pairings.
struct Pairing {
    pin: String,
    wrong: u32,
    /// Machines that have proved they know our PIN (it was typed into them).
    incoming: HashMap<String, PairPeer>,
    /// Machines whose PIN was typed into us, and which confirmed it.
    outgoing: HashMap<String, PairPeer>,
}

impl Pairing {
    fn new() -> Self {
        Self { pin: new_pin(), wrong: 0, incoming: HashMap::new(), outgoing: HashMap::new() }
    }

    fn prune(&mut self, now: u64) {
        self.incoming.retain(|_, p| now.saturating_sub(p.at) < PAIR_WINDOW_SECS);
        self.outgoing.retain(|_, p| now.saturating_sub(p.at) < PAIR_WINDOW_SECS);
    }

    /// Another machine claims our PIN was typed into it. A correct proof uses the PIN up; too
    /// many wrong ones replace it, so it cannot be guessed by trying.
    fn check_incoming(&mut self, me: &str, from: &str, peer: PairPeer, nonce: &str, proof: &str) -> bool {
        if nonce.len() < 16 || proof != pin_proof(&self.pin, me, from, nonce) {
            self.wrong += 1;
            if self.wrong >= PIN_TRIES {
                self.pin = new_pin();
                self.wrong = 0;
            }
            return false;
        }
        self.pin = new_pin();
        self.wrong = 0;
        self.incoming.insert(from.to_string(), peer);
        true
    }

    /// The other machine confirmed the PIN typed here was its own.
    fn note_outgoing(&mut self, peer_id: &str, peer: PairPeer) {
        self.outgoing.insert(peer_id.to_string(), peer);
    }

    /// Both halves done for this machine: forget them and hand back whom to trust.
    fn complete(&mut self, peer_id: &str, now: u64) -> Option<PairPeer> {
        self.prune(now);
        if !self.incoming.contains_key(peer_id) || !self.outgoing.contains_key(peer_id) {
            return None;
        }
        self.incoming.remove(peer_id);
        self.outgoing.remove(peer_id)
    }
}

// ---------------------------------------------------------------------------
// Syncthing process + REST
// ---------------------------------------------------------------------------

pub struct Runtime {
    pub device_id: String,
    pub port: u16,
    api: String,
    key: String,
    http: reqwest::Client,
    child: Mutex<Option<std::process::Child>>,
    tasks: Mutex<Vec<tauri::async_runtime::JoinHandle<()>>>,
    discovered: Mutex<HashMap<String, Discovered>>,
    pairing: Mutex<Pairing>,
    /// The discovery socket, which also carries PIN proofs and their answers.
    socket: Mutex<Option<Arc<tokio::net::UdpSocket>>>,
    /// Proofs we sent that are waiting for their answer, by one-time number.
    waiting: Mutex<HashMap<String, tokio::sync::oneshot::Sender<bool>>>,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Discovered {
    pub device_id: String,
    pub name: String,
    pub address: String,
    pub last_seen: u64,
}

fn syncthing_binary() -> Option<PathBuf> {
    let exe_dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    let candidates = [
        exe_dir.join(if cfg!(windows) { "openlauncher-syncthing.exe" } else { "openlauncher-syncthing" }),
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("binaries/openlauncher-syncthing-x86_64-unknown-linux-gnu"),
    ];
    candidates
        .into_iter()
        .find(|p| p.is_file())
        .or_else(|| paths::which("syncthing"))
}

impl Runtime {
    async fn start(app: &AppHandle, port: u16, name: &str) -> Result<Arc<Self>, String> {
        let bin = syncthing_binary()
            .ok_or("Syncthing isn't bundled. Run scripts/fetch-syncthing.sh (or install syncthing).")?;
        let home = st_home();
        std::fs::create_dir_all(&home).map_err(|e| e.to_string())?;
        if !home.join("config.xml").exists() {
            let out = paths::quiet_std(&mut std::process::Command::new(&bin))
                .arg("generate")
                .arg(format!("--home={}", home.display()))
                .arg("--no-port-probing")
                .output()
                .map_err(|e| format!("Couldn't run Syncthing: {e}"))?;
            if !out.status.success() {
                return Err(format!("Syncthing setup failed: {}", String::from_utf8_lossy(&out.stderr)));
            }
        }
        let out = paths::quiet_std(&mut std::process::Command::new(&bin))
            .arg("device-id")
            .arg(format!("--home={}", home.display()))
            .output()
            .map_err(|e| e.to_string())?;
        let device_id = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if device_id.len() < 50 {
            return Err(format!("Couldn't read the Syncthing device id: {}", String::from_utf8_lossy(&out.stderr)));
        }

        let gui_port = std::net::TcpListener::bind("127.0.0.1:0")
            .and_then(|l| l.local_addr())
            .map(|a| a.port())
            .map_err(|e| e.to_string())?;
        let key = uuid::Uuid::new_v4().simple().to_string();
        let child = paths::quiet_std(&mut std::process::Command::new(&bin))
            .arg("serve")
            .arg(format!("--home={}", home.display()))
            .arg("--no-browser")
            .arg("--no-restart")
            .arg("--no-upgrade")
            .arg(format!("--gui-address=127.0.0.1:{gui_port}"))
            .arg(format!("--gui-apikey={key}"))
            .arg(format!("--log-file={}", paths::logs().join("syncthing.log").display()))
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|e| format!("Couldn't start Syncthing: {e}"))?;

        let rt = Arc::new(Runtime {
            device_id: device_id.clone(),
            port,
            api: format!("http://127.0.0.1:{gui_port}"),
            key,
            http: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(20))
                .build()
                .map_err(|e| e.to_string())?,
            child: Mutex::new(Some(child)),
            tasks: Mutex::new(Vec::new()),
            discovered: Mutex::new(HashMap::new()),
            pairing: Mutex::new(Pairing::new()),
            socket: Mutex::new(None),
            waiting: Mutex::new(HashMap::new()),
        });

        // Wait for the API.
        let mut ready = false;
        for _ in 0..80 {
            if rt.get("/rest/system/ping").await.is_ok() {
                ready = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
        if !ready {
            rt.stop();
            return Err("Syncthing didn't start (see ~/.openlauncher/logs/syncthing.log).".into());
        }

        // LAN only, our port, no phoning home.
        rt.patch(
            "/rest/config/options",
            json!({
                "listenAddresses": [format!("tcp://0.0.0.0:{port}")],
                "globalAnnounceEnabled": false,
                "localAnnounceEnabled": false,
                "relaysEnabled": false,
                "natEnabled": false,
                "urAccepted": -1,
                "crashReportingEnabled": false,
                "autoUpgradeIntervalH": 0,
                "startBrowser": false,
            }),
        )
        .await?;
        rt.patch(&format!("/rest/config/devices/{device_id}"), json!({ "name": name })).await?;
        let _ = rt.delete("/rest/config/folders/default").await;

        *IDENTITY.lock().unwrap() = (device_id.clone(), name.to_string());

        let beacon = tauri::async_runtime::spawn(beacon(app.clone(), rt.clone(), name.to_string()));
        let upkeep = tauri::async_runtime::spawn(upkeep(app.clone(), rt.clone()));
        rt.tasks.lock().unwrap().extend([beacon, upkeep]);
        Ok(rt)
    }

    pub fn stop(&self) {
        for t in self.tasks.lock().unwrap().drain(..) {
            t.abort();
        }
        if let Some(mut child) = self.child.lock().unwrap().take() {
            #[cfg(unix)]
            unsafe {
                libc::kill(child.id() as i32, libc::SIGTERM);
            }
            #[cfg(windows)]
            let _ = child.kill();
            for _ in 0..30 {
                if child.try_wait().ok().flatten().is_some() {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    async fn send(&self, req: reqwest::RequestBuilder) -> Result<Value, String> {
        let resp = req
            .header("X-API-Key", &self.key)
            .send()
            .await
            .map_err(|e| format!("Syncthing: {e}"))?;
        let status = resp.status();
        let text = resp.text().await.map_err(|e| e.to_string())?;
        if !status.is_success() {
            return Err(format!("Syncthing returned {status}: {}", text.trim()));
        }
        Ok(serde_json::from_str(&text).unwrap_or(Value::Null))
    }
    async fn get(&self, path: &str) -> Result<Value, String> {
        self.send(self.http.get(format!("{}{path}", self.api))).await
    }
    async fn patch(&self, path: &str, body: Value) -> Result<Value, String> {
        self.send(self.http.patch(format!("{}{path}", self.api)).json(&body)).await
    }
    async fn put(&self, path: &str, body: Value) -> Result<Value, String> {
        self.send(self.http.put(format!("{}{path}", self.api)).json(&body)).await
    }
    async fn delete(&self, path: &str) -> Result<Value, String> {
        self.send(self.http.delete(format!("{}{path}", self.api))).await
    }
    async fn post(&self, path: &str) -> Result<Value, String> {
        self.send(self.http.post(format!("{}{path}", self.api))).await
    }

    async fn paired(&self) -> Result<Vec<Value>, String> {
        let devices = self.get("/rest/config/devices").await?;
        Ok(devices
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|d| d["deviceID"].as_str() != Some(self.device_id.as_str()))
            .collect())
    }

    /// Create or replace a folder, starting from Syncthing's folder defaults.
    async fn put_folder(&self, id: &str, label: &str, path: &Path, kind: &str, devices: &[String], versioning: bool) -> Result<(), String> {
        std::fs::create_dir_all(path).map_err(|e| e.to_string())?;
        let mut folder = self.get("/rest/config/defaults/folder").await.unwrap_or_else(|_| json!({}));
        folder["id"] = json!(id);
        folder["label"] = json!(label);
        folder["path"] = json!(path.display().to_string());
        folder["type"] = json!(kind);
        let mut list = vec![json!({ "deviceID": self.device_id })];
        list.extend(devices.iter().map(|d| json!({ "deviceID": d })));
        folder["devices"] = json!(list);
        folder["rescanIntervalS"] = json!(60);
        folder["fsWatcherEnabled"] = json!(true);
        if versioning {
            folder["versioning"] = json!({ "type": "simple", "params": { "keep": "10" } });
        }
        self.put(&format!("/rest/config/folders/{id}"), folder).await.map(|_| ())
    }
}

// ---------------------------------------------------------------------------
// LAN beacon
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize)]
struct Announce {
    app: String,
    v: u32,
    id: String,
    name: String,
    port: u16,
}

async fn beacon(app: AppHandle, rt: Arc<Runtime>, name: String) {
    let sock = match tokio::net::UdpSocket::bind(("0.0.0.0", rt.port)).await {
        Ok(s) => Arc::new(s),
        Err(e) => {
            emit_ui(&app, "sync-error", format!("Can't listen on UDP port {}: {e}. Is another app using it?", rt.port));
            return;
        }
    };
    let _ = sock.set_broadcast(true);
    *rt.socket.lock().unwrap() = Some(sock.clone());
    let msg = serde_json::to_vec(&Announce {
        app: "open-launcher".into(),
        v: 1,
        id: rt.device_id.clone(),
        name,
        port: rt.port,
    })
    .unwrap_or_default();
    let mut tick = tokio::time::interval(std::time::Duration::from_secs(5));
    let mut buf = vec![0u8; 2048];
    loop {
        tokio::select! {
            _ = tick.tick() => {
                let _ = sock.send_to(&msg, ("255.255.255.255", rt.port)).await;
            }
            Ok((n, from)) = sock.recv_from(&mut buf) => {
                // Only private LAN addresses.
                let ip = from.ip();
                let private = match ip {
                    std::net::IpAddr::V4(v4) => v4.is_private() || v4.is_loopback() || v4.is_link_local(),
                    std::net::IpAddr::V6(v6) => v6.is_loopback() || (v6.segments()[0] & 0xfe00) == 0xfc00 || (v6.segments()[0] & 0xffc0) == 0xfe80,
                };
                if !private {
                    continue;
                }
                let Ok(message) = serde_json::from_slice::<Value>(&buf[..n]) else { continue };
                if message["app"] != "open-launcher" {
                    continue;
                }
                let text = |key: &str| message[key].as_str().unwrap_or("").to_string();
                match message["t"].as_str() {
                    // Another machine says our PIN was typed into it.
                    Some("pair") => {
                        let (peer_id, nonce) = (text("from"), text("nonce"));
                        if text("to") != rt.device_id || peer_id.len() < 50 || peer_id == rt.device_id {
                            continue;
                        }
                        let peer_port = message["port"].as_u64().unwrap_or(rt.port as u64);
                        let peer = PairPeer {
                            name: text("name").chars().take(64).collect(),
                            address: format!("tcp://{ip}:{peer_port}"),
                            at: paths::now_secs(),
                        };
                        let ok = rt.pairing.lock().unwrap().check_incoming(&rt.device_id, &peer_id, peer, &nonce, &text("proof"));
                        paths::applog(&format!("sync: {} sent a PIN proof: {}", short(&peer_id), if ok { "correct" } else { "wrong" }));
                        let answer = json!({ "app": "open-launcher", "t": "pair-result", "from": rt.device_id, "to": peer_id, "nonce": nonce, "ok": ok });
                        let _ = sock.send_to(answer.to_string().as_bytes(), from).await;
                        if ok {
                            finish_pairing(&app, &rt, &peer_id).await;
                            if let Ok(status) = status_snapshot(&app, &rt).await {
                                emit_ui(&app, "sync-status", status);
                            }
                        }
                        continue;
                    }
                    // The answer to a proof we sent.
                    Some("pair-result") => {
                        if text("to") == rt.device_id {
                            if let Some(waiter) = rt.waiting.lock().unwrap().remove(&text("nonce")) {
                                let _ = waiter.send(message["ok"].as_bool().unwrap_or(false));
                            }
                        }
                        continue;
                    }
                    Some(_) => continue,
                    None => {}
                }
                let Ok(a) = serde_json::from_value::<Announce>(message) else { continue };
                if a.id == rt.device_id || a.id.len() < 50 {
                    continue;
                }
                rt.discovered.lock().unwrap().insert(a.id.clone(), Discovered {
                    device_id: a.id,
                    name: a.name.chars().take(64).collect(),
                    address: format!("tcp://{}:{}", ip, a.port),
                    last_seen: paths::now_secs(),
                });
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Catalog + transfers
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct CatalogGame {
    pub id: String,
    pub name: String,
    pub steam_app_id: Option<u64>,
    pub size: u64,
    /// "install" = the game folder; "prefix" = installed inside its prefix (from an installer).
    pub root: String,
    pub exe_rel: String,
    #[serde(default)]
    pub launch_options: String,
    #[serde(default)]
    pub umu_id: String,
    #[serde(default)]
    pub save_paths: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    pub device: String,
    pub game_id: String,
    pub folder_id: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Catalog {
    pub device_id: String,
    pub device_name: String,
    pub updated: u64,
    pub games: Vec<CatalogGame>,
    pub requests: Vec<Request>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Transfer {
    pub folder_id: String,
    pub peer_id: String,
    pub peer_name: String,
    pub game: CatalogGame,
    pub dest: PathBuf,
    /// "waiting" (for the other PC to start sharing), "copying", "done", "error".
    pub state: String,
    pub done_bytes: u64,
    pub total_bytes: u64,
    pub error: Option<String>,
    #[serde(default)]
    pub new_game_id: Option<String>,
}

static TRANSFERS: Mutex<Option<Vec<Transfer>>> = Mutex::new(None);
static SIZES: Mutex<Option<HashMap<String, (u64, u64)>>> = Mutex::new(None);

fn transfers() -> Vec<Transfer> {
    let mut t = TRANSFERS.lock().unwrap();
    t.get_or_insert_with(|| crate::store::load(&transfers_file())).clone()
}
fn set_transfers(list: Vec<Transfer>) {
    let _ = crate::store::save(&transfers_file(), &list);
    *TRANSFERS.lock().unwrap() = Some(list);
}

fn folder_size(game_id: &str, path: &Path) -> u64 {
    if let Some((at, size)) = SIZES.lock().unwrap().as_ref().and_then(|m| m.get(game_id)).copied() {
        if paths::now_secs() - at < 600 {
            return size;
        }
    }
    let mut size = 0;
    let mut stack = vec![path.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for e in entries.flatten() {
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() {
                stack.push(e.path());
            } else if ft.is_file() {
                size += e.metadata().map(|m| m.len()).unwrap_or(0);
            }
        }
    }
    SIZES.lock().unwrap().get_or_insert_with(HashMap::new).insert(game_id.to_string(), (paths::now_secs(), size));
    size
}

/// Where a game's files are for sharing: (root kind, root folder, exe relative to it).
fn share_root(game: &Game) -> Option<(String, PathBuf, String)> {
    if let Ok(rel) = game.executable.strip_prefix(&game.install_dir) {
        return Some(("install".into(), game.install_dir.clone(), rel.display().to_string()));
    }
    if let Ok(rel) = game.executable.strip_prefix(&game.prefix) {
        return Some(("prefix".into(), game.prefix.clone(), rel.display().to_string()));
    }
    None
}

fn write_catalog(state: &AppState, rt: &Runtime, requests: Vec<Request>) {
    let games: Vec<Game> = state.library.lock().unwrap().clone();
    let entries = games
        .iter()
        .filter_map(|g| {
            let (root, dir, exe_rel) = share_root(g)?;
            Some(CatalogGame {
                id: g.id.clone(),
                name: g.name.clone(),
                steam_app_id: g.steam_app_id,
                size: folder_size(&g.id, &dir),
                root,
                exe_rel,
                launch_options: g.launch_options.clone(),
                umu_id: g.umu_id.clone(),
                save_paths: g.save_paths.clone(),
            })
        })
        .collect();
    let (_, name) = my_identity();
    let catalog = Catalog {
        device_id: rt.device_id.clone(),
        device_name: name,
        updated: paths::now_secs(),
        games: entries,
        requests,
    };
    let dir = catalog_dir(&short(&rt.device_id));
    let _ = std::fs::create_dir_all(&dir);
    let _ = crate::store::save(&dir.join("catalog.json"), &catalog);
}

fn my_requests() -> Vec<Request> {
    transfers()
        .into_iter()
        .filter(|t| t.state == "waiting" || t.state == "copying")
        .map(|t| Request { device: t.peer_id, game_id: t.game.id, folder_id: t.folder_id })
        .collect()
}

pub fn peer_catalog(device_id: &str) -> Option<Catalog> {
    let path = catalog_dir(&short(device_id)).join("catalog.json");
    path.exists().then(|| crate::store::load(&path))
}

/// Keep shares, catalogs and transfers up to date.
async fn upkeep(app: AppHandle, rt: Arc<Runtime>) {
    let mut tick = tokio::time::interval(std::time::Duration::from_secs(5));
    let mut n: u64 = 0;
    loop {
        tick.tick().await;
        n += 1;
        if let Err(e) = upkeep_once(&app, &rt, n).await {
            emit_ui(&app, "sync-error", e);
        }
        if let Ok(status) = status_snapshot(&app, &rt).await {
            emit_ui(&app, "sync-status", status);
        }
    }
}

async fn upkeep_once(app: &AppHandle, rt: &Runtime, n: u64) -> Result<(), String> {
    let state = app.state::<AppState>();
    let paired: Vec<String> = rt
        .paired()
        .await?
        .iter()
        .filter_map(|d| d["deviceID"].as_str().map(str::to_string))
        .collect();
    let folders: Vec<Value> = rt.get("/rest/config/folders").await?.as_array().cloned().unwrap_or_default();
    let folder_ids: Vec<String> = folders.iter().filter_map(|f| f["id"].as_str().map(str::to_string)).collect();
    let shared_with = |id: &str| -> Vec<String> {
        folders
            .iter()
            .find(|f| f["id"].as_str() == Some(id))
            .and_then(|f| f["devices"].as_array().cloned())
            .unwrap_or_default()
            .iter()
            .filter_map(|d| d["deviceID"].as_str().map(str::to_string))
            .filter(|d| *d != rt.device_id)
            .collect()
    };
    let same_set = |a: &[String], b: &[String]| a.len() == b.len() && a.iter().all(|x| b.contains(x));

    // Saves + my catalog go to every paired machine.
    if !same_set(&shared_with("tl-saves"), &paired) {
        rt.put_folder("tl-saves", "Open Launcher saves", &crate::saves::sync_saves_dir(), "sendreceive", &paired, true).await?;
    }
    let my_cat = format!("tl-catalog-{}", short(&rt.device_id));
    if !same_set(&shared_with(&my_cat), &paired) {
        rt.put_folder(&my_cat, "Open Launcher library", &catalog_dir(&short(&rt.device_id)), "sendonly", &paired, false).await?;
    }
    for peer in &paired {
        let id = format!("tl-catalog-{}", short(peer));
        if !folder_ids.contains(&id) {
            rt.put_folder(&id, "Open Launcher library (other PC)", &catalog_dir(&short(peer)), "receiveonly", std::slice::from_ref(peer), false).await?;
        }
    }

    if n % 6 == 1 {
        write_catalog(&state, rt, my_requests());
    }

    // Source side: share games other machines asked for; stop sharing when they're done.
    let my_games: Vec<Game> = state.library.lock().unwrap().clone();
    let mut wanted: Vec<String> = Vec::new();
    for peer in &paired {
        let Some(cat) = peer_catalog(peer) else { continue };
        for req in cat.requests.iter().filter(|r| r.device == rt.device_id) {
            let Some(game) = my_games.iter().find(|g| g.id == req.game_id) else { continue };
            let Some((_, dir, _)) = share_root(game) else { continue };
            wanted.push(req.folder_id.clone());
            if !folder_ids.contains(&req.folder_id) {
                rt.put_folder(&req.folder_id, &format!("{} (sending)", game.name), &dir, "sendonly", std::slice::from_ref(peer), false).await?;
            }
        }
    }
    let incoming: Vec<String> = transfers().iter().map(|t| t.folder_id.clone()).collect();
    for f in &folders {
        let Some(id) = f["id"].as_str() else { continue };
        let sending = id.starts_with(&format!("tl-game-{}-", short(&rt.device_id)));
        if sending && !wanted.iter().any(|w| w == id) && !incoming.iter().any(|i| i == id) {
            let _ = rt.delete(&format!("/rest/config/folders/{id}")).await;
            if let Some(path) = f["path"].as_str() {
                let _ = std::fs::remove_dir_all(Path::new(path).join(".stfolder"));
            }
        }
    }

    // Receiving side: track progress and finish imports.
    let mut list = transfers();
    let mut changed = false;
    for t in list.iter_mut().filter(|t| t.state == "waiting" || t.state == "copying") {
        if !folder_ids.contains(&t.folder_id) {
            rt.put_folder(&t.folder_id, &format!("{} (receiving)", t.game.name), &t.dest, "receiveonly", std::slice::from_ref(&t.peer_id), false).await?;
            continue;
        }
        let Ok(st) = rt.get(&format!("/rest/db/status?folder={}", t.folder_id)).await else { continue };
        let global = st["globalBytes"].as_u64().unwrap_or(0);
        let need = st["needBytes"].as_u64().unwrap_or(0);
        let folder_state = st["state"].as_str().unwrap_or("");
        let before = (t.state.clone(), t.done_bytes);
        t.total_bytes = global.max(t.game.size);
        t.done_bytes = global.saturating_sub(need);
        if global > 0 {
            t.state = "copying".into();
        }
        // Done when Syncthing has everything the other PC announced, and that's (about) the
        // size its catalog listed.
        let complete = global > 0
            && need == 0
            && folder_state == "idle"
            && global >= t.game.size.saturating_sub(t.game.size / 100);
        if complete {
            match finish_import(app, t) {
                Ok(game_id) => {
                    t.state = "done".into();
                    t.new_game_id = Some(game_id);
                    let _ = rt.delete(&format!("/rest/config/folders/{}", t.folder_id)).await;
                    let _ = std::fs::remove_dir_all(t.dest.join(".stfolder"));
                    // A game that came with its prefix was received under its name; now that
                    // Syncthing has let go of the folder it can take its permanent ID-named place.
                    if let Some(id) = &t.new_game_id {
                        let state = app.state::<AppState>();
                        if let Err(e) = library::adopt_prefix(&state, id) {
                            paths::applog(&format!("prefix of copied game {id} not moved to its ID folder: {e}"));
                        }
                        library::refresh_prefix_links(&state);
                    }
                }
                Err(e) => {
                    t.state = "error".into();
                    t.error = Some(e);
                }
            }
        }
        if before != (t.state.clone(), t.done_bytes) {
            changed = true;
        }
    }
    if changed {
        set_transfers(list);
        write_catalog(&state, rt, my_requests());
    }
    Ok(())
}

fn finish_import(app: &AppHandle, t: &Transfer) -> Result<String, String> {
    let state = app.state::<AppState>();
    let exe = t.dest.join(&t.game.exe_rel);
    if !exe.is_file() {
        return Err(format!("{} wasn't in the copied files", t.game.exe_rel));
    }
    let install_dir = if t.game.root == "install" { t.dest.clone() } else { exe.parent().map(Path::to_path_buf).unwrap_or_default() };
    let game = library::create_game(&state, t.game.name.clone(), exe, Some(install_dir))?;
    {
        let mut games = state.library.lock().unwrap();
        if let Some(g) = games.iter_mut().find(|g| g.id == game.id) {
            if t.game.root == "prefix" {
                // The game lives in the copied prefix; drop the empty one create_game made.
                let _ = std::fs::remove_dir(&g.prefix);
                g.prefix = t.dest.clone();
            }
            g.launch_options = t.game.launch_options.clone();
            g.umu_id = t.game.umu_id.clone();
            g.save_paths = t.game.save_paths.clone();
            g.sync_saves = !g.save_paths.is_empty();
        }
    }
    library::save(&state);
    if let Some(app_id) = t.game.steam_app_id {
        let app = app.clone();
        let (id, name) = (game.id.clone(), t.game.name.clone());
        tauri::async_runtime::spawn(async move {
            let _ = crate::steam::steam_apply(app, id, app_id, name).await;
        });
    }
    emit_ui(app, "library-changed", ());
    Ok(game.id)
}

// ---------------------------------------------------------------------------
// Status for the UI
// ---------------------------------------------------------------------------

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct PeerStatus {
    pub device_id: String,
    pub name: String,
    pub connected: bool,
    pub address: Option<String>,
    pub pair_code: String,
    pub games: Vec<CatalogGame>,
    pub catalog_updated: Option<u64>,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct PendingPair {
    pub device_id: String,
    pub name: String,
    pub address: String,
    pub pair_code: String,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct PairHalf {
    pub device_id: String,
    pub name: String,
    pub address: String,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct SyncStatus {
    pub running: bool,
    pub device_id: String,
    pub device_name: String,
    pub port: u16,
    /// This machine's pairing PIN, to be typed into the other machine.
    pub pin: String,
    /// Machines our PIN was typed into, which now wait for theirs to be typed here.
    pub pin_wanted: Vec<PairHalf>,
    /// Machines whose PIN was typed here, which now wait for ours to be typed there.
    pub pin_given: Vec<PairHalf>,
    pub paired: Vec<PeerStatus>,
    pub discovered: Vec<Discovered>,
    pub pending: Vec<PendingPair>,
    pub transfers: Vec<Transfer>,
    pub error: Option<String>,
}

async fn status_snapshot(app: &AppHandle, rt: &Runtime) -> Result<SyncStatus, String> {
    let paired_cfg = rt.paired().await?;
    let connections = rt.get("/rest/system/connections").await.unwrap_or(Value::Null);
    let paired: Vec<PeerStatus> = paired_cfg
        .iter()
        .filter_map(|d| {
            let id = d["deviceID"].as_str()?.to_string();
            let conn = &connections["connections"][&id];
            let catalog = peer_catalog(&id);
            Some(PeerStatus {
                name: d["name"].as_str().filter(|s| !s.is_empty()).map(str::to_string)
                    .or_else(|| catalog.as_ref().map(|c| c.device_name.clone()))
                    .unwrap_or_else(|| short(&id)),
                connected: conn["connected"].as_bool().unwrap_or(false),
                address: conn["address"].as_str().map(str::to_string).filter(|s| !s.is_empty()),
                pair_code: pair_code(&rt.device_id, &id),
                games: catalog.as_ref().map(|c| c.games.clone()).unwrap_or_default(),
                catalog_updated: catalog.map(|c| c.updated),
                device_id: id,
            })
        })
        .collect();
    let paired_ids: Vec<&str> = paired.iter().map(|p| p.device_id.as_str()).collect();
    let now = paths::now_secs();
    let discovered: Vec<Discovered> = rt
        .discovered
        .lock()
        .unwrap()
        .values()
        .filter(|d| now - d.last_seen < 30 && !paired_ids.contains(&d.device_id.as_str()))
        .cloned()
        .collect();
    let pending_raw = rt.get("/rest/cluster/pending/devices").await.unwrap_or(Value::Null);
    let pending = pending_raw
        .as_object()
        .map(|m| {
            m.iter()
                .filter(|(id, _)| !paired_ids.contains(&id.as_str()))
                .map(|(id, v)| PendingPair {
                    device_id: id.clone(),
                    name: v["name"].as_str().unwrap_or("Unknown device").to_string(),
                    address: v["address"].as_str().unwrap_or("").to_string(),
                    pair_code: pair_code(&rt.device_id, id),
                })
                .collect()
        })
        .unwrap_or_default();
    let _ = app;
    let (_, name) = my_identity();
    let (pin, pin_wanted, pin_given) = {
        let mut pairing = rt.pairing.lock().unwrap();
        pairing.prune(now);
        let halves = |map: &HashMap<String, PairPeer>, other: &HashMap<String, PairPeer>| -> Vec<PairHalf> {
            map.iter()
                .filter(|(id, _)| !other.contains_key(*id) && !paired_ids.contains(&id.as_str()))
                .map(|(id, p)| PairHalf { device_id: id.clone(), name: p.name.clone(), address: p.address.clone() })
                .collect()
        };
        (pairing.pin.clone(), halves(&pairing.incoming, &pairing.outgoing), halves(&pairing.outgoing, &pairing.incoming))
    };
    Ok(SyncStatus {
        running: true,
        device_id: rt.device_id.clone(),
        device_name: name,
        port: rt.port,
        pin,
        pin_wanted,
        pin_given,
        paired,
        discovered,
        pending,
        transfers: transfers(),
        error: None,
    })
}

fn runtime(state: &AppState) -> Option<Arc<Runtime>> {
    state.sync.lock().unwrap().clone()
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

/// Saves were just copied into the shared folder: have Syncthing look now, so the other PCs
/// get them in a second or two instead of after its ten-second watcher delay.
pub async fn scan_saves(state: &AppState) {
    if let Some(rt) = runtime(state) {
        let _ = rt.post("/rest/db/scan?folder=tl-saves").await;
    }
}

/// Before a game starts: give saves another PC is sending the time to arrive. With a paired
/// PC connected this waits two seconds at least (its announcement of new saves may be on the
/// way) and up to `limit` while files are coming in. Returns what it waited for, for the log.
pub async fn settle_saves(state: &AppState, limit: std::time::Duration) -> Option<String> {
    let rt = runtime(state)?;
    let connections = rt.get("/rest/system/connections").await.ok()?;
    let connected = connections["connections"].as_object()?.values().any(|c| c["connected"].as_bool().unwrap_or(false));
    if !connected {
        return None;
    }
    let started = std::time::Instant::now();
    let mut waited_for_files = false;
    loop {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        let status = rt.get("/rest/db/status?folder=tl-saves").await.unwrap_or(Value::Null);
        let incoming = status["needFiles"].as_u64().unwrap_or(0) > 0 || matches!(status["state"].as_str(), Some("syncing" | "sync-preparing" | "sync-waiting"));
        waited_for_files |= incoming;
        let elapsed = started.elapsed();
        if elapsed >= limit {
            return Some(format!("waited {} s for saves from another PC; they are still arriving", limit.as_secs()));
        }
        if !incoming && elapsed >= std::time::Duration::from_secs(2) {
            return waited_for_files.then(|| format!("waited {:.0} s for saves arriving from another PC", elapsed.as_secs_f32().ceil()));
        }
    }
}

/// Start or stop sync to match settings. Called at startup and when settings change.
pub async fn apply_settings(app: &AppHandle) -> Result<(), String> {
    let state = app.state::<AppState>();
    let (enabled, port, name) = {
        let s = state.settings.lock().unwrap();
        (s.sync_enabled, s.sync_port, s.device_name.clone())
    };
    IDENTITY.lock().unwrap().1 = name.clone();
    let current = runtime(&state);
    if let Some(rt) = &current {
        if enabled && rt.port == port {
            let _ = rt.patch(&format!("/rest/config/devices/{}", rt.device_id), json!({ "name": name })).await;
            IDENTITY.lock().unwrap().1 = name;
            return Ok(());
        }
        rt.stop();
        *state.sync.lock().unwrap() = None;
    }
    if enabled {
        let rt = Runtime::start(app, port, &name).await?;
        *state.sync.lock().unwrap() = Some(rt);
    }
    Ok(())
}

pub fn stop(state: &AppState) {
    if let Some(rt) = state.sync.lock().unwrap().take() {
        rt.stop();
    }
}

#[tauri::command]
pub async fn sync_status(app: AppHandle) -> Result<SyncStatus, String> {
    let state = app.state::<AppState>();
    match runtime(&state) {
        Some(rt) => status_snapshot(&app, &rt).await,
        None => {
            let s = state.settings.lock().unwrap();
            Ok(SyncStatus {
                running: false,
                device_id: String::new(),
                device_name: s.device_name.clone(),
                port: s.sync_port,
                pin: String::new(),
                pin_wanted: vec![],
                pin_given: vec![],
                paired: vec![],
                discovered: vec![],
                pending: vec![],
                transfers: transfers(),
                error: None,
            })
        }
    }
}

/// Trust a machine: add it to Syncthing, limited to the local network.
async fn add_device(app: &AppHandle, rt: &Runtime, device_id: &str, name: &str, address: &str) -> Result<(), String> {
    let address = if address.starts_with("tcp://") { address.to_string() } else { "dynamic".to_string() };
    let mut device = rt.get("/rest/config/defaults/device").await.unwrap_or_else(|_| json!({}));
    device["deviceID"] = json!(device_id);
    device["name"] = json!(name);
    device["addresses"] = json!([address]);
    device["allowedNetworks"] = json!(LAN_NETWORKS);
    device["autoAcceptFolders"] = json!(false);
    device["introducer"] = json!(false);
    rt.put(&format!("/rest/config/devices/{device_id}"), device).await?;
    let _ = rt.delete(&format!("/rest/cluster/pending/devices?device={device_id}")).await;
    let _ = upkeep_once(app, rt, 1).await;
    Ok(())
}

/// If both PINs have been exchanged with this machine, trust it. Returns whether it did.
async fn finish_pairing(app: &AppHandle, rt: &Runtime, peer_id: &str) -> bool {
    let done = rt.pairing.lock().unwrap().complete(peer_id, paths::now_secs());
    let Some(peer) = done else { return false };
    match add_device(app, rt, peer_id, &peer.name, &peer.address).await {
        Ok(()) => {
            paths::applog(&format!("sync: paired with {} ({})", peer.name, short(peer_id)));
            true
        }
        Err(e) => {
            emit_ui(app, "sync-error", format!("Pairing with {} could not be saved: {e}", peer.name));
            false
        }
    }
}

/// The user typed another machine's PIN here. Sends that machine the proof and waits for its
/// answer. Returns "paired" when both PINs have now been exchanged, "half" when the other
/// machine still needs this machine's PIN typed into it.
#[tauri::command]
pub async fn sync_pair(app: AppHandle, device_id: String, name: String, address: Option<String>, pin: String) -> Result<String, String> {
    let state = app.state::<AppState>();
    let rt = runtime(&state).ok_or("Turn sync on first.")?;
    if device_id.len() < 50 || device_id == rt.device_id {
        return Err("That isn't another device.".into());
    }
    let pin = clean_pin(&pin);
    if pin.len() != 6 {
        return Err(format!("Type the six-digit PIN shown on {name}'s Devices page."));
    }
    let address = address
        .or_else(|| rt.discovered.lock().unwrap().get(&device_id).map(|d| d.address.clone()))
        .filter(|a| a.starts_with("tcp://"))
        .ok_or_else(|| format!("{name} is not visible on the network right now."))?;
    let target: std::net::SocketAddr = address
        .trim_start_matches("tcp://")
        .parse()
        .map_err(|_| format!("{name} has an address this PC can't use ({address})."))?;
    let socket = rt.socket.lock().unwrap().clone().ok_or("Sync is still starting; try again in a moment.")?;

    let nonce = uuid::Uuid::new_v4().simple().to_string();
    let (_, my_name) = my_identity();
    let message = json!({
        "app": "open-launcher", "t": "pair",
        "from": rt.device_id, "to": device_id, "name": my_name, "port": rt.port,
        "nonce": nonce, "proof": pin_proof(&pin, &device_id, &rt.device_id, &nonce),
    });
    let (sender, receiver) = tokio::sync::oneshot::channel();
    rt.waiting.lock().unwrap().insert(nonce.clone(), sender);
    let sent = socket.send_to(message.to_string().as_bytes(), target).await;
    let answer = match sent {
        Err(e) => Err(format!("Couldn't reach {name}: {e}")),
        Ok(_) => match tokio::time::timeout(std::time::Duration::from_secs(4), receiver).await {
            Ok(Ok(ok)) => Ok(ok),
            _ => Err(format!("{name} did not answer. Check that it is running this version with sync on, and that port {} (UDP) is open on both PCs.", rt.port)),
        },
    };
    rt.waiting.lock().unwrap().remove(&nonce);
    if !answer? {
        return Err(format!("That is not {name}'s PIN. Check the PIN on its Devices page; it changes after five wrong tries and each time it is used."));
    }
    rt.pairing.lock().unwrap().note_outgoing(&device_id, PairPeer { name, address, at: paths::now_secs() });
    let paired = finish_pairing(&app, &rt, &device_id).await;
    Ok(if paired { "paired" } else { "half" }.to_string())
}

#[tauri::command]
pub async fn sync_unpair(app: AppHandle, device_id: String) -> Result<(), String> {
    let state = app.state::<AppState>();
    let rt = runtime(&state).ok_or("Turn sync on first.")?;
    rt.delete(&format!("/rest/config/devices/{device_id}")).await?;
    let _ = rt.delete(&format!("/rest/config/folders/tl-catalog-{}", short(&device_id))).await;
    Ok(())
}

#[tauri::command]
pub async fn sync_dismiss(app: AppHandle, device_id: String) -> Result<(), String> {
    let state = app.state::<AppState>();
    let rt = runtime(&state).ok_or("Turn sync on first.")?;
    rt.delete(&format!("/rest/cluster/pending/devices?device={device_id}")).await.map(|_| ())
}

/// Ask a paired machine to send one of its games.
#[tauri::command]
pub async fn sync_request_game(app: AppHandle, device_id: String, game_id: String) -> Result<(), String> {
    let state = app.state::<AppState>();
    let rt = runtime(&state).ok_or("Turn sync on first.")?;
    let catalog = peer_catalog(&device_id).ok_or("That PC's library hasn't arrived yet.")?;
    let game = catalog.games.iter().find(|g| g.id == game_id).cloned().ok_or("Game not found on that PC")?;
    let folder_id = format!("tl-game-{}-{}", short(&device_id), game_id.chars().take(8).collect::<String>());
    let mut list = transfers();
    if list.iter().any(|t| t.folder_id == folder_id && (t.state == "waiting" || t.state == "copying")) {
        return Err("Already copying that game.".into());
    }
    let library_path = state.settings.lock().unwrap().library_path.clone();
    let dest = if game.root == "prefix" {
        paths::unique_path(paths::prefixes().join(paths::sanitize_name(&game.name)))
    } else {
        paths::unique_path(library_path.join(paths::sanitize_name(&game.name)))
    };
    std::fs::create_dir_all(&dest).map_err(|e| e.to_string())?;
    list.retain(|t| t.folder_id != folder_id);
    list.push(Transfer {
        folder_id: folder_id.clone(),
        peer_id: device_id.clone(),
        peer_name: catalog.device_name.clone(),
        game,
        dest: dest.clone(),
        state: "waiting".into(),
        done_bytes: 0,
        total_bytes: 0,
        error: None,
        new_game_id: None,
    });
    set_transfers(list.clone());
    let t = list.last().unwrap();
    rt.put_folder(&folder_id, &format!("{} (receiving)", t.game.name), &dest, "receiveonly", std::slice::from_ref(&device_id), false).await?;
    write_catalog(&state, &rt, my_requests());
    Ok(())
}

/// Cancel or clear a transfer. Copied files are deleted only for unfinished transfers.
#[tauri::command]
pub async fn sync_cancel_transfer(app: AppHandle, folder_id: String) -> Result<(), String> {
    let state = app.state::<AppState>();
    let mut list = transfers();
    let Some(pos) = list.iter().position(|t| t.folder_id == folder_id) else { return Ok(()) };
    let t = list.remove(pos);
    set_transfers(list);
    if let Some(rt) = runtime(&state) {
        let _ = rt.delete(&format!("/rest/config/folders/{folder_id}")).await;
        write_catalog(&state, &rt, my_requests());
    }
    if t.state != "done" {
        let library_path = state.settings.lock().unwrap().library_path.clone();
        if paths::is_inside(&t.dest, &library_path) || paths::is_inside(&t.dest, &paths::prefixes()) {
            let _ = std::fs::remove_dir_all(&t.dest);
        }
    }
    Ok(())
}

pub fn notify_library_changed(state: &AppState) {
    if let Some(rt) = runtime(state) {
        write_catalog(state, &rt, my_requests());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn peer(name: &str) -> PairPeer {
        PairPeer { name: name.into(), address: "tcp://192.168.1.20:9999".into(), at: 1000 }
    }

    #[test]
    fn pairing_needs_both_pins() {
        let (a_id, b_id) = ("AAAA", "BBBB");
        let mut a = Pairing::new();
        let mut b = Pairing::new();
        let (a_pin, b_pin) = (a.pin.clone(), b.pin.clone());
        assert_eq!(a_pin.len(), 6);

        // A's PIN is typed into B: B proves it to A, and A confirms.
        let nonce = "0123456789abcdef0123";
        assert!(a.check_incoming(a_id, b_id, peer("B"), nonce, &pin_proof(&a_pin, a_id, b_id, nonce)));
        b.note_outgoing(a_id, peer("A"));
        // One PIN is not a pairing, on either machine.
        assert_eq!(a.complete(b_id, 1001), None);
        assert_eq!(b.complete(a_id, 1001), None);
        // A PIN is used up by the proof that used it.
        assert_ne!(a.pin, a_pin);
        assert!(!a.check_incoming(a_id, b_id, peer("B"), nonce, &pin_proof(&a_pin, a_id, b_id, nonce)));

        // B's PIN is typed into A: now both machines have both halves.
        let nonce2 = "fedcba98765432100000";
        assert!(b.check_incoming(b_id, a_id, peer("A"), nonce2, &pin_proof(&b_pin, b_id, a_id, nonce2)));
        a.note_outgoing(b_id, peer("B"));
        assert_eq!(a.complete(b_id, 1002), Some(peer("B")));
        assert_eq!(b.complete(a_id, 1002), Some(peer("A")));
        // And it is settled once.
        assert_eq!(a.complete(b_id, 1003), None);
    }

    #[test]
    fn wrong_pins_are_refused_and_wear_the_pin_out() {
        let mut a = Pairing::new();
        let first = a.pin.clone();
        let nonce = "0123456789abcdef0123";
        let wrong = if first == "000000" { "111111" } else { "000000" };
        // A proof made for another machine, or by another machine, does not pass for this one.
        assert!(!a.check_incoming("AAAA", "BBBB", peer("B"), nonce, &pin_proof(&first, "CCCC", "BBBB", nonce)));
        assert!(!a.check_incoming("AAAA", "BBBB", peer("B"), nonce, &pin_proof(&first, "AAAA", "EEEE", nonce)));
        // A short one-time number is refused even with the right PIN.
        assert!(!a.check_incoming("AAAA", "BBBB", peer("B"), "short", &pin_proof(&first, "AAAA", "BBBB", "short")));
        assert_eq!(a.pin, first);
        for _ in 0..2 {
            assert!(!a.check_incoming("AAAA", "BBBB", peer("B"), nonce, &pin_proof(wrong, "AAAA", "BBBB", nonce)));
        }
        // Five wrong tries in all: the PIN is replaced, and the old one no longer works.
        assert_ne!(a.pin, first);
        assert!(!a.check_incoming("AAAA", "BBBB", peer("B"), nonce, &pin_proof(&first, "AAAA", "BBBB", nonce)));
        assert!(a.incoming.is_empty());
    }

    #[test]
    fn half_pairings_expire() {
        let mut a = Pairing::new();
        a.note_outgoing("BBBB", peer("B"));
        let pin = a.pin.clone();
        let nonce = "0123456789abcdef0123";
        assert!(a.check_incoming("AAAA", "BBBB", peer("B"), nonce, &pin_proof(&pin, "AAAA", "BBBB", nonce)));
        assert_eq!(a.complete("BBBB", 1000 + PAIR_WINDOW_SECS + 1), None);
        assert_eq!(clean_pin(" 123-456 "), "123456");
    }
}
