//! Headless "bridge" mode, used by the Electron edition of Open Launcher.
//!
//! When started with `OPEN_LAUNCHER_BRIDGE=<port>:<token>`, the core runs without a window
//! and serves its commands over a WebSocket on 127.0.0.1. The Electron app (which provides
//! the window and the embedded browser) runs the same React interface and sends it the same
//! commands the Tauri window would, and receives the same events. Only a client that
//! presents the token (passed privately by the Electron app) can connect.
//!
//! Messages: `{"id":1,"cmd":"list_games","args":{...}}` → `{"id":1,"ok":true,"result":…}`;
//! events are pushed as `{"event":"downloads","payload":…}`.

use futures_util::{SinkExt, StreamExt};
use serde::Serialize;
use serde_json::{json, Value};
use std::sync::OnceLock;
use tauri::{AppHandle, Manager};
use tokio::sync::{broadcast, mpsc};
use tokio_tungstenite::tungstenite::Message;

use crate::{companion, debrid, downloads, library, proton, saves, settings, steam, sync, AppState};

static EVENTS: OnceLock<broadcast::Sender<String>> = OnceLock::new();

/// `(port, token)` when this process runs in bridge mode.
pub fn config() -> Option<(u16, String)> {
    let raw = std::env::var("OPEN_LAUNCHER_BRIDGE").ok()?;
    let (port, token) = raw.split_once(':')?;
    let port = port.parse().ok()?;
    (token.len() >= 32).then(|| (port, token.to_string()))
}

pub fn enabled() -> bool {
    config().is_some()
}

/// Forward an app event to the bridge client (no-op unless in bridge mode).
pub fn broadcast<S: Serialize>(event: &str, payload: &S) {
    if let Some(tx) = EVENTS.get() {
        if let Ok(payload) = serde_json::to_value(payload) {
            let _ = tx.send(json!({ "event": event, "payload": payload }).to_string());
        }
    }
}

pub async fn serve(app: AppHandle, port: u16, token: String) {
    let (tx, _) = broadcast::channel(4096);
    let _ = EVENTS.set(tx);
    let listener = match tokio::net::TcpListener::bind(("127.0.0.1", port)).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("bridge: can't listen on 127.0.0.1:{port}: {e}");
            app.exit(3);
            return;
        }
    };
    println!("OPEN_LAUNCHER_BRIDGE_READY {port}");
    loop {
        let Ok((stream, peer)) = listener.accept().await else { continue };
        if !peer.ip().is_loopback() {
            continue;
        }
        let app = app.clone();
        let token = token.clone();
        tauri::async_runtime::spawn(async move {
            let check = |req: &tokio_tungstenite::tungstenite::handshake::server::Request,
                         resp: tokio_tungstenite::tungstenite::handshake::server::Response| {
                let ok = req
                    .uri()
                    .query()
                    .and_then(|q| q.split('&').find_map(|kv| kv.strip_prefix("token=")))
                    .is_some_and(|t| t == token);
                if ok {
                    Ok(resp)
                } else {
                    let mut denied = tokio_tungstenite::tungstenite::handshake::server::ErrorResponse::new(Some("forbidden".into()));
                    *denied.status_mut() = tokio_tungstenite::tungstenite::http::StatusCode::FORBIDDEN;
                    Err(denied)
                }
            };
            let Ok(socket) = tokio_tungstenite::accept_hdr_async(stream, check).await else { return };
            connection(app, socket).await;
        });
    }
}

async fn connection(app: AppHandle, socket: tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>) {
    let (mut sink, mut stream) = socket.split();
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<String>();
    let mut events = EVENTS.get().map(|tx| tx.subscribe());

    let writer = tauri::async_runtime::spawn(async move {
        loop {
            let message = match events.as_mut() {
                Some(events) => tokio::select! {
                    m = out_rx.recv() => m,
                    e = events.recv() => match e {
                        Ok(text) => Some(text),
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(_) => None,
                    },
                },
                None => out_rx.recv().await,
            };
            let Some(text) = message else { break };
            if sink.send(Message::Text(text.into())).await.is_err() {
                break;
            }
        }
    });

    while let Some(Ok(message)) = stream.next().await {
        let Message::Text(text) = message else { continue };
        let Ok(request) = serde_json::from_str::<Value>(&text) else { continue };
        let id = request["id"].clone();
        let cmd = request["cmd"].as_str().unwrap_or("").to_string();
        let args = request["args"].clone();
        let app = app.clone();
        let out = out_tx.clone();
        tauri::async_runtime::spawn(async move {
            let reply = match dispatch(&app, &cmd, &args).await {
                Ok(result) => json!({ "id": id, "ok": true, "result": result }),
                Err(error) => json!({ "id": id, "ok": false, "error": error }),
            };
            let _ = out.send(reply.to_string());
        });
    }
    writer.abort();
}

fn arg<T: serde::de::DeserializeOwned>(args: &Value, key: &str) -> Result<T, String> {
    serde_json::from_value(args.get(key).cloned().unwrap_or(Value::Null)).map_err(|e| format!("bad argument {key}: {e}"))
}

fn ok<T: Serialize>(value: T) -> Result<Value, String> {
    serde_json::to_value(value).map_err(|e| e.to_string())
}

/// The same commands the Tauri window can invoke, with the same argument names.
async fn dispatch(app: &AppHandle, cmd: &str, a: &Value) -> Result<Value, String> {
    let app = app.clone();
    match cmd {
        // settings
        "get_settings" => ok(settings::get_settings(app.state())),
        "save_settings" => ok(settings::save_settings(app.clone(), app.state(), arg(a, "settings")?).await?),
        "system_info" => ok(settings::system_info(app.state())),
        // library
        "list_games" => ok(library::list_games(app.state())),
        "running_games" => ok(library::running_games(app.state())),
        "add_game" => ok(library::add_game(app.state(), arg(a, "name")?, arg(a, "executable")?, arg(a, "installDir")?)?),
        "update_game" => ok(library::update_game(app.state(), arg(a, "update")?)?),
        "remove_game" => ok(library::remove_game(app.state(), arg(a, "id")?, arg(a, "deleteFiles")?, arg(a, "deletePrefix")?)?),
        "scan_executables" => ok(library::scan_executables(arg(a, "dir")?).await),
        "game_executables" => ok(library::game_executables(app.state(), arg(a, "id")?).await?),
        "launch_game" => ok(library::launch_game(app.clone(), arg(a, "id")?).await?),
        "run_in_prefix" => ok(library::run_in_prefix(app.clone(), arg(a, "id")?, arg(a, "executable")?).await?),
        "stop_game" => ok(library::stop_game(app.clone(), arg(a, "id")?).await?),
        "game_log" => ok(library::game_log(arg(a, "id")?)),
        "open_folder" => ok(library::open_folder(app.clone(), arg(a, "path")?)?),
        // proton
        "list_proton" => ok(proton::list_proton()),
        "remove_proton" => ok(proton::remove_proton(arg(a, "path")?)?),
        "proton_releases" => ok(proton::proton_releases(arg(a, "flavor")?).await?),
        "install_proton" => ok(proton::install_proton(app.clone(), arg(a, "name")?, arg(a, "url")?, arg(a, "checksumUrl")?).await?),
        // downloads
        "list_downloads" => ok(downloads::list_downloads(app.state())),
        "add_download" => ok(downloads::add_download(app.clone(), arg(a, "url")?).await?),
        "debrid_send" => ok(downloads::debrid_send(app.clone(), arg(a, "url")?).await?),
        "pause_download" => ok(downloads::pause_download(app.clone(), arg(a, "id")?).await?),
        "resume_download" => ok(downloads::resume_download(app.clone(), arg(a, "id")?).await?),
        "cancel_download" => ok(downloads::cancel_download(app.clone(), arg(a, "id")?, arg(a, "deleteFiles")?).await?),
        "clear_finished_downloads" => ok(downloads::clear_finished_downloads(app.clone())),
        "extract_download" => ok(downloads::extract_download(app.clone(), arg(a, "id")?)?),
        "import_download" => ok(downloads::import_download(app.clone(), arg(a, "id")?, arg(a, "name")?, arg(a, "executable")?)?),
        // debrid
        "debrid_status" => ok(debrid::debrid_status(app.state())),
        "debrid_link" => ok(debrid::debrid_link(app.clone(), arg(a, "provider")?, arg(a, "token")?).await?),
        "debrid_unlink" => ok(debrid::debrid_unlink(app.clone(), arg(a, "provider")?)?),
        "debrid_set_active" => ok(debrid::debrid_set_active(app.clone(), arg(a, "provider")?)?),
        "debrid_account" => ok(debrid::debrid_account(arg(a, "provider")?).await?),
        // steam
        "steam_search" => ok(steam::steam_search(arg(a, "query")?).await?),
        "steam_guess" => ok(steam::steam_guess(app.state(), arg(a, "id")?).await?),
        "steam_apply" => ok(steam::steam_apply(app.clone(), arg(a, "id")?, arg(a, "appId")?, arg(a, "name")?).await?),
        "steam_clear" => ok(steam::steam_clear(app.clone(), arg(a, "id")?)?),
        "steam_info" => ok(steam::steam_info(app.clone(), arg(a, "id")?).await?),
        // saves
        "detect_saves" => ok(saves::detect_saves(app.state(), arg(a, "id")?).await?),
        "add_save_folder" => ok(saves::add_save_folder(app.state(), arg(a, "id")?, arg(a, "path")?)?),
        "set_save_paths" => ok(saves::set_save_paths(app.state(), arg(a, "id")?, arg(a, "tokens")?, arg(a, "sync")?)?),
        "push_saves_now" => ok(saves::push_saves_now(app.clone(), arg(a, "id")?)?),
        "open_save_backups" => ok(saves::open_save_backups(app.clone(), arg(a, "id")?)?),
        // sync
        "sync_status" => ok(sync::sync_status(app.clone()).await?),
        "sync_pair" => ok(sync::sync_pair(app.clone(), arg(a, "deviceId")?, arg(a, "name")?, arg(a, "address")?, arg(a, "pin")?).await?),
        "sync_unpair" => ok(sync::sync_unpair(app.clone(), arg(a, "deviceId")?).await?),
        "sync_dismiss" => ok(sync::sync_dismiss(app.clone(), arg(a, "deviceId")?).await?),
        "sync_request_game" => ok(sync::sync_request_game(app.clone(), arg(a, "deviceId")?, arg(a, "gameId")?).await?),
        "sync_cancel_transfer" => ok(sync::sync_cancel_transfer(app.clone(), arg(a, "folderId")?).await?),
        // browser activity log
        "browser_open_log" => ok(crate::browser::browser_open_log(app.clone())?),
        // Electron's embedded browser reports downloads/magnets the same way the companion extension does.
        "companion_call" => ok(companion::call(&app, &arg::<String>(a, "path")?, &a["body"]).await),
        other => Err(format!("Unknown command {other}")),
    }
}

/// In bridge mode the core lives as long as the Electron app: it exits when its stdin closes.
pub fn exit_with_parent(app: AppHandle) {
    std::thread::spawn(move || {
        use std::io::Read;
        let mut stdin = std::io::stdin();
        let mut buf = [0u8; 256];
        while matches!(stdin.read(&mut buf), Ok(n) if n > 0) {}
        let state = app.state::<AppState>();
        if let Some(aria2) = state.aria2.as_ref() {
            aria2.kill();
        }
        sync::stop(&state);
        app.exit(0);
    });
}
