//! Finding and syncing save files.
//!
//! **Finding.** Ludusavi's manifest (built from PCGamingWiki) lists save locations for tens
//! of thousands of games, keyed by Steam app id. We map its Windows placeholders onto the
//! game's prefix (`<home>` → `pfx/drive_c/users/steamuser`, `<winAppData>` → its
//! `AppData/Roaming`, `<base>` → the game folder, …). For games it doesn't know, the
//! launcher compares the prefix before and after a play session and suggests the folders
//! that changed.
//!
//! **Syncing.** Saves are mirrored into `~/.openlauncher/sync/saves/<game>/`, which
//! Syncthing shares between paired machines. After a game exits, local saves are copied
//! there. Before a game starts, if another machine wrote newer saves, they're copied into
//! the prefix. The local saves are backed up first to `~/.openlauncher/save-backups/`.
//! Nothing is copied while a game runs.
//!
//! Save paths are stored as `prefix:<path under pfx/drive_c>` or `game:<path under the
//! game folder>`, so they mean the same thing on every machine.

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use tauri::{AppHandle, Manager, State};

use crate::library::{self, Game};
use crate::{emit_ui, paths, AppState};

const MANIFEST_URL: &str = "https://raw.githubusercontent.com/mtkennerly/ludusavi-manifest/master/data/manifest.yaml";
const MANIFEST_MAX_AGE: u64 = 7 * 24 * 3600;

fn index_file() -> PathBuf {
    paths::base().join("ludusavi-index.json")
}
pub fn sync_saves_dir() -> PathBuf {
    paths::base().join("sync").join("saves")
}
fn backups_dir() -> PathBuf {
    paths::base().join("save-backups")
}

// ---------------------------------------------------------------------------
// Ludusavi manifest → compact index
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct ManifestEntry {
    #[serde(default)]
    files: HashMap<String, FileRule>,
    #[serde(default)]
    steam: Option<SteamRef>,
}

#[derive(Deserialize, Default)]
struct FileRule {
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    when: Vec<When>,
}

#[derive(Deserialize)]
struct When {
    os: Option<String>,
}

#[derive(Deserialize)]
struct SteamRef {
    id: Option<u64>,
}

/// Windows save paths per Steam id and per normalized game name.
#[derive(Serialize, Deserialize, Default)]
struct Index {
    updated: u64,
    by_steam: HashMap<u64, Vec<String>>,
    by_name: HashMap<String, Vec<String>>,
}

fn normalize_name(s: &str) -> String {
    s.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect()
}

fn build_index(yaml: &str) -> Result<Index, String> {
    let manifest: HashMap<String, ManifestEntry> =
        serde_yaml::from_str(yaml).map_err(|e| format!("Couldn't read the save manifest: {e}"))?;
    let mut index = Index { updated: paths::now_secs(), ..Default::default() };
    for (name, entry) in manifest {
        let saves: Vec<String> = entry
            .files
            .into_iter()
            .filter(|(_, rule)| rule.tags.iter().any(|t| t == "save"))
            .filter(|(_, rule)| rule.when.is_empty() || rule.when.iter().any(|w| w.os.as_deref().is_none_or(|o| o == "windows")))
            .map(|(path, _)| path)
            .filter(|p| !p.contains("<xdg") && !p.starts_with("<home>/Library") && !p.contains("<root>"))
            .collect();
        if saves.is_empty() {
            continue;
        }
        if let Some(id) = entry.steam.and_then(|s| s.id) {
            index.by_steam.insert(id, saves.clone());
        }
        index.by_name.insert(normalize_name(&name), saves);
    }
    Ok(index)
}

static INDEX: std::sync::Mutex<Option<std::sync::Arc<Index>>> = std::sync::Mutex::new(None);

async fn index() -> Result<std::sync::Arc<Index>, String> {
    if let Some(i) = INDEX.lock().unwrap().clone() {
        if paths::now_secs().saturating_sub(i.updated) < MANIFEST_MAX_AGE {
            return Ok(i);
        }
    }
    let cached: Index = crate::store::load(&index_file());
    if paths::now_secs().saturating_sub(cached.updated) < MANIFEST_MAX_AGE && !cached.by_steam.is_empty() {
        let arc = std::sync::Arc::new(cached);
        *INDEX.lock().unwrap() = Some(arc.clone());
        return Ok(arc);
    }
    let yaml = reqwest::Client::builder()
        .user_agent("open-launcher")
        .timeout(std::time::Duration::from_secs(120))
        .build()
        .map_err(|e| e.to_string())?
        .get(MANIFEST_URL)
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|e| format!("Couldn't download the save manifest: {e}"))?
        .text()
        .await
        .map_err(|e| e.to_string())?;
    let built = tauri::async_runtime::spawn_blocking(move || build_index(&yaml))
        .await
        .map_err(|e| e.to_string())??;
    let _ = crate::store::save(&index_file(), &built);
    let arc = std::sync::Arc::new(built);
    *INDEX.lock().unwrap() = Some(arc.clone());
    Ok(arc)
}

// ---------------------------------------------------------------------------
// Placeholder mapping
// ---------------------------------------------------------------------------

/// Where a `prefix:` path points. Linux: the game's Wine prefix (`pfx/drive_c`).
/// Windows: the real C: drive, with the Wine user `steamuser` mapped to this Windows user,
/// so the same token means the same save folder on both systems.
#[cfg(windows)]
fn windows_path(rel: &str) -> Option<PathBuf> {
    let env = |k: &str| std::env::var_os(k).map(PathBuf::from);
    let parts: Vec<&str> = rel.split('/').filter(|p| !p.is_empty()).collect();
    match parts.as_slice() {
        ["users", "steamuser", rest @ ..] => Some(env("USERPROFILE")?.join(rest.join("\\"))),
        ["users", "Public", rest @ ..] => Some(env("PUBLIC").unwrap_or_else(|| PathBuf::from(r"C:\Users\Public")).join(rest.join("\\"))),
        ["ProgramData", rest @ ..] => Some(env("PROGRAMDATA").unwrap_or_else(|| PathBuf::from(r"C:\ProgramData")).join(rest.join("\\"))),
        _ => None,
    }
}

/// The folder that holds `users/steamuser` (Linux: the prefix's drive_c), and the
/// "steamuser" home itself.
fn user_home(game: &Game) -> PathBuf {
    #[cfg(windows)]
    {
        let _ = game;
        std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_default()
    }
    #[cfg(not(windows))]
    {
        drive_c(game).join("users/steamuser")
    }
}

fn drive_c(game: &Game) -> PathBuf {
    game.prefix.join("pfx").join("drive_c")
}

/// Turn a manifest path into a stored token path, or None if it can't live in this game.
/// Returns the folder to sync: everything up to the first wildcard.
fn manifest_to_token(raw: &str) -> Option<String> {
    let user = "prefix:users/steamuser";
    let mapped = raw
        .replace("<home>", user)
        .replace("<winAppData>", &format!("{user}/AppData/Roaming"))
        .replace("<winLocalAppData>", &format!("{user}/AppData/Local"))
        .replace("<winDocuments>", &format!("{user}/Documents"))
        .replace("<winPublic>", "prefix:users/Public")
        .replace("<winProgramData>", "prefix:ProgramData")
        .replace("<winDir>", "prefix:windows")
        .replace("<osUserName>", "steamuser")
        .replace("<base>", "game:")
        .replace("<storeUserId>", "*")
        .replace("<storeGameId>", "*");
    // Microsoft Store / Xbox app copies keep saves in their own package sandbox.
    if mapped.contains('<') || mapped.contains("/AppData/Local/Packages/") {
        return None;
    }
    // Keep the directory part before any glob.
    let mut kept = Vec::new();
    for part in mapped.split('/') {
        if part.contains('*') || part.contains('?') || part.contains('[') {
            break;
        }
        kept.push(part);
    }
    let token = kept.join("/").replace("game:/", "game:").trim_end_matches('/').to_string();
    // Too broad (e.g. the whole user folder or the whole game folder) isn't useful.
    let depth = token.split_once(':').map(|(_, p)| p.split('/').filter(|s| !s.is_empty()).count()).unwrap_or(0);
    let min_depth = if token.starts_with("prefix:") { 4 } else { 1 };
    (depth >= min_depth).then_some(token)
}

pub fn resolve(game: &Game, token: &str) -> Option<PathBuf> {
    let (root, rel) = token.split_once(':')?;
    let rel = rel.trim_start_matches('/');
    match root {
        #[cfg(windows)]
        "prefix" => {
            let _ = game;
            windows_path(rel)
        }
        #[cfg(not(windows))]
        "prefix" => Some(drive_c(game).join(rel)),
        "game" => Some(game.install_dir.join(rel)),
        _ => None,
    }
}

/// Remove nested duplicates: keep the outermost folders.
fn dedupe(mut tokens: Vec<String>) -> Vec<String> {
    tokens.sort();
    tokens.dedup();
    let mut out: Vec<String> = Vec::new();
    for t in tokens {
        if !out.iter().any(|o| t.starts_with(&format!("{o}/"))) {
            out.push(t);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Detection
// ---------------------------------------------------------------------------

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct SaveLocation {
    pub token: String,
    pub path: String,
    pub exists: bool,
    pub size: u64,
    pub files: u64,
    /// "manifest" (Ludusavi), "observed" (changed while you played) or "chosen" (picked by hand).
    pub source: String,
    /// When the newest file in it changed, in seconds since 1970.
    pub last_changed: Option<u64>,
    /// Its most recently changed files, newest first: a hint at what the folder holds.
    pub recent: Vec<RecentFile>,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RecentFile {
    pub name: String,
    pub modified: u64,
}

const RECENT_FILES: usize = 3;

fn dir_stats(path: &Path) -> (u64, u64, Vec<RecentFile>) {
    let mut size = 0;
    let mut files = 0;
    let mut recent: Vec<RecentFile> = Vec::new();
    let mut stack = vec![path.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for e in entries.flatten() {
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() {
                stack.push(e.path());
            } else if ft.is_file() {
                files += 1;
                let Ok(meta) = e.metadata() else { continue };
                size += meta.len();
                let modified = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                recent.push(RecentFile { name: e.file_name().to_string_lossy().into_owned(), modified });
                // Keep the list short while walking big folders.
                if recent.len() > 64 {
                    newest_first(&mut recent);
                }
            }
        }
    }
    newest_first(&mut recent);
    (size, files, recent)
}

fn newest_first(files: &mut Vec<RecentFile>) {
    files.sort_by(|a, b| b.modified.cmp(&a.modified).then_with(|| a.name.cmp(&b.name)));
    files.truncate(RECENT_FILES);
}

fn describe(game: &Game, token: &str, source: &str) -> Option<SaveLocation> {
    let path = resolve(game, token)?;
    let exists = path.exists();
    let (size, files, recent) = if exists { dir_stats(&path) } else { (0, 0, Vec::new()) };
    Some(SaveLocation {
        token: token.to_string(),
        path: path.display().to_string(),
        exists,
        size,
        files,
        source: source.into(),
        last_changed: recent.first().map(|f| f.modified).filter(|m| *m > 0),
        recent,
    })
}

/// Save folders for a game: the manifest's, plus what was seen changing during play.
#[tauri::command]
pub async fn detect_saves(state: State<'_, AppState>, id: String) -> Result<Vec<SaveLocation>, String> {
    let game = library::find_game(&state, &id)?;
    let mut tokens: Vec<(String, &str)> = Vec::new();
    match index().await {
        Ok(index) => {
            let raw = game
                .steam_app_id
                .and_then(|id| index.by_steam.get(&id))
                .or_else(|| index.by_name.get(&normalize_name(&game.name)))
                .cloned()
                .unwrap_or_default();
            let found: Vec<String> = raw.iter().filter_map(|r| manifest_to_token(r)).collect();
            for t in dedupe(found) {
                tokens.push((t, "manifest"));
            }
        }
        Err(e) if game.save_suggestions.is_empty() => return Err(e),
        Err(_) => {}
    }
    for t in &game.save_suggestions {
        if !tokens.iter().any(|(k, _)| k == t) {
            tokens.push((t.clone(), "observed"));
        }
    }
    // Folders the user pointed at by hand, or ticked earlier, that nothing above lists.
    for t in &game.save_paths {
        if !tokens.iter().any(|(k, _)| k == t) {
            tokens.push((t.clone(), "chosen"));
        }
    }
    let mut found: Vec<SaveLocation> = tokens.iter().filter_map(|(t, s)| describe(&game, t, s)).collect();
    order_locations(&mut found);
    Ok(found)
}

/// Known locations first, then hand-picked ones, then the guesses with the most recently
/// changed on top: that one is the likeliest to be the saves.
fn order_locations(found: &mut [SaveLocation]) {
    let rank = |s: &str| match s {
        "manifest" => 0,
        "chosen" => 1,
        _ => 2,
    };
    found.sort_by(|a, b| {
        rank(&a.source).cmp(&rank(&b.source)).then_with(|| b.last_changed.cmp(&a.last_changed))
    });
}

/// The token for a folder the user picked by hand, if it is somewhere saves can be synced
/// from: the game's user folders, its prefix, or its own folder.
fn token_for(game: &Game, folder: &Path) -> Option<String> {
    let rel = |base: &Path| {
        folder.strip_prefix(base).ok().map(|r| {
            r.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/")
        })
    };
    if let Some(r) = rel(&user_home(game)).filter(|r| !r.is_empty()) {
        return Some(format!("prefix:users/steamuser/{r}"));
    }
    #[cfg(not(windows))]
    if let Some(r) = rel(&drive_c(game)).filter(|r| !r.is_empty()) {
        return Some(format!("prefix:{r}"));
    }
    rel(&game.install_dir).filter(|r| !r.is_empty()).map(|r| format!("game:{r}"))
}

/// "I know where my saves are": add a folder picked by hand to this game's save folders.
#[tauri::command]
pub fn add_save_folder(state: State<'_, AppState>, id: String, path: String) -> Result<Game, String> {
    let game = library::find_game(&state, &id)?;
    let folder = PathBuf::from(&path);
    if !folder.is_dir() {
        return Err("That folder doesn't exist.".into());
    }
    let token = token_for(&game, &folder).ok_or(if cfg!(windows) {
        "Choose a folder inside your user folder or inside the game's own folder."
    } else {
        "Choose a folder inside the game's prefix or inside the game's own folder."
    })?;
    let game = {
        let mut games = state.library.lock().unwrap();
        let g = games.iter_mut().find(|g| g.id == id).ok_or("Game not found")?;
        let mut paths = g.save_paths.clone();
        paths.push(token);
        g.save_paths = dedupe(paths);
        g.clone()
    };
    library::save(&state);
    Ok(game)
}

/// Choose which folders are this game's saves, and whether to sync them.
#[tauri::command]
pub fn set_save_paths(state: State<'_, AppState>, id: String, tokens: Vec<String>, sync: bool) -> Result<Game, String> {
    for t in &tokens {
        let ok = (t.starts_with("prefix:") || t.starts_with("game:")) && !t.contains("..");
        if !ok {
            return Err(format!("Invalid save path {t}"));
        }
    }
    let game = {
        let mut games = state.library.lock().unwrap();
        let g = games.iter_mut().find(|g| g.id == id).ok_or("Game not found")?;
        g.save_paths = dedupe(tokens);
        g.sync_saves = sync && !g.save_paths.is_empty();
        g.clone()
    };
    library::save(&state);
    Ok(game)
}

// ---------------------------------------------------------------------------
// Before/after snapshots for games the manifest doesn't know
// ---------------------------------------------------------------------------

const IGNORE_PARTS: &[&str] = &[
    "Temp", "INetCookies", "Microsoft", "CEF", "cache", "Cache", "GPUCache", "ShaderCache", "D3DSCache",
    "NVIDIA", "Mesa", "vkd3d-proton", "dxvk", "Steam", "UnrealEngine", "Packages", "Google", "Mozilla",
    "Discord", "Spotify", "Comms", "ConnectedDevicesPlatform", "CrashDumps", ".openlauncher",
];

pub type Snapshot = HashMap<PathBuf, SystemTime>;

pub fn snapshot(game: &Game) -> Snapshot {
    let mut snap = HashMap::new();
    let home = user_home(game);
    #[cfg(windows)]
    let roots = [home.join("AppData"), home.join("Documents"), home.join("Saved Games")];
    #[cfg(not(windows))]
    let roots = [home, drive_c(game).join("users/Public"), drive_c(game).join("ProgramData")];
    let mut count = 0;
    for root in roots {
        let mut stack = vec![root];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else { continue };
            for e in entries.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if IGNORE_PARTS.contains(&name.as_str()) {
                    continue;
                }
                let Ok(ft) = e.file_type() else { continue };
                if ft.is_dir() && !ft.is_symlink() {
                    stack.push(e.path());
                } else if ft.is_file() {
                    if let Ok(m) = e.metadata().and_then(|m| m.modified()) {
                        snap.insert(e.path(), m);
                        count += 1;
                        if count > 60_000 {
                            return snap;
                        }
                    }
                }
            }
        }
    }
    snap
}

/// After a session: folders whose files changed become save suggestions.
pub fn learn_from_session(state: &AppState, id: &str, before: &Snapshot) {
    let Ok(game) = library::find_game(state, id) else { return };
    let after = snapshot(&game);
    let home = user_home(&game);
    let mut dirs: HashSet<String> = HashSet::new();
    for (path, modified) in &after {
        if before.get(path) == Some(modified) {
            continue;
        }
        // As tokens: users/steamuser/<path inside the user folder>.
        let Ok(rel) = path.strip_prefix(&home) else { continue };
        let parts: Vec<String> = ["users".to_string(), "steamuser".to_string()]
            .into_iter()
            .chain(rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()))
            .collect();
        if parts.iter().any(|p| p.ends_with(".log") || p == "logs" || p == "Logs" || p == "Crashes") {
            continue;
        }
        // users/steamuser/AppData/<X>/<Vendor>/<Game>, users/steamuser/Documents/My Games/<Game>, …
        let depth = match parts.get(2).map(String::as_str) {
            Some("AppData") => 6,
            Some("Documents") if parts.get(3).map(String::as_str) == Some("My Games") => 5,
            Some("Documents") | Some("Saved Games") => 4,
            _ => 4,
        };
        if parts.len() > depth {
            dirs.insert(format!("prefix:{}", parts[..depth].join("/")));
        }
    }
    if dirs.is_empty() {
        return;
    }
    {
        let mut games = state.library.lock().unwrap();
        if let Some(g) = games.iter_mut().find(|g| g.id == id) {
            for d in dirs {
                if !g.save_suggestions.contains(&d) {
                    g.save_suggestions.push(d);
                }
            }
            g.save_suggestions.truncate(12);
        }
    }
    library::save(state);
}

// ---------------------------------------------------------------------------
// Push / pull
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize, Default, Clone)]
#[serde(rename_all = "camelCase")]
struct SaveMeta {
    updated: u64,
    device_id: String,
    device_name: String,
    paths: Vec<String>,
}

/// Folder name for a game's saves in the shared folder. Steam id when known, so it's the
/// same on every machine even if the library names differ.
pub fn sync_key(game: &Game) -> String {
    match game.steam_app_id {
        Some(id) => format!("steam-{id}"),
        None => paths::sanitize_name(&game.name),
    }
}

fn token_dir(token: &str) -> PathBuf {
    let (root, rel) = token.split_once(':').unwrap_or(("prefix", token));
    PathBuf::from(root).join(rel.trim_start_matches('/'))
}

/// Make `dst` an exact copy of `src` (files compared by size and modification time).
fn mirror(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    let mut seen = HashSet::new();
    if src.is_dir() {
        for e in std::fs::read_dir(src)? {
            let e = e?;
            let name = e.file_name();
            seen.insert(name.clone());
            let (s, d) = (e.path(), dst.join(&name));
            let ft = e.file_type()?;
            if ft.is_dir() {
                mirror(&s, &d)?;
            } else if ft.is_file() {
                let sm = e.metadata()?;
                let same = d.metadata().ok().is_some_and(|dm| {
                    dm.len() == sm.len() && dm.modified().ok() == sm.modified().ok()
                });
                if !same {
                    if d.is_dir() {
                        std::fs::remove_dir_all(&d)?;
                    }
                    std::fs::copy(&s, &d)?;
                    if let Ok(m) = sm.modified() {
                        let _ = std::fs::File::options().write(true).open(&d).and_then(|f| f.set_modified(m));
                    }
                }
            }
        }
    }
    for e in std::fs::read_dir(dst)? {
        let e = e?;
        if !seen.contains(&e.file_name()) {
            let p = e.path();
            if e.file_type()?.is_dir() {
                std::fs::remove_dir_all(p)?;
            } else {
                std::fs::remove_file(p)?;
            }
        }
    }
    Ok(())
}

fn newest_mtime(path: &Path) -> u64 {
    let mut newest = 0;
    let mut stack = vec![path.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for e in entries.flatten() {
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() {
                stack.push(e.path());
            } else if let Ok(m) = e.metadata().and_then(|m| m.modified()) {
                let secs = m.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
                newest = newest.max(secs);
            }
        }
    }
    newest
}

fn backup_local(game: &Game, label: &str) -> Result<PathBuf, String> {
    let dir = backups_dir().join(sync_key(game)).join(format!("{}-{label}", paths::now_secs()));
    for token in &game.save_paths {
        if let Some(src) = resolve(game, token) {
            if src.exists() {
                mirror(&src, &dir.join(token_dir(token))).map_err(|e| format!("Backing up saves: {e}"))?;
            }
        }
    }
    // Keep the 10 newest backups per game.
    if let Ok(entries) = std::fs::read_dir(backups_dir().join(sync_key(game))) {
        let mut all: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        all.sort();
        while all.len() > 10 {
            let _ = std::fs::remove_dir_all(all.remove(0));
        }
    }
    Ok(dir)
}

fn device() -> (String, String) {
    crate::sync::my_identity()
}

/// Whether the shared folder holds saves from another machine that this one has not taken in.
/// Decided by who wrote them and whether that write is the one we last synced with, not by
/// comparing the two machines' clocks, which need not agree.
fn unseen(meta: &SaveMeta, my_id: &str, last_synced: u64) -> bool {
    meta.updated != 0 && meta.device_id != my_id && meta.updated != last_synced
}

/// After a game exits: copy its saves into the shared folder. Returns a note for the console
/// when another machine's saves were there unloaded (they are kept as a backup first).
pub fn push(state: &AppState, id: &str) -> Result<Option<String>, String> {
    let game = library::find_game(state, id)?;
    if !game.sync_saves || game.save_paths.is_empty() {
        return Ok(None);
    }
    let shared = sync_saves_dir().join(sync_key(&game));
    // Saves from another machine arrived after this session started (or too late to load):
    // this session's saves are about to replace them in the shared folder, so set them aside.
    let mut note = None;
    let before: SaveMeta = crate::store::load(&shared.join("meta.json"));
    let (my_id, _) = device();
    if unseen(&before, &my_id, game.saves_synced_at.unwrap_or(0)) {
        let kept = backups_dir().join(sync_key(&game)).join(format!("{}-not-loaded-from-{}", paths::now_secs(), paths::sanitize_name(&before.device_name)));
        for token in &before.paths {
            let from = shared.join(token_dir(token));
            if from.exists() {
                mirror(&from, &kept.join(token_dir(token))).map_err(|e| format!("Setting aside saves from {}: {e}", before.device_name))?;
            }
        }
        note = Some(format!(
            "Saves from {} arrived while this game was running and were not loaded. This session's saves are the ones now shared; {}'s are kept in {}.",
            before.device_name,
            before.device_name,
            kept.display()
        ));
    }
    for token in &game.save_paths {
        let Some(src) = resolve(&game, token) else { continue };
        if src.exists() {
            mirror(&src, &shared.join(token_dir(token))).map_err(|e| format!("Copying saves: {e}"))?;
        }
    }
    let (device_id, device_name) = device();
    let meta = SaveMeta { updated: paths::now_secs(), device_id, device_name, paths: game.save_paths.clone() };
    crate::store::save(&shared.join("meta.json"), &meta)?;
    set_synced(state, id, meta.updated);
    Ok(note)
}

fn set_synced(state: &AppState, id: &str, at: u64) {
    if let Some(g) = state.library.lock().unwrap().iter_mut().find(|g| g.id == id) {
        g.saves_synced_at = Some(at);
    }
    library::save(state);
}

/// Before a game starts: bring in newer saves from another machine. Returns a message for the console.
pub fn pull(state: &AppState, id: &str) -> Result<Option<String>, String> {
    let game = library::find_game(state, id)?;
    if !game.sync_saves || game.save_paths.is_empty() {
        return Ok(None);
    }
    let shared = sync_saves_dir().join(sync_key(&game));
    let meta: SaveMeta = crate::store::load(&shared.join("meta.json"));
    let (my_id, _) = device();
    let last = game.saves_synced_at.unwrap_or(0);
    if !unseen(&meta, &my_id, last) {
        return Ok(None);
    }
    // Local saves changed since the last sync too? Then both sides played: keep the newer
    // one, and the other is in the backup either way.
    let local_newest = game
        .save_paths
        .iter()
        .filter_map(|t| resolve(&game, t))
        .map(|p| newest_mtime(&p))
        .max()
        .unwrap_or(0);
    if local_newest > last + 5 && local_newest > meta.updated {
        let backup = backup_local(&game, "kept-local")?;
        return Ok(Some(format!(
            "Saves from {} are older than the ones on this machine; kept this machine's saves (backup: {}).",
            meta.device_name,
            backup.display()
        )));
    }
    let backup = backup_local(&game, "before-sync")?;
    for token in &meta.paths {
        let from = shared.join(token_dir(token));
        let Some(to) = resolve(&game, token) else { continue };
        if from.exists() {
            mirror(&from, &to).map_err(|e| format!("Restoring saves: {e}"))?;
        }
    }
    set_synced(state, id, meta.updated);
    Ok(Some(format!(
        "Loaded saves from {} (previous saves backed up to {}).",
        meta.device_name,
        backup.display()
    )))
}

#[tauri::command]
pub fn open_save_backups(app: AppHandle, id: String) -> Result<(), String> {
    let state = app.state::<AppState>();
    let game = library::find_game(&state, &id)?;
    let dir = backups_dir().join(sync_key(&game));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    library::open_folder(app.clone(), dir.display().to_string())
}

/// Manually push this machine's saves now.
#[tauri::command]
pub fn push_saves_now(app: AppHandle, id: String) -> Result<(), String> {
    let state = app.state::<AppState>();
    if state.running.lock().unwrap().contains_key(&id) {
        return Err("Close the game first.".into());
    }
    push(&state, &id)?;
    emit_ui(&app, "library-changed", ());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unseen_saves_are_judged_by_writer_not_by_clock() {
        let meta = |updated: u64, device: &str| SaveMeta { updated, device_id: device.into(), device_name: device.into(), paths: vec![] };
        // Nothing shared yet, or our own last write: nothing to load.
        assert!(!unseen(&meta(0, "B"), "A", 0));
        assert!(!unseen(&meta(500, "A"), "A", 500));
        assert!(!unseen(&meta(900, "A"), "A", 500));
        // Another machine wrote after our last sync.
        assert!(unseen(&meta(900, "B"), "A", 500));
        // The other machine's clock is behind ours: its write is still new to us.
        assert!(unseen(&meta(300, "B"), "A", 500));
        // Once loaded, the same write is not loaded again.
        assert!(!unseen(&meta(300, "B"), "A", 300));
    }

    #[test]
    fn maps_manifest_paths() {
        assert_eq!(
            manifest_to_token("<home>/AppData/LocalLow/Ved/Megabonk/Saves/CloudDir/<storeUserId>/*.json").as_deref(),
            Some("prefix:users/steamuser/AppData/LocalLow/Ved/Megabonk/Saves/CloudDir")
        );
        assert_eq!(
            manifest_to_token("<winDocuments>/Saved Games/Hades").as_deref(),
            Some("prefix:users/steamuser/Documents/Saved Games/Hades")
        );
        assert_eq!(manifest_to_token("<base>/save").as_deref(), Some("game:save"));
        assert_eq!(manifest_to_token("<home>/*.sav"), None);
        assert_eq!(manifest_to_token("<root>/userdata/x"), None);
    }

    #[test]
    fn dedupes_nested() {
        assert_eq!(dedupe(vec!["prefix:a/b/c/d".into(), "prefix:a/b/c/d/e".into()]), vec!["prefix:a/b/c/d".to_string()]);
    }
}

#[cfg(test)]
mod manifest_check {
    /// `MANIFEST=/path/manifest.yaml cargo test --release manifest_check -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn parses_real_manifest() {
        let path = std::env::var("MANIFEST").expect("set MANIFEST");
        let yaml = std::fs::read_to_string(path).unwrap();
        let start = std::time::Instant::now();
        let index = super::build_index(&yaml).unwrap();
        println!("{} steam ids, {} names in {:?}", index.by_steam.len(), index.by_name.len(), start.elapsed());
        for id in [3405340u64, 1030300, 1145360] {
            let tokens: Vec<_> = index.by_steam.get(&id).unwrap().iter().filter_map(|r| super::manifest_to_token(r)).collect();
            println!("{id}: {:?}", super::dedupe(tokens));
        }
    }
}
