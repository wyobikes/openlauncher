//! Developer build only (cargo feature `dev-mcp`): a small diagnostics server that speaks MCP,
//! the Model Context Protocol, so a coding assistant on another machine of the home network can
//! read this launcher's logs and see what the overlay knows while a game runs.
//!
//! What it is and is not:
//! - **Read-only.** The tools read log files, report the overlay's state, and probe
//!   LibreHardwareMonitor's sensor page. Nothing here changes a setting, starts a program of the
//!   caller's choosing, or reads files outside the launcher's log folder.
//! - **Token-protected.** Every request must carry `Authorization: Bearer <token>`. The token is
//!   made on first start and kept in `~/.openlauncher/dev-mcp.json`; Settings shows the command
//!   that connects Claude Code with it.
//! - **Plain HTTP on the local network.** Meant for a trusted home network and a developer
//!   build, which is why the ordinary build does not contain it at all.
//!
//! The transport is MCP's "Streamable HTTP" in its simplest form: the client POSTs JSON-RPC to
//! `/mcp` and gets JSON back. There is no server-initiated stream, so GET answers 405.

use std::io::{Read, Seek, SeekFrom};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::{AppHandle, Manager};

use crate::{paths, AppState};

const DEFAULT_PORT: u16 = 47815;
/// The most one `read_log` call returns.
const MAX_LOG_BYTES: u64 = 256 * 1024;
const PROTOCOL_VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

#[derive(Serialize, Deserialize, Clone)]
struct Config {
    port: u16,
    token: String,
}

fn config_file() -> std::path::PathBuf {
    paths::base().join("dev-mcp.json")
}

/// The saved port and token, made on first use.
fn config() -> Config {
    if let Some(saved) = std::fs::read_to_string(config_file()).ok().and_then(|t| serde_json::from_str::<Config>(&t).ok()) {
        if saved.token.len() >= 32 {
            return saved;
        }
    }
    let fresh = Config {
        port: DEFAULT_PORT,
        token: format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple()),
    };
    let _ = std::fs::create_dir_all(paths::base());
    let _ = std::fs::write(config_file(), serde_json::to_string_pretty(&fresh).unwrap_or_default());
    fresh
}

static STARTED: std::sync::Mutex<Option<Result<(), String>>> = std::sync::Mutex::new(None);

/// What Settings shows about the server.
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Info {
    url: String,
    /// The command that connects Claude Code on another machine.
    command: String,
    /// Why the server is not running, when it is not.
    problem: Option<String>,
}

pub fn info() -> Info {
    let config = config();
    let host = paths::lan_address().map(|ip| ip.to_string()).unwrap_or_else(|| "THIS-PC".into());
    let url = format!("http://{host}:{}/mcp", config.port);
    Info {
        command: format!("claude mcp add --transport http open-launcher-windows {url} --header \"Authorization: Bearer {}\"", config.token),
        url,
        problem: match STARTED.lock().unwrap().clone() {
            Some(Err(why)) => Some(why),
            Some(Ok(())) => None,
            None => Some("not started yet".into()),
        },
    }
}

pub fn start(app: AppHandle) {
    let config = config();
    let server = match tiny_http::Server::http(("0.0.0.0", config.port)) {
        Ok(server) => server,
        Err(e) => {
            let why = format!("can't listen on port {}: {e}", config.port);
            paths::applog(&format!("developer server: {why}"));
            *STARTED.lock().unwrap() = Some(Err(why));
            return;
        }
    };
    *STARTED.lock().unwrap() = Some(Ok(()));
    paths::applog(&format!("developer server: MCP diagnostics listening on port {} (read-only, token required)", config.port));
    let _ = std::thread::Builder::new().name("dev-mcp".into()).spawn(move || {
        for request in server.incoming_requests() {
            let (app, token) = (app.clone(), config.token.clone());
            // One thread per request: a probe may wait seconds for a server that is not there.
            let _ = std::thread::Builder::new().name("dev-mcp-request".into()).spawn(move || {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| serve(&app, &token, request)));
            });
        }
    });
}

fn respond(request: tiny_http::Request, status: u16, body: Option<Value>) {
    let text = body.map(|b| b.to_string()).unwrap_or_default();
    let mut response = tiny_http::Response::from_string(text).with_status_code(status);
    if let Ok(header) = tiny_http::Header::from_bytes(&b"Content-Type"[..], &b"application/json"[..]) {
        response.add_header(header);
    }
    let _ = request.respond(response);
}

/// Compare without stopping at the first difference, so timing says nothing about the token.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn serve(app: &AppHandle, token: &str, mut request: tiny_http::Request) {
    let path = request.url().split('?').next().unwrap_or("").trim_end_matches('/').to_string();
    if path != "/mcp" {
        return respond(request, 404, Some(json!({ "error": "The MCP endpoint is /mcp." })));
    }
    let authorized = request
        .headers()
        .iter()
        .find(|h| h.field.equiv("Authorization"))
        .and_then(|h| h.value.as_str().strip_prefix("Bearer "))
        .is_some_and(|given| same(given.trim(), token));
    if !authorized {
        return respond(request, 401, Some(json!({ "error": "Missing or wrong token. Send the header Authorization: Bearer <token>; the launcher's Settings page shows the full command." })));
    }
    if *request.method() != tiny_http::Method::Post {
        // No server-initiated stream and no sessions to end.
        return respond(request, 405, Some(json!({ "error": "POST JSON-RPC messages to this address." })));
    }
    let mut body = String::new();
    if request.as_reader().take(1024 * 1024).read_to_string(&mut body).is_err() {
        return respond(request, 400, Some(json!({ "error": "The request body is not text." })));
    }
    let Ok(message) = serde_json::from_str::<Value>(&body) else {
        return respond(request, 400, Some(json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": "Parse error" } })));
    };
    // One message, or (older clients) a batch of them. Notifications get no answer.
    let answer = match message {
        Value::Array(batch) => {
            let answers: Vec<Value> = batch.iter().filter_map(|m| handle(app, m)).collect();
            (!answers.is_empty()).then_some(Value::Array(answers))
        }
        single => handle(app, &single),
    };
    match answer {
        Some(answer) => respond(request, 200, Some(answer)),
        None => respond(request, 202, None),
    }
}

/// Answer one JSON-RPC message; None for a notification.
fn handle(app: &AppHandle, message: &Value) -> Option<Value> {
    let id = message.get("id").cloned()?;
    let method = message.get("method").and_then(|m| m.as_str()).unwrap_or("");
    let params = message.get("params").cloned().unwrap_or(Value::Null);
    let result = match method {
        "initialize" => {
            let asked = params.get("protocolVersion").and_then(|v| v.as_str()).unwrap_or("");
            let version = if PROTOCOL_VERSIONS.contains(&asked) { asked } else { PROTOCOL_VERSIONS[0] };
            Ok(json!({
                "protocolVersion": version,
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "open-launcher-dev", "title": "Open Launcher diagnostics", "version": env!("CARGO_PKG_VERSION") },
                "instructions": "Read-only diagnostics for the Open Launcher developer build running on this machine. Start with launcher_info. Follow a log live by calling read_log again with the offset the last call returned. probe_hardware_monitor explains why CPU and GPU temperatures are or are not available to the in-game overlay."
            }))
        }
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": tools() })),
        "tools/call" => {
            let name = params.get("name").and_then(|n| n.as_str()).unwrap_or("");
            let arguments = params.get("arguments").cloned().unwrap_or(json!({}));
            let outcome = match name {
                "launcher_info" => Ok(launcher_info(app)),
                "read_log" => read_log(&arguments),
                "overlay_status" => Ok(overlay_status(app)),
                "probe_hardware_monitor" => Ok(probe_hardware_monitor(&arguments)),
                other => Err(format!("There is no tool named {other}.")),
            };
            let (text, is_error) = match outcome {
                Ok(text) => (text, false),
                Err(text) => (text, true),
            };
            Ok(json!({ "content": [{ "type": "text", "text": text }], "isError": is_error }))
        }
        _ => Err(json!({ "code": -32601, "message": format!("Method not found: {method}") })),
    };
    Some(match result {
        Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
        Err(error) => json!({ "jsonrpc": "2.0", "id": id, "error": error }),
    })
}

fn tools() -> Value {
    let read_only = json!({ "readOnlyHint": true, "destructiveHint": false, "openWorldHint": false });
    json!([
        {
            "name": "launcher_info",
            "description": "Version and build of the running launcher, the operating system, the overlay's settings, which games are running, and the log files that read_log can open (name, size, last change).",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false },
            "annotations": read_only
        },
        {
            "name": "read_log",
            "description": "Read one of the launcher's log files. Without an offset: the last `lines` lines. With `offset` (a byte position): everything written since, which is how to follow a log live, passing each answer's next offset to the next call. launcher.log is the launcher's own log, where the overlay writes what it does; the files named by a game ID hold that game's output.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "A file name from launcher_info's list. Default: launcher.log." },
                    "lines": { "type": "integer", "minimum": 1, "maximum": 2000, "description": "How many lines from the end, when no offset is given. Default 200." },
                    "offset": { "type": "integer", "minimum": 0, "description": "Byte position to read from, as returned by an earlier call." },
                    "contains": { "type": "string", "description": "Only lines containing this text (case-insensitive)." }
                },
                "additionalProperties": false
            },
            "annotations": read_only
        },
        {
            "name": "overlay_status",
            "description": "What the in-game overlay knows right now: whether a game session is on, whether the menu is open, the settings, where temperatures come from and what is wrong with that source, and the statistics last sent to the HUD with their age.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false },
            "annotations": read_only
        },
        {
            "name": "probe_hardware_monitor",
            "description": "Find out why LibreHardwareMonitor's temperatures are or are not reaching the overlay. Checks whether LibreHardwareMonitor is running, what is listening on its web server's port, and asks for its sensor page the way the overlay does, at 127.0.0.1, localhost and this machine's network address. Reports each answer or error, the temperature sensors found, and which ones the overlay would show.",
            "inputSchema": {
                "type": "object",
                "properties": { "port": { "type": "integer", "minimum": 1, "maximum": 65535, "description": "The Remote Web Server's port. Default 8085, the one the overlay uses." } },
                "additionalProperties": false
            },
            "annotations": read_only
        }
    ])
}

fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_default()
}

// ---------------------------------------------------------------------------------------------
// Tools

fn launcher_info(app: &AppHandle) -> String {
    let state = app.state::<AppState>();
    let overlay = state.settings.lock().unwrap().overlay.clone();
    let running: Vec<Value> = {
        let running = state.running.lock().unwrap();
        let games = state.library.lock().unwrap();
        running
            .iter()
            .map(|(id, r)| json!({ "id": id, "name": games.iter().find(|g| &g.id == id).map(|g| g.name.clone()), "pid": r.pid }))
            .collect()
    };
    let mut logs: Vec<Value> = std::fs::read_dir(paths::logs())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let meta = entry.metadata().ok()?;
            let changed = meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
            meta.is_file().then(|| json!({ "name": entry.file_name().to_string_lossy(), "bytes": meta.len(), "changedSecondsAgo": paths::now_secs().saturating_sub(changed) }))
        })
        .collect();
    logs.sort_by_key(|l| l["changedSecondsAgo"].as_u64().unwrap_or(u64::MAX));
    pretty(&json!({
        "version": env!("CARGO_PKG_VERSION"),
        "build": env!("OPEN_LAUNCHER_BUILD"),
        "os": std::env::consts::OS,
        "now": paths::now_secs(),
        "logFolder": paths::logs().display().to_string(),
        "overlaySettings": overlay,
        "runningGames": running,
        "logs": logs,
    }))
}

/// A log's name as given must be a plain file name: nothing that leads out of the log folder.
fn log_path(name: &str) -> Result<std::path::PathBuf, String> {
    if name.is_empty() || name.contains(['/', '\\', ':']) || name.contains("..") {
        return Err("Give a plain file name from launcher_info's list of logs.".into());
    }
    let path = paths::logs().join(name);
    if !path.is_file() {
        return Err(format!("There is no log named {name}. launcher_info lists the ones there are."));
    }
    Ok(path)
}

fn read_log(arguments: &Value) -> Result<String, String> {
    let name = arguments.get("name").and_then(|v| v.as_str()).unwrap_or("launcher.log");
    let path = log_path(name)?;
    let mut file = std::fs::File::open(&path).map_err(|e| format!("Can't open {name}: {e}"))?;
    let size = file.metadata().map_err(|e| e.to_string())?.len();
    let lines = arguments.get("lines").and_then(|v| v.as_u64()).unwrap_or(200).clamp(1, 2000) as usize;
    let offset = arguments.get("offset").and_then(|v| v.as_u64());
    // From the offset when following; otherwise a tail big enough to hold the lines asked for.
    let from = match offset {
        Some(offset) if offset <= size => offset.max(size.saturating_sub(MAX_LOG_BYTES)),
        // The file is shorter than the offset: it was replaced, so start over.
        Some(_) => size.saturating_sub(MAX_LOG_BYTES),
        None => size.saturating_sub(MAX_LOG_BYTES),
    };
    file.seek(SeekFrom::Start(from)).map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    file.take(MAX_LOG_BYTES).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    let next = from + bytes.len() as u64;
    let text = String::from_utf8_lossy(&bytes);
    let mut kept: Vec<&str> = text.lines().collect();
    // A read that starts in the middle of the file starts in the middle of a line.
    if from > 0 && offset.is_none() && !kept.is_empty() {
        kept.remove(0);
    }
    if let Some(needle) = arguments.get("contains").and_then(|v| v.as_str()).filter(|n| !n.is_empty()) {
        let needle = needle.to_lowercase();
        kept.retain(|line| line.to_lowercase().contains(&needle));
    }
    if offset.is_none() && kept.len() > lines {
        kept.drain(..kept.len() - lines);
    }
    let header = format!(
        "{name}: {} line(s), bytes {from}-{next} of {size}. Next offset: {next}. Lines in launcher.log start with the time in seconds since 1970; it is {} now.",
        kept.len(),
        paths::now_secs()
    );
    Ok(format!("{header}\n\n{}", kept.join("\n")))
}

fn overlay_status(app: &AppHandle) -> String {
    let diagnostics = crate::overlay::diagnostics();
    let age = diagnostics.last_stats_at.map(|at| paths::now_secs().saturating_sub(at));
    let settings = app.state::<AppState>().settings.lock().unwrap().overlay.clone();
    pretty(&json!({
        "session": crate::overlay::overlay_state(app.clone()),
        "settings": settings,
        "temperatureSource": diagnostics.temperature_source,
        "temperatureProblem": diagnostics.temperature_problem,
        "lastStats": diagnostics.last_stats,
        "lastStatsSecondsAgo": age,
        "note": "session is null when no game with an overlay is running; the temperature fields then describe the last session.",
    }))
}

/// Run one of the fixed, read-only system commands below and return what it printed.
#[cfg(windows)]
fn run(program: &str, args: &[&str]) -> Result<String, String> {
    let output = paths::quiet_std(&mut std::process::Command::new(program))
        .args(args)
        .output()
        .map_err(|e| format!("can't run {program}: {e}"))?;
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Windows: is LibreHardwareMonitor running, and what listens on the port.
#[cfg(windows)]
fn system_view(port: u16) -> Value {
    let from_table: Vec<String> = crate::overlay_win::listening_addresses(port).iter().map(|a| a.to_string()).collect();
    let processes = run("tasklist", &["/FO", "CSV", "/NH"]).map(|out| {
        out.lines()
            .filter(|l| l.to_lowercase().contains("hardwaremonitor"))
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
    });
    let needle = format!(":{port} ");
    let listeners = run("netstat", &["-ano", "-p", "TCP"]).map(|out| {
        out.lines()
            .filter(|l| l.contains(&needle) && l.to_uppercase().contains("LISTENING"))
            .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
            .collect::<Vec<_>>()
    });
    json!({
        "hardwareMonitorProcesses": processes.unwrap_or_else(|e| vec![e]),
        "listeningOnPort": listeners.unwrap_or_else(|e| vec![e]),
        "listeningAddressesTheOverlayFinds": from_table,
        "listenersNote": "Columns: protocol, local address, remote address, state, process ID. Process 4 (System) is Windows' HTTP service, which is what LibreHardwareMonitor's web server listens through. 0.0.0.0 means every address; a single address means only that one answers.",
    })
}

#[cfg(not(windows))]
fn system_view(_port: u16) -> Value {
    json!({ "note": "The process and listener checks are for Windows; only the web requests were made." })
}

fn error_chain(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        text.push_str(": ");
        text.push_str(&cause.to_string());
        source = cause.source();
    }
    text
}

/// A reading to one decimal, as a number that prints that way.
fn tenths(value: f32) -> f64 {
    (value as f64 * 10.0).round() / 10.0
}

fn probe_hardware_monitor(arguments: &Value) -> String {
    let port = arguments.get("port").and_then(|v| v.as_u64()).filter(|p| (1..=65535).contains(p)).unwrap_or(8085) as u16;
    // The same list the overlay tries: where Windows says the port is listened on, then the
    // usual names.
    #[cfg(windows)]
    let hosts = crate::overlay_win::monitor_hosts(port);
    #[cfg(not(windows))]
    let hosts = {
        let mut hosts = vec!["127.0.0.1".to_string(), "localhost".to_string()];
        hosts.extend(paths::lan_address().map(|ip| ip.to_string()));
        hosts
    };
    let mut attempts = Vec::new();
    let mut sensors = None;
    let mut working = Vec::new();
    for host in &hosts {
        let url = format!("http://{host}:{port}/data.json");
        let started = Instant::now();
        let outcome: Result<(u16, String), String> = tauri::async_runtime::block_on(async {
            let client = reqwest::Client::builder().no_proxy().timeout(Duration::from_secs(3)).build().map_err(|e| error_chain(&e))?;
            let response = client.get(&url).send().await.map_err(|e| error_chain(&e))?;
            let status = response.status().as_u16();
            let body = response.text().await.map_err(|e| error_chain(&e))?;
            Ok((status, body))
        });
        let ms = started.elapsed().as_millis() as u64;
        attempts.push(match outcome {
            Err(why) => json!({ "url": url, "ok": false, "milliseconds": ms, "error": why }),
            Ok((status, body)) => match serde_json::from_str::<Value>(&body) {
                Ok(page) if (200..300).contains(&status) => {
                    let found = crate::overlay::lhm_temperatures(&page);
                    let (cpu, gpu) = crate::overlay::pick_temperatures(&found);
                    working.push(host.clone());
                    let report = json!({ "url": url, "ok": true, "milliseconds": ms, "status": status, "bytes": body.len(), "temperatureSensors": found.len(), "overlayWouldShow": { "cpuCelsius": cpu.map(tenths), "gpuCelsius": gpu.map(tenths) } });
                    sensors.get_or_insert(found);
                    report
                }
                _ => json!({ "url": url, "ok": false, "milliseconds": ms, "status": status, "bytes": body.len(), "error": "the answer is not the sensor page", "start": body.chars().take(300).collect::<String>() }),
            },
        });
    }
    let conclusion = if let Some(first) = working.first() {
        match sensors.as_deref().map(crate::overlay::pick_temperatures) {
            Some((None, None)) => format!("The web server answers at {first}, but its page has no CPU or GPU temperature sensor. LibreHardwareMonitor needs to run as administrator, with its driver (PawnIO in 0.9.6 and later) installed, to read them."),
            _ => format!("The web server answers at {first}, which is where the overlay will read it, and its page has temperatures. If the HUD shows none, see overlay_status for the overlay's own view: the overlay gives each request 2 seconds."),
        }
    } else {
        format!("Nothing answered on port {port}. Either LibreHardwareMonitor is not running, its Options > Remote Web Server > Run is off, or it uses another port (the overlay asks port 8085). The process and listener lists say which.")
    };
    pretty(&json!({
        "conclusion": conclusion,
        "overlayAsks": "port 8085 at each address in attempts, in that order (the addresses Windows reports the port listened on come first); each with a 2 second limit, once a second while a game runs",
        "attempts": attempts,
        "temperatureSensorsFound": sensors.map(|found| found.iter().map(|s| json!({ "id": s.id, "name": s.name, "celsius": tenths(s.celsius) })).collect::<Vec<_>>()),
        "system": system_view(port),
        "overlayLastKnew": {
            "temperatureSource": crate::overlay::diagnostics().temperature_source,
            "temperatureProblem": crate::overlay::diagnostics().temperature_problem,
        },
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_names_cannot_leave_the_log_folder() {
        for bad in ["", "../settings.json", "..\\secrets.json", "proton/x.log", "C:\\Windows\\win.ini", "a/../../b", "/etc/passwd"] {
            assert!(log_path(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn tokens_are_compared_whole() {
        assert!(same("abc123", "abc123"));
        assert!(!same("abc123", "abc124"));
        assert!(!same("abc", "abc123"));
        assert!(!same("", "abc123"));
    }
}
