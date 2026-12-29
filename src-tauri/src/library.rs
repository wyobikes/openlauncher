//! The game library: storing games, finding executables, launching and stopping them.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use tauri::{AppHandle, Manager, State};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

use crate::settings::{Runner, Settings};
use crate::{AppState, paths, proton, store};

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Game {
    pub id: String,
    pub name: String,
    /// Folder the game lives in (deleted with "remove files").
    pub install_dir: PathBuf,
    pub executable: PathBuf,
    /// compatdata folder for this game (STEAM_COMPAT_DATA_PATH). The Wine prefix is `<prefix>/pfx`.
    pub prefix: PathBuf,
    /// Proton build folder; None = use the default from settings.
    #[serde(default)]
    pub proton: Option<String>,
    /// None = use the default runner from settings.
    #[serde(default)]
    pub runner: Option<Runner>,
    /// Steam-style launch options, e.g. `PROTON_LOG=1 mangohud %command% -dx11`.
    #[serde(default)]
    pub launch_options: String,
    /// umu GAMEID, used by umu-protonfixes to apply per-game fixes. Empty = "0".
    #[serde(default)]
    pub umu_id: String,
    #[serde(default)]
    pub play_time_secs: u64,
    #[serde(default)]
    pub last_played: Option<u64>,
    #[serde(default)]
    pub added: u64,
    /// Steam app id once the game has been identified.
    #[serde(default)]
    pub steam_app_id: Option<u64>,
    #[serde(default)]
    pub art: Option<GameArt>,
    /// Run with PROTON_LOG=1 (detailed Wine/Proton log in ~/.openlauncher/logs).
    #[serde(default)]
    pub debug_log: bool,
    /// Save folders as `prefix:<path in drive_c>` or `game:<path in game folder>`.
    #[serde(default)]
    pub save_paths: Vec<String>,
    /// Sync those folders between paired machines.
    #[serde(default)]
    pub sync_saves: bool,
    /// When this machine last pushed or pulled the saves.
    #[serde(default)]
    pub saves_synced_at: Option<u64>,
    /// Folders that changed while playing (for games the save manifest doesn't know).
    #[serde(default)]
    pub save_suggestions: Vec<String>,
    /// Description and details from the game's Steam store page.
    #[serde(default)]
    pub info: Option<GameInfo>,
}

/// What the game page's About tab shows. Fetched from the Steam store, kept locally.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct GameInfo {
    pub description: String,
    pub developers: Vec<String>,
    pub release_date: String,
    pub genres: Vec<String>,
}

/// Local copies of Steam artwork.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct GameArt {
    /// 600x900 library cover.
    pub portrait: Option<String>,
    /// Wide banner for the game page.
    pub hero: Option<String>,
    pub header: Option<String>,
    pub logo: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Running {
    pub pid: i32,
    pub proton_dir: PathBuf,
    pub prefix: PathBuf,
}

pub fn save(state: &AppState) {
    let games = state.library.lock().unwrap().clone();
    if let Err(e) = store::save(&paths::library_file(), &games) {
        eprintln!("Failed to save library: {e}");
    }
    crate::sync::notify_library_changed(state);
}

#[tauri::command]
pub fn list_games(state: State<'_, AppState>) -> Vec<Game> {
    state.library.lock().unwrap().clone()
}

#[tauri::command]
pub fn running_games(state: State<'_, AppState>) -> Vec<String> {
    state.running.lock().unwrap().keys().cloned().collect()
}

pub fn create_game(
    state: &AppState,
    name: String,
    executable: PathBuf,
    install_dir: Option<PathBuf>,
) -> Result<Game, String> {
    if !executable.is_file() {
        return Err(format!("{} is not a file", executable.display()));
    }
    let id = uuid::Uuid::new_v4().to_string();
    let install_dir = install_dir
        .or_else(|| executable.parent().map(Path::to_path_buf))
        .unwrap_or_default();
    let name = if name.trim().is_empty() {
        executable
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Game".into())
    } else {
        name.trim().to_string()
    };
    let prefix = paths::prefixes().join(&id);
    #[cfg(unix)]
    std::fs::create_dir_all(&prefix).map_err(|e| format!("Can't create prefix: {e}"))?;
    let game = Game {
        id,
        name,
        install_dir,
        executable,
        prefix,
        proton: None,
        runner: None,
        launch_options: String::new(),
        umu_id: String::new(),
        play_time_secs: 0,
        last_played: None,
        added: paths::now_secs(),
        steam_app_id: None,
        art: None,
        debug_log: false,
        save_paths: vec![],
        sync_saves: false,
        saves_synced_at: None,
        save_suggestions: vec![],
            info: None,
    };
    state.library.lock().unwrap().push(game.clone());
    save(state);
    refresh_prefix_links(state);
    Ok(game)
}

#[tauri::command]
pub fn add_game(
    state: State<'_, AppState>,
    name: String,
    executable: String,
    install_dir: Option<String>,
) -> Result<Game, String> {
    create_game(
        &state,
        name,
        PathBuf::from(executable),
        install_dir.map(PathBuf::from),
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameUpdate {
    id: String,
    name: String,
    executable: String,
    proton: Option<String>,
    runner: Option<Runner>,
    launch_options: String,
    umu_id: String,
    #[serde(default)]
    debug_log: bool,
}

#[tauri::command]
pub fn update_game(state: State<'_, AppState>, update: GameUpdate) -> Result<Game, String> {
    let executable = PathBuf::from(&update.executable);
    if !executable.is_file() {
        return Err(format!("{} is not a file", executable.display()));
    }
    let game = {
        let mut games = state.library.lock().unwrap();
        let game = games
            .iter_mut()
            .find(|g| g.id == update.id)
            .ok_or("Game not found")?;
        game.name = update.name.trim().to_string();
        game.executable = executable;
        game.proton = update.proton.filter(|p| !p.is_empty());
        game.runner = update.runner;
        game.launch_options = update.launch_options;
        game.umu_id = update.umu_id.trim().to_string();
        game.debug_log = update.debug_log;
        game.clone()
    };
    save(&state);
    refresh_prefix_links(&state);
    find_game(&state, &game.id)
}

// ---------------------------------------------------------------------------------------------
// Prefix folders
//
// A game's prefix lives in `~/.openlauncher/prefixes/<game id>`: a name that never changes, so
// renaming a game moves nothing on disk. For people there is `prefixes/by-name/<Game Name>`, a
// symbolic link to each prefix, kept current by `refresh_prefix_links`.

/// The folder inside the prefixes folder that holds the name links.
#[cfg(unix)]
const PREFIX_LINKS: &str = "by-name";

/// Whether `path` sits directly inside `dir` (a prefix the launcher made, not one elsewhere).
fn is_child_of(path: &Path, dir: &Path) -> bool {
    let Some(parent) = path.parent() else { return false };
    parent == dir || matches!((parent.canonicalize(), dir.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

/// Move a launcher-owned prefix to its ID-named folder and repoint the paths stored with the
/// game. Returns whether anything changed. Prefixes outside the prefixes folder are left alone.
fn adopt_prefix_dir(game: &mut Game, prefixes: &Path) -> Result<bool, String> {
    let target = prefixes.join(&game.id);
    if game.prefix == target || !is_child_of(&game.prefix, prefixes) || game.prefix.is_symlink() {
        return Ok(false);
    }
    let old = game.prefix.clone();
    if old.is_dir() {
        // An empty folder in the way (a prefix made but never used) may go; anything else stays.
        if target.exists() && std::fs::remove_dir(&target).is_err() {
            return Err(format!("{} already exists", target.display()));
        }
        std::fs::rename(&old, &target).map_err(|e| format!("Moving {} to {}: {e}", old.display(), target.display()))?;
    }
    // A game installed by a setup program lives inside its prefix: its paths move with it.
    for path in [&mut game.executable, &mut game.install_dir] {
        if let Ok(rest) = path.strip_prefix(&old) {
            *path = target.join(rest);
        }
    }
    game.prefix = target;
    Ok(true)
}

/// The links `by-name` should hold: link name to target. Two games with one name get
/// "Name" and "Name (2)", the older game first.
#[cfg(unix)]
fn wanted_prefix_links(games: &[Game], prefixes: &Path) -> std::collections::BTreeMap<String, PathBuf> {
    let mut ordered: Vec<&Game> = games.iter().filter(|g| g.prefix.is_dir()).collect();
    ordered.sort_by(|a, b| (a.added, &a.id).cmp(&(b.added, &b.id)));
    let mut links = std::collections::BTreeMap::new();
    for game in ordered {
        let base = paths::sanitize_name(&game.name);
        let name = std::iter::once(base.clone())
            .chain((2..).map(|i| format!("{base} ({i})")))
            .find(|n| !links.contains_key(n))
            .expect("unbounded range");
        // Relative for our own prefixes, so the links survive the data folder being moved.
        let target = match game.prefix.file_name() {
            Some(folder) if is_child_of(&game.prefix, prefixes) => Path::new("..").join(folder),
            _ => game.prefix.clone(),
        };
        links.insert(name, target);
    }
    links
}

/// Make `dir` hold exactly the wanted links. Only symbolic links are ever removed or replaced:
/// a real file or folder someone put there is left alone.
#[cfg(unix)]
fn sync_prefix_links(dir: &Path, wanted: &std::collections::BTreeMap<String, PathBuf>) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    for entry in std::fs::read_dir(dir)?.flatten() {
        let path = entry.path();
        if !path.is_symlink() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if wanted.get(&name) != std::fs::read_link(&path).ok().as_ref() {
            std::fs::remove_file(&path)?;
        }
    }
    for (name, target) in wanted {
        let link = dir.join(name);
        if std::fs::symlink_metadata(&link).is_err() {
            std::os::unix::fs::symlink(target, &link)?;
        }
    }
    Ok(())
}

/// Bring `prefixes/by-name` up to date with the library. Linux only: Windows has no prefixes.
pub fn refresh_prefix_links(state: &AppState) {
    #[cfg(unix)]
    {
        let prefixes = paths::prefixes();
        let wanted = wanted_prefix_links(&state.library.lock().unwrap(), &prefixes);
        if let Err(e) = sync_prefix_links(&prefixes.join(PREFIX_LINKS), &wanted) {
            paths::applog(&format!("prefix links: {e}"));
        }
    }
    #[cfg(not(unix))]
    let _ = state;
}

/// Move one game's prefix to its ID-named folder (see `adopt_prefix_dir`). Skipped while the
/// game runs; the next start of the launcher catches up.
pub fn adopt_prefix(state: &AppState, id: &str) -> Result<(), String> {
    if state.running.lock().unwrap().contains_key(id) {
        return Err("Game is running".into());
    }
    let changed = {
        let mut games = state.library.lock().unwrap();
        let game = games.iter_mut().find(|g| g.id == id).ok_or("Game not found")?;
        adopt_prefix_dir(game, &paths::prefixes())?
    };
    if changed {
        save(state);
    }
    Ok(())
}

/// At startup: prefixes that are still named after their game (how the launcher used to keep
/// them) move to their ID-named folders, and the name links are rebuilt.
pub fn settle_prefixes(state: &AppState) {
    let ids: Vec<String> = state.library.lock().unwrap().iter().map(|g| g.id.clone()).collect();
    for id in ids {
        if let Err(e) = adopt_prefix(state, &id) {
            paths::applog(&format!("prefix of game {id} not moved to its ID folder: {e}"));
        }
    }
    refresh_prefix_links(state);
}

#[tauri::command]
pub fn remove_game(
    state: State<'_, AppState>,
    id: String,
    delete_files: bool,
    delete_prefix: bool,
) -> Result<(), String> {
    if state.running.lock().unwrap().contains_key(&id) {
        return Err("Stop the game before removing it.".into());
    }
    let game = state
        .library
        .lock()
        .unwrap()
        .iter()
        .find(|g| g.id == id)
        .cloned()
        .ok_or("Game not found")?;
    let library_path = state.settings.lock().unwrap().library_path.clone();

    // Safety: only delete folders the launcher owns.
    if delete_files
        && game.install_dir.exists()
        && !paths::is_inside(&game.install_dir, &library_path)
    {
        return Err(format!(
            "Not deleting {} because it isn't inside your library folder ({}). Remove it yourself, or untick \"delete game files\".",
            game.install_dir.display(),
            library_path.display()
        ));
    }
    if delete_files && game.install_dir.exists() {
        std::fs::remove_dir_all(&game.install_dir)
            .map_err(|e| format!("Deleting game files: {e}"))?;
    }
    if delete_prefix && paths::is_inside(&game.prefix, &paths::prefixes()) {
        std::fs::remove_dir_all(&game.prefix).map_err(|e| format!("Deleting prefix: {e}"))?;
    }
    state.library.lock().unwrap().retain(|g| g.id != id);
    save(&state);
    refresh_prefix_links(&state);
    Ok(())
}

// ---------------------------------------------------------------------------
// Executable discovery
// ---------------------------------------------------------------------------

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ExeCandidate {
    pub path: String,
    pub name: String,
    pub size: u64,
    pub installer: bool,
    score: i64,
}

const SKIP_DIRS: &[&str] = &[
    "windows",
    "_commonredist",
    "commonredist",
    "redist",
    "__redist",
    "redistributables",
    "directx",
    "dotnet",
    "vcredist",
    "support",
    "internet explorer",
    "windows nt",
    "windows media player",
    "common files",
    "microsoft.net",
    "programdata",
];

const JUNK_WORDS: &[&str] = &[
    "unins",
    "uninstall",
    "redist",
    "vcredist",
    "vc_redist",
    "dxsetup",
    "dxwebsetup",
    "directx",
    "dotnet",
    "ndp",
    "crash",
    "report",
    "helper",
    "update",
    "updater",
    "physx",
    "ue4prereq",
    "ueprereq",
    "prereq",
    "easyanticheat",
    "eac",
    "battleye",
    "be_service",
    "cefprocess",
    "quicksfv",
    "7z",
    "unrar",
    "winrar",
    "notification",
    "overlay",
    "touchup",
    "dxsdk",
];

fn looks_like_installer(lower_stem: &str) -> bool {
    ["setup", "install", "installer"]
        .iter()
        .any(|w| lower_stem.contains(w))
        && !lower_stem.contains("unins")
}

fn score_exe(path: &Path, root: &Path, size: u64) -> (i64, bool) {
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let installer = looks_like_installer(&stem);
    let mut score: i64 = (size / (1024 * 1024)).min(200) as i64; // bigger is usually the game

    if JUNK_WORDS.iter().any(|w| stem.contains(w)) {
        score -= 300;
    }
    if installer {
        score -= 50;
    }
    if stem.contains("launcher") {
        score -= 20;
    }
    if stem.ends_with("-win64-shipping") || stem.ends_with("_x64") || stem.ends_with("64") {
        score += 30;
    }
    let root_name = root
        .file_name()
        .map(|s| {
            s.to_string_lossy()
                .to_lowercase()
                .replace([' ', '-', '_'], "")
        })
        .unwrap_or_default();
    let compact_stem = stem.replace([' ', '-', '_'], "");
    if !root_name.is_empty()
        && (root_name.contains(&compact_stem) || compact_stem.contains(&root_name))
    {
        score += 60;
    }
    let depth = path
        .strip_prefix(root)
        .map(|p| p.components().count())
        .unwrap_or(10) as i64;
    score -= depth * 4;
    (score, installer)
}

/// Recursively look for `.exe` files under `root`, best guesses first.
pub fn find_executables(root: &Path) -> Vec<ExeCandidate> {
    let mut found = Vec::new();
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    let mut visited = 0usize;
    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            visited += 1;
            if visited > 50_000 {
                break;
            }
            let path = entry.path();
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            let lower = entry.file_name().to_string_lossy().to_lowercase();
            if file_type.is_dir() {
                if depth < 8 && !SKIP_DIRS.contains(&lower.as_str()) {
                    stack.push((path, depth + 1));
                }
            } else if file_type.is_file() && lower.ends_with(".exe") {
                let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
                let (score, installer) = score_exe(&path, root, size);
                found.push(ExeCandidate {
                    name: entry.file_name().to_string_lossy().into_owned(),
                    path: path.display().to_string(),
                    size,
                    installer,
                    score,
                });
            }
        }
    }
    found.sort_by(|a, b| b.score.cmp(&a.score).then(a.path.cmp(&b.path)));
    found.truncate(100);
    found
}

#[tauri::command]
pub async fn scan_executables(dir: String) -> Vec<ExeCandidate> {
    tauri::async_runtime::spawn_blocking(move || find_executables(Path::new(&dir)))
        .await
        .unwrap_or_default()
}

/// Executables in a game's folder plus anything installed into its prefix's drive_c
/// (for games that came with an installer).
#[tauri::command]
pub async fn game_executables(
    state: State<'_, AppState>,
    id: String,
) -> Result<Vec<ExeCandidate>, String> {
    let game = find_game(&state, &id)?;
    Ok(tauri::async_runtime::spawn_blocking(move || {
        let mut all = find_executables(&game.install_dir);
        let drive_c = game.prefix.join("pfx").join("drive_c");
        if drive_c.is_dir() {
            all.extend(find_executables(&drive_c));
        }
        all.sort_by(|a, b| b.score.cmp(&a.score));
        all.dedup_by(|a, b| a.path == b.path);
        all
    })
    .await
    .unwrap_or_default())
}

pub fn find_game(state: &AppState, id: &str) -> Result<Game, String> {
    state
        .library
        .lock()
        .unwrap()
        .iter()
        .find(|g| g.id == id)
        .cloned()
        .ok_or_else(|| "Game not found".to_string())
}

// ---------------------------------------------------------------------------
// Launching
// ---------------------------------------------------------------------------

#[cfg(unix)]
fn resolve_proton(game: &Game, settings: &Settings) -> Result<PathBuf, String> {
    let valid = |p: &String| {
        let path = PathBuf::from(p);
        path.join("proton").is_file().then_some(path)
    };
    if let Some(path) = game.proton.as_ref().and_then(valid) {
        return Ok(path);
    }
    if let Some(path) = settings.default_proton.as_ref().and_then(valid) {
        return Ok(path);
    }
    proton::list_installed()
        .into_iter()
        .next()
        .map(|p| PathBuf::from(p.path))
        .ok_or_else(|| "No Proton version installed. Download one on the Proton page.".into())
}

/// Case-insensitive replacement of every `%command%`.
fn replace_command_token(options: &str, replacement: &str) -> String {
    let token = "%command%";
    let lower = options.to_lowercase();
    let mut out = String::new();
    let mut last = 0;
    for (idx, _) in lower.match_indices(token) {
        out.push_str(&options[last..idx]);
        out.push_str(replacement);
        last = idx + token.len();
    }
    out.push_str(&options[last..]);
    out
}

/// Split a command line into words, honouring "double" and 'single' quotes.
#[cfg_attr(unix, allow(dead_code))]
fn split_words(s: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut has = false;
    for c in s.chars() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), c) => cur.push(c),
            (None, '"' | '\'') => {
                quote = Some(c);
                has = true;
            }
            (None, c) if c.is_whitespace() => {
                if has || !cur.is_empty() {
                    words.push(std::mem::take(&mut cur));
                    has = false;
                }
            }
            (None, c) => cur.push(c),
        }
    }
    if has || !cur.is_empty() {
        words.push(cur);
    }
    words
}

/// Windows: run the game directly. Launch options follow the same Steam rules: with
/// `%command%`, `NAME=value` words before it become environment variables, other words
/// before it are a wrapper program, and words after it go to the game.
#[cfg(windows)]
fn build_command_windows(exe: &Path, launch_options: &str) -> (Command, String) {
    let options = launch_options.trim();
    let (before, after) = match options.to_lowercase().find("%command%") {
        Some(i) => (&options[..i], &options[i + "%command%".len()..]),
        None => ("", options),
    };
    let mut env = Vec::new();
    let mut wrapper = Vec::new();
    for word in split_words(before) {
        match word.split_once('=') {
            Some((k, v)) if wrapper.is_empty() && !k.is_empty() && !k.contains(['\\', '/']) => {
                env.push((k.to_string(), v.to_string()))
            }
            _ => wrapper.push(word),
        }
    }
    let mut argv = wrapper;
    argv.push(exe.display().to_string());
    argv.extend(split_words(after));
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..]);
    paths::host_env(&mut cmd);
    cmd.envs(env.iter().cloned());
    if let Some(dir) = exe.parent() {
        cmd.current_dir(dir);
    }
    let env_line = env.iter().map(|(k, v)| format!("{k}={v} ")).collect::<String>();
    (cmd, format!("{env_line}{}", argv.join(" ")))
}

/// Build the process to run. Launch options follow Steam's rules:
/// - with `%command%`: the options are a shell line and `%command%` becomes the real command,
///   e.g. `PROTON_LOG=1 gamemoderun %command% -windowed`
/// - without `%command%`: the options are extra arguments for the game.
#[cfg(unix)]
fn build_command(
    game: &Game,
    exe: &Path,
    proton_dir: &Path,
    runner: Runner,
    launch_options: &str,
    wrapper: Option<Vec<String>>,
) -> (Command, String) {
    let (mut argv, mut env): (Vec<String>, Vec<(String, String)>) = match runner {
        Runner::Umu => {
            let umu = paths::which_prefer_system("umu-run").unwrap_or_else(|| "umu-run".into());
            (
                vec![umu.display().to_string(), exe.display().to_string()],
                vec![
                    (
                        "WINEPREFIX".into(),
                        game.prefix.join("pfx").display().to_string(),
                    ),
                    ("PROTONPATH".into(), proton_dir.display().to_string()),
                    (
                        "GAMEID".into(),
                        if game.umu_id.is_empty() {
                            "0".into()
                        } else {
                            game.umu_id.clone()
                        },
                    ),
                ],
            )
        }
        Runner::Proton => {
            let steam = dirs::data_dir()
                .map(|d| d.join("Steam"))
                .filter(|d| d.is_dir());
            let install_path = exe
                .parent()
                .map(|p| p.display().to_string())
                .unwrap_or_default();
            (
                vec![
                    proton_dir.join("proton").display().to_string(),
                    "waitforexitandrun".into(),
                    exe.display().to_string(),
                ],
                vec![
                    (
                        "STEAM_COMPAT_DATA_PATH".into(),
                        game.prefix.display().to_string(),
                    ),
                    (
                        "WINEPREFIX".into(),
                        game.prefix.join("pfx").display().to_string(),
                    ),
                    (
                        "STEAM_COMPAT_CLIENT_INSTALL_PATH".into(),
                        steam.map(|s| s.display().to_string()).unwrap_or_default(),
                    ),
                    ("STEAM_COMPAT_APP_ID".into(), "0".into()),
                    ("SteamAppId".into(), "0".into()),
                    ("STEAM_COMPAT_INSTALL_PATH".into(), install_path),
                    (
                        "STEAM_COMPAT_SHADER_PATH".into(),
                        game.prefix.join("shadercache").display().to_string(),
                    ),
                    (
                        "STEAM_COMPAT_TOOL_PATHS".into(),
                        proton_dir.display().to_string(),
                    ),
                ],
            )
        }
    };

    // The in-game overlay runs the game inside gamescope (see overlay_linux.rs).
    if let Some(mut prefix) = wrapper {
        prefix.append(&mut argv);
        argv = prefix;
    }

    if game.debug_log {
        env.push(("PROTON_LOG".into(), "1".into()));
        env.push(("PROTON_LOG_DIR".into(), paths::logs().join("proton").display().to_string()));
        let _ = std::fs::create_dir_all(paths::logs().join("proton"));
    }

    let options = launch_options.trim();
    let (mut cmd, shown) = if options.is_empty() {
        let mut cmd = Command::new(&argv[0]);
        cmd.args(&argv[1..]);
        (cmd, argv.join(" "))
    } else {
        let has_token = options.to_lowercase().contains("%command%");
        let (script, shown) = if has_token {
            (
                replace_command_token(options, "\"$@\""),
                replace_command_token(options, &argv.join(" ")),
            )
        } else {
            (
                format!("\"$@\" {options}"),
                format!("{} {options}", argv.join(" ")),
            )
        };
        let mut cmd = Command::new("bash");
        cmd.arg("-c").arg(&script).arg("open-launcher").args(&argv);
        (cmd, shown)
    };

    let env_line = env
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join(" ");
    paths::host_env(&mut cmd);
    cmd.envs(env);
    if let Some(dir) = exe.parent() {
        cmd.current_dir(dir);
    }
    (cmd, format!("{env_line} {shown}"))
}

#[tauri::command]
pub async fn launch_game(app: AppHandle, id: String) -> Result<(), String> {
    launch(&app, &id, None, true).await
}

/// Run some other exe (usually a setup.exe) inside the game's prefix.
/// Launch options aren't applied and play time isn't counted.
#[tauri::command]
pub async fn run_in_prefix(app: AppHandle, id: String, executable: String) -> Result<(), String> {
    launch(&app, &id, Some(PathBuf::from(executable)), false).await
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct GameStatus {
    id: String,
    running: bool,
    exit_code: Option<i32>,
}

#[derive(Serialize, Clone)]
struct GameLogLine {
    id: String,
    line: String,
}

async fn launch(
    app: &AppHandle,
    id: &str,
    exe_override: Option<PathBuf>,
    track: bool,
) -> Result<(), String> {
    let state = app.state::<AppState>();
    let game = find_game(&state, id)?;
    let settings = state.settings.lock().unwrap().clone();
    if state.running.lock().unwrap().contains_key(id) {
        return Err("This game is already running.".into());
    }

    let exe = exe_override.unwrap_or_else(|| game.executable.clone());
    if !exe.is_file() {
        return Err(format!("{} doesn't exist", exe.display()));
    }
    let options = if track {
        if game.launch_options.trim().is_empty() {
            settings.default_launch_options.clone()
        } else {
            game.launch_options.clone()
        }
    } else {
        String::new()
    };

    #[cfg(unix)]
    let (mut cmd, shown, runner_line, proton_dir) = {
        let proton_dir = resolve_proton(&game, &settings)?;
        let mut runner = game.runner.unwrap_or(settings.default_runner);
        if runner == Runner::Umu && paths::which_prefer_system("umu-run").is_none() {
            runner = Runner::Proton;
        }
        std::fs::create_dir_all(&game.prefix).map_err(|e| e.to_string())?;
        // Installers and other tools must not get the game's umu/protonfixes id: those fixes
        // are written for the game's own exe and can break a setup program.
        let stem = exe
            .file_stem()
            .map(|s| s.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        let mut game_for_cmd = game.clone();
        if !track || looks_like_installer(&stem) {
            game_for_cmd.umu_id = "0".into();
        }
        let wrapper = if track { crate::overlay::launch_wrapper(app) } else { None };
        let (mut cmd, shown) = build_command(&game_for_cmd, &exe, &proton_dir, runner, &options, wrapper);
        cmd.process_group(0);
        let line = format!("runner: {runner:?}\n[open-launcher] proton: {}", proton_dir.display());
        (cmd, shown, line, proton_dir)
    };
    #[cfg(windows)]
    let (mut cmd, shown, runner_line, proton_dir) = {
        // Windows has no launch options in its interface, so none are applied: options stored
        // for a game (by an earlier version, or by the same library used from Linux) must not
        // act where they cannot be seen or changed.
        let _ = (&settings, &options);
        let (mut cmd, shown) = build_command_windows(&exe, "");
        // New process group so Stop can end the game and anything it started.
        cmd.creation_flags(0x0000_0200);
        (cmd, shown, "runner: native Windows".to_string(), PathBuf::new())
    };
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let log_path = paths::logs().join(format!("{id}.log"));
    let mut log_file = tokio::fs::File::create(&log_path)
        .await
        .map_err(|e| format!("Can't create log: {e}"))?;
    // Bring in newer saves from another machine, and remember the prefix's state for
    // games whose save folder isn't known yet.
    let mut save_note = String::new();
    let mut before_snapshot = None;
    if track {
        // Saves another PC just pushed take a moment to arrive; loading has to wait for them.
        if game.sync_saves && !game.save_paths.is_empty() {
            if let Some(waited) = crate::sync::settle_saves(&state, std::time::Duration::from_secs(15)).await {
                save_note.push_str(&format!("[open-launcher] {waited}\n"));
            }
        }
        match crate::saves::pull(&state, id) {
            Ok(Some(msg)) => save_note.push_str(&format!("[open-launcher] {msg}\n")),
            Ok(None) => {}
            Err(e) => save_note.push_str(&format!("[open-launcher] save sync: {e}\n")),
        }
        if game.save_paths.is_empty() {
            let g = game.clone();
            before_snapshot = tauri::async_runtime::spawn_blocking(move || crate::saves::snapshot(&g)).await.ok();
        }
    }
    let header = format!("[open-launcher] {runner_line}\n[open-launcher] $ {shown}\n{save_note}\n");
    let _ = log_file.write_all(header.as_bytes()).await;
    crate::emit_ui(
        &app,
        "game-log",
        GameLogLine {
            id: id.into(),
            line: header,
        },
    );

    let mut child = cmd.spawn().map_err(|e| format!("Failed to start: {e}"))?;
    let pid = child
        .id()
        .map(|p| p as i32)
        .ok_or("Process exited immediately")?;
    state.running.lock().unwrap().insert(
        id.to_string(),
        Running {
            pid,
            proton_dir: proton_dir.clone(),
            prefix: game.prefix.clone(),
        },
    );
    if track {
        if let Some(g) = state
            .library
            .lock()
            .unwrap()
            .iter_mut()
            .find(|g| g.id == id)
        {
            g.last_played = Some(paths::now_secs());
        }
        save(&state);
        crate::overlay::game_started(app, id, &game.name, pid as u32);
    }
    crate::emit_ui(
        &app,
        "game-status",
        GameStatus {
            id: id.into(),
            running: true,
            exit_code: None,
        },
    );

    let log = Arc::new(tokio::sync::Mutex::new(log_file));
    let mut readers = Vec::new();
    if let Some(out) = child.stdout.take() {
        readers.push(spawn_log_reader(
            app.clone(),
            id.to_string(),
            log.clone(),
            out,
        ));
    }
    if let Some(err) = child.stderr.take() {
        readers.push(spawn_log_reader(
            app.clone(),
            id.to_string(),
            log.clone(),
            err,
        ));
    }

    let app = app.clone();
    let id = id.to_string();
    tauri::async_runtime::spawn(async move {
        let started = std::time::Instant::now();
        let started_at = std::time::SystemTime::now();
        let status = child.wait().await;
        for reader in readers {
            let _ = reader.await;
        }
        let elapsed = started.elapsed().as_secs();
        let state = app.state::<AppState>();
        state.running.lock().unwrap().remove(&id);
        crate::overlay::game_exited(&app, &id);
        if track {
            if let Some(g) = state
                .library
                .lock()
                .unwrap()
                .iter_mut()
                .find(|g| g.id == id)
            {
                g.play_time_secs += elapsed;
            }
            save(&state);
        }
        let exit_code = status.ok().and_then(|s| s.code());
        let mut line = format!("\n[open-launcher] exited with code {exit_code:?} after {elapsed}s\n");
        if track {
            if let Some(before) = before_snapshot {
                let app2 = app.clone();
                let id2 = id.clone();
                let _ = tauri::async_runtime::spawn_blocking(move || {
                    crate::saves::learn_from_session(&app2.state::<AppState>(), &id2, &before)
                })
                .await;
            }
            match crate::saves::push(&state, &id) {
                Ok(note) if find_game(&state, &id).is_ok_and(|g| g.sync_saves) => {
                    line.push_str("[open-launcher] saves copied to the sync folder\n");
                    if let Some(note) = note {
                        line.push_str(&format!("[open-launcher] {note}\n"));
                    }
                    // Send them on now instead of after Syncthing's watcher delay.
                    crate::sync::scan_saves(&state).await;
                }
                Ok(_) => {}
                Err(e) => line.push_str(&format!("[open-launcher] save sync: {e}\n")),
            }
        }
        if let Some(proton_log) = newest_proton_log(started_at) {
            line.push_str(&format!("[open-launcher] detailed Proton log: {}\n", proton_log.display()));
        }
        let _ = log.lock().await.write_all(line.as_bytes()).await;
        crate::emit_ui(
            &app,
            "game-log",
            GameLogLine {
                id: id.clone(),
                line,
            },
        );
        crate::emit_ui(
            &app,
            "game-status",
            GameStatus {
                id,
                running: false,
                exit_code,
            },
        );
    });
    Ok(())
}

fn spawn_log_reader<R: tokio::io::AsyncRead + Unpin + Send + 'static>(
    app: AppHandle,
    id: String,
    log: Arc<tokio::sync::Mutex<tokio::fs::File>>,
    stream: R,
) -> tauri::async_runtime::JoinHandle<()> {
    tauri::async_runtime::spawn(async move {
        let mut lines = BufReader::new(stream).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let line = format!("{line}\n");
            let _ = log.lock().await.write_all(line.as_bytes()).await;
            crate::emit_ui(
                &app,
                "game-log",
                GameLogLine {
                    id: id.clone(),
                    line,
                },
            );
        }
    })
}

#[tauri::command]
pub async fn stop_game(app: AppHandle, id: String) -> Result<(), String> {
    let state = app.state::<AppState>();
    let running = state
        .running
        .lock()
        .unwrap()
        .get(&id)
        .cloned()
        .ok_or("Game isn't running")?;

    #[cfg(windows)]
    {
        // End the game and everything it started.
        let _ = Command::new("taskkill")
            .args(["/PID", &running.pid.to_string(), "/T", "/F"])
            .creation_flags(0x0800_0000) // no console window
            .status()
            .await;
        return Ok(());
    }

    // Ask Wine to shut the prefix down, then terminate the process group.
    #[cfg(unix)]
    for rel in ["files/bin/wineserver", "dist/bin/wineserver"] {
        let wineserver = running.proton_dir.join(rel);
        if wineserver.is_file() {
            let _ = paths::host_env(&mut Command::new(wineserver))
                .env("WINEPREFIX", running.prefix.join("pfx"))
                .arg("-k")
                .status()
                .await;
            break;
        }
    }
    #[cfg(unix)]
    unsafe {
        libc::killpg(running.pid, libc::SIGTERM);
    }
    let app = app.clone();
    #[cfg(unix)]
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(6)).await;
        let state = app.state::<AppState>();
        let still_running = state
            .running
            .lock()
            .unwrap()
            .get(&id)
            .is_some_and(|r| r.pid == running.pid);
        if still_running {
            unsafe {
                libc::killpg(running.pid, libc::SIGKILL);
            }
        }
    });
    #[allow(unreachable_code)]
    Ok(())
}

#[tauri::command]
pub fn game_log(id: String) -> String {
    let path = paths::logs().join(format!("{id}.log"));
    let Ok(bytes) = std::fs::read(path) else {
        return String::new();
    };
    const MAX: usize = 256 * 1024;
    let start = bytes.len().saturating_sub(MAX);
    String::from_utf8_lossy(&bytes[start..]).into_owned()
}

/// Open a folder in the file manager. Only directories, so this can't be used to run anything.
#[tauri::command]
pub fn open_folder(app: AppHandle, path: String) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    let path = PathBuf::from(path);
    if !path.is_dir() {
        return Err(format!("{} isn't a folder", path.display()));
    }
    app.opener()
        .open_path(path.display().to_string(), None::<&str>)
        .map_err(|e| e.to_string())
}

/// The PROTON_LOG file written during this run, if debug logging was on.
fn newest_proton_log(since: std::time::SystemTime) -> Option<PathBuf> {
    std::fs::read_dir(paths::logs().join("proton"))
        .ok()?
        .flatten()
        .filter_map(|e| {
            let modified = e.metadata().ok()?.modified().ok()?;
            (modified >= since).then(|| (modified, e.path()))
        })
        .max_by_key(|(m, _)| *m)
        .map(|(_, p)| p)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn game(id: &str, name: &str, prefix: PathBuf, added: u64) -> Game {
        Game {
            id: id.into(),
            name: name.into(),
            install_dir: PathBuf::from("/games").join(name),
            executable: PathBuf::from("/games").join(name).join("game.exe"),
            prefix,
            proton: None,
            runner: None,
            launch_options: String::new(),
            umu_id: String::new(),
            play_time_secs: 0,
            last_played: None,
            added,
            steam_app_id: None,
            art: None,
            debug_log: false,
            save_paths: vec![],
            sync_saves: false,
            saves_synced_at: None,
            save_suggestions: vec![],
            info: None,
        }
    }

    fn scratch() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ol-prefixes-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn name_named_prefixes_move_to_their_id() {
        let prefixes = scratch();
        // A prefix named after the game, with a game installed inside it by a setup program.
        let old = prefixes.join("RuneScape ®");
        let exe_dir = old.join("pfx/drive_c/Program Files/Jagex");
        std::fs::create_dir_all(&exe_dir).unwrap();
        std::fs::write(exe_dir.join("RuneScape.exe"), b"x").unwrap();
        let mut g = game("id-1", "RuneScape ®", old.clone(), 1);
        g.install_dir = exe_dir.clone();
        g.executable = exe_dir.join("RuneScape.exe");

        assert_eq!(adopt_prefix_dir(&mut g, &prefixes), Ok(true));
        assert_eq!(g.prefix, prefixes.join("id-1"));
        assert!(!old.exists());
        // The stored paths followed the folder and still point at real files.
        assert_eq!(g.install_dir, prefixes.join("id-1/pfx/drive_c/Program Files/Jagex"));
        assert!(g.executable.is_file());
        // Doing it again changes nothing.
        assert_eq!(adopt_prefix_dir(&mut g, &prefixes), Ok(false));

        // A game elsewhere keeps its paths; only the prefix moves.
        std::fs::create_dir_all(prefixes.join("Hades")).unwrap();
        let mut h = game("id-2", "Hades", prefixes.join("Hades"), 2);
        assert_eq!(adopt_prefix_dir(&mut h, &prefixes), Ok(true));
        assert_eq!(h.executable, PathBuf::from("/games/Hades/game.exe"));
        assert!(prefixes.join("id-2").is_dir());

        // A prefix outside the prefixes folder is not ours to move.
        let elsewhere = scratch();
        let mut e = game("id-3", "Elsewhere", elsewhere.join("pfx-of-mine"), 3);
        std::fs::create_dir_all(&e.prefix).unwrap();
        assert_eq!(adopt_prefix_dir(&mut e, &prefixes), Ok(false));
        assert_eq!(e.prefix, elsewhere.join("pfx-of-mine"));

        // An empty folder in the way goes; one with something in it stops the move.
        std::fs::create_dir_all(prefixes.join("Celeste/pfx")).unwrap();
        std::fs::create_dir_all(prefixes.join("id-4")).unwrap();
        let mut c = game("id-4", "Celeste", prefixes.join("Celeste"), 4);
        assert_eq!(adopt_prefix_dir(&mut c, &prefixes), Ok(true));
        assert!(prefixes.join("id-4/pfx").is_dir());
        std::fs::create_dir_all(prefixes.join("Braid/pfx")).unwrap();
        std::fs::create_dir_all(prefixes.join("id-5/pfx")).unwrap();
        let mut b = game("id-5", "Braid", prefixes.join("Braid"), 5);
        assert!(adopt_prefix_dir(&mut b, &prefixes).is_err());
        assert_eq!(b.prefix, prefixes.join("Braid"));
        assert!(prefixes.join("Braid/pfx").is_dir());

        let _ = std::fs::remove_dir_all(&prefixes);
        let _ = std::fs::remove_dir_all(&elsewhere);
    }

    #[test]
    fn name_links_follow_the_library() {
        let prefixes = scratch();
        let links = prefixes.join(PREFIX_LINKS);
        let elsewhere = scratch();
        for id in ["id-1", "id-2", "id-3"] {
            std::fs::create_dir_all(prefixes.join(id).join("pfx")).unwrap();
        }
        std::fs::create_dir_all(elsewhere.join("own")).unwrap();
        let mut games = vec![
            // Two games with one name: the older keeps the plain name.
            game("id-2", "Doom", prefixes.join("id-2"), 20),
            game("id-1", "Doom", prefixes.join("id-1"), 10),
            game("id-3", "RuneScape ®: Dragonwilds / Demo", prefixes.join("id-3"), 30),
            game("id-4", "Outside", elsewhere.join("own"), 40),
            // No prefix on disk yet: no link.
            game("id-5", "Never Run", prefixes.join("id-5"), 50),
        ];
        sync_prefix_links(&links, &wanted_prefix_links(&games, &prefixes)).unwrap();
        let target = |name: &str| std::fs::read_link(links.join(name)).unwrap();
        assert_eq!(target("Doom"), PathBuf::from("../id-1"));
        assert_eq!(target("Doom (2)"), PathBuf::from("../id-2"));
        assert_eq!(target("RuneScape ® Dragonwilds - Demo"), PathBuf::from("../id-3"));
        assert_eq!(target("Outside"), elsewhere.join("own"));
        assert!(!links.join("Never Run").exists());
        // The links lead to the real prefixes.
        assert!(links.join("Doom/pfx").is_dir());

        // Rename one game, remove another; a real folder someone made there is not ours.
        games[2].name = "Dragonwilds".into();
        games.retain(|g| g.id != "id-1");
        std::fs::create_dir_all(links.join("my notes")).unwrap();
        sync_prefix_links(&links, &wanted_prefix_links(&games, &prefixes)).unwrap();
        assert_eq!(target("Doom"), PathBuf::from("../id-2"));
        assert!(std::fs::symlink_metadata(links.join("Doom (2)")).is_err());
        assert!(std::fs::symlink_metadata(links.join("RuneScape ® Dragonwilds - Demo")).is_err());
        assert_eq!(target("Dragonwilds"), PathBuf::from("../id-3"));
        assert!(links.join("my notes").is_dir());
        // Removing links never removes a prefix.
        assert!(prefixes.join("id-1/pfx").is_dir());

        let _ = std::fs::remove_dir_all(&prefixes);
        let _ = std::fs::remove_dir_all(&elsewhere);
    }
}
