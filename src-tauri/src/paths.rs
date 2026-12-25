//! Locations of everything the launcher stores on disk.
//!
//! All app data lives under `~/.openlauncher/`:
//!
//! ```text
//! ~/.openlauncher/
//! ├── library/games/          game installs (default library path, configurable)
//! ├── prefixes/<game-id>/     compatdata per game (Proton's STEAM_COMPAT_DATA_PATH)
//! ├── prefixes/by-name/       a link per game, named after it, to its prefix (Linux)
//! ├── compatibilitytools.d/   Proton builds downloaded by the app
//! ├── downloads/              aria2 download directory (staging before extraction)
//! ├── logs/                   per-game console logs and the aria2 log
//! ├── browser/                cookies and site data for the built-in browser
//! ├── settings.json
//! ├── library.json
//! └── downloads.json
//! ```

use std::path::{Path, PathBuf};

pub fn base() -> PathBuf {
    dirs::home_dir()
        .expect("could not determine home directory")
        .join(".openlauncher")
}

/// One-time move from the old name: `~/.protonlauncher` → `~/.openlauncher`.
/// Renames the folder (same drive, so instant) and rewrites stored absolute paths.
pub fn migrate_old_data() {
    let Some(home) = dirs::home_dir() else { return };
    let old = home.join(".protonlauncher");
    let new = base();
    let has_data = |p: &Path| p.join("library.json").exists() || p.join("settings.json").exists();
    if !old.is_dir() || !has_data(&old) || has_data(&new) {
        return;
    }
    if new.exists() {
        // A folder with no library yet (e.g. created by an earlier build): keep it aside.
        let aside = home.join(format!(".openlauncher-unused-{}", now_secs()));
        if let Err(e) = std::fs::rename(&new, &aside) {
            eprintln!("Couldn't move {} aside: {e}", new.display());
            return;
        }
    }
    if let Err(e) = std::fs::rename(&old, &new) {
        eprintln!("Couldn't move {} to {}: {e}", old.display(), new.display());
        return;
    }
    let (from, to) = (old.display().to_string(), new.display().to_string());
    for rel in [
        "library.json",
        "downloads.json",
        "settings.json",
        "sync/transfers.json",
        "syncthing/config.xml",
    ] {
        let path = new.join(rel);
        if let Ok(text) = std::fs::read_to_string(&path) {
            if text.contains(&from) {
                let _ = std::fs::write(&path, text.replace(&from, &to));
            }
        }
    }
    eprintln!("Moved app data from {from} to {to}");
}

pub fn default_library() -> PathBuf {
    base().join("library").join("games")
}

pub fn prefixes() -> PathBuf {
    base().join("prefixes")
}

pub fn compat_tools() -> PathBuf {
    base().join("compatibilitytools.d")
}

pub fn downloads() -> PathBuf {
    base().join("downloads")
}

pub fn proton_downloads() -> PathBuf {
    downloads().join("proton")
}

pub fn logs() -> PathBuf {
    base().join("logs")
}

/// Append one line to `logs/launcher.log`: the place for anything that would otherwise go to a
/// console nobody sees (Windows has none). Never fails loudly.
pub fn applog(message: &str) {
    let path = logs().join("launcher.log");
    let _ = std::fs::create_dir_all(logs());
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default();
    let line = format!("{stamp} {message}\n");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        use std::io::Write;
        let _ = f.write_all(line.as_bytes());
    }
    eprintln!("{message}");
}

pub fn browser_data() -> PathBuf {
    base().join("browser")
}

pub fn settings_file() -> PathBuf {
    base().join("settings.json")
}

pub fn library_file() -> PathBuf {
    base().join("library.json")
}

pub fn downloads_file() -> PathBuf {
    base().join("downloads.json")
}

pub fn ensure_dirs() -> std::io::Result<()> {
    for dir in [
        base(),
        prefixes(),
        compat_tools(),
        downloads(),
        proton_downloads(),
        logs(),
        browser_data(),
    ] {
        std::fs::create_dir_all(dir)?;
    }
    Ok(())
}

/// Find an executable on PATH first, then next to our own exe: for tools whose system copy is
/// preferred over the bundled one (umu-launcher, which distributions keep current).
pub fn which_prefer_system(name: &str) -> Option<PathBuf> {
    let file = if cfg!(windows) && !name.ends_with(".exe") { format!("{name}.exe") } else { name.to_string() };
    let on_path = std::env::var_os("PATH").and_then(|path| {
        std::env::split_paths(&path).map(|dir| dir.join(&file)).find(|candidate| is_executable(candidate))
    });
    on_path.or_else(|| which(name))
}

/// Find an executable: next to our own exe (bundled tools), then on PATH.
pub fn which(name: &str) -> Option<PathBuf> {
    let file = if cfg!(windows) && !name.ends_with(".exe") { format!("{name}.exe") } else { name.to_string() };
    if let Some(dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)) {
        let bundled = dir.join(&file);
        if is_executable(&bundled) {
            return Some(bundled);
        }
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(&file))
        .find(|candidate| is_executable(candidate))
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

#[cfg(windows)]
fn is_executable(path: &Path) -> bool {
    path.is_file()
}

/// True when `path` is strictly inside `root` (after resolving symlinks).
/// Used to make sure we only ever delete things the launcher owns.
pub fn is_inside(path: &Path, root: &Path) -> bool {
    match (path.canonicalize(), root.canonicalize()) {
        (Ok(p), Ok(r)) => p != r && p.starts_with(&r),
        _ => false,
    }
}

/// Return `path`, or `path (2)`, `path (3)`, ... if it already exists.
pub fn unique_path(path: PathBuf) -> PathBuf {
    if !path.exists() {
        return path;
    }
    let parent = path.parent().map(Path::to_path_buf).unwrap_or_default();
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    (2..)
        .map(|i| parent.join(format!("{name} ({i})")))
        .find(|p| !p.exists())
        .expect("unbounded range")
}

/// Make a string safe to use as a single directory name.
pub fn sanitize_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .filter_map(|c| match c {
            '/' | '\\' => Some('-'),
            ':' | '*' | '?' | '"' | '<' | '>' | '|' | '\0' => None,
            c if c.is_control() => None,
            c => Some(c),
        })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = collapsed.trim_matches('.').trim();
    if trimmed.is_empty() {
        "Game".to_string()
    } else {
        trimmed.to_string()
    }
}

/// This machine's address on the local network: the one its default route leaves from. Nothing
/// is sent; connecting a UDP socket only makes the system pick the route.
#[cfg_attr(not(any(windows, feature = "dev-mcp")), allow(dead_code))]
pub fn lan_address() -> Option<std::net::IpAddr> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("192.0.2.1:9").ok()?;
    socket.local_addr().ok().map(|a| a.ip()).filter(|ip| !ip.is_unspecified())
}

pub fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Windows: start helper programs (aria2, Syncthing, tar…) without a console window.
/// Prepare a program the launcher starts: no console window on Windows, and the
/// system's environment rather than the AppImage's (see `host_env`).
pub fn quiet_std(cmd: &mut std::process::Command) -> &mut std::process::Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    host_env_std(cmd)
}

pub fn quiet(cmd: &mut tokio::process::Command) -> &mut tokio::process::Command {
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    host_env(cmd)
}

/// Inside an AppImage, the launcher runs with the AppImage's libraries, Python, GTK
/// and GStreamer paths placed first in LD_LIBRARY_PATH, PATH, PYTHONHOME, XDG_DATA_DIRS
/// and others. The launcher needs those, but games, umu-run (a Python script), Proton,
/// Chromium and the tools it starts must see the system as it is: otherwise umu-run
/// can't start Python, and Wine and the Vulkan loader can pick up the AppImage's copies
/// of graphics-related libraries instead of the system's GPU drivers.
/// Returns the changes to make: (name, Some(value)) to set, (name, None) to remove.
fn host_env_changes() -> &'static [(std::ffi::OsString, Option<String>)] {
    static CHANGES: std::sync::OnceLock<Vec<(std::ffi::OsString, Option<String>)>> = std::sync::OnceLock::new();
    CHANGES.get_or_init(|| {
        let Some(appdir) = std::env::var("APPDIR").ok().map(|d| d.trim_end_matches('/').to_string()).filter(|d| d.len() > 1)
        else {
            return Vec::new();
        };
        let mut changes = Vec::new();
        for (key, value) in std::env::vars_os() {
            let value = value.to_string_lossy();
            if !value.contains(&appdir) {
                continue;
            }
            let kept: Vec<&str> = value.split(':').filter(|p| !p.is_empty() && !p.starts_with(&appdir)).collect();
            changes.push((key, (!kept.is_empty()).then(|| kept.join(":"))));
        }
        // Set by the AppImage without its path in the value.
        for key in ["APPDIR", "APPIMAGE", "ARGV0", "OWD", "PYTHONHOME", "PYTHONDONTWRITEBYTECODE", "GTK_THEME"] {
            if std::env::var_os(key).is_some() && !changes.iter().any(|(k, _)| k == key) {
                changes.push((key.into(), None));
            }
        }
        changes
    })
}

pub fn host_env_std(cmd: &mut std::process::Command) -> &mut std::process::Command {
    for (key, value) in host_env_changes() {
        match value {
            Some(v) => cmd.env(key, v),
            None => cmd.env_remove(key),
        };
    }
    cmd
}

pub fn host_env(cmd: &mut tokio::process::Command) -> &mut tokio::process::Command {
    for (key, value) in host_env_changes() {
        match value {
            Some(v) => cmd.env(key, v),
            None => cmd.env_remove(key),
        };
    }
    cmd
}

static INSTANCE_LOCK: std::sync::OnceLock<std::fs::File> = std::sync::OnceLock::new();

/// Take the single-instance lock (held until the process exits). False if another
/// Open Launcher already holds it.
pub fn lock_instance() -> bool {
    let Ok(file) = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(base().join(".instance.lock")) else {
        return true; // can't create the file: don't block startup over it
    };
    match file.try_lock() {
        Ok(()) => {
            let _ = INSTANCE_LOCK.set(file);
            true
        }
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_env_drops_appimage_paths() {
        // SAFETY: the only test that touches the environment.
        unsafe {
            std::env::set_var("APPDIR", "/tmp/.mount_OpenLaTest");
            std::env::set_var("APPIMAGE", "/home/u/OpenLauncher.AppImage");
            std::env::set_var("PYTHONHOME", "/tmp/.mount_OpenLaTest/usr/");
            std::env::set_var("PYTHONPATH", "/tmp/.mount_OpenLaTest/usr/share/pyshared/:");
            std::env::set_var("LD_LIBRARY_PATH", "/tmp/.mount_OpenLaTest/usr/lib/:/tmp/.mount_OpenLaTest/lib64/:/opt/mine/lib");
            std::env::set_var("XDG_DATA_DIRS", "/tmp/.mount_OpenLaTest//usr/share:/usr/share:/usr/local/share");
            std::env::set_var("GTK_DATA_PREFIX", "/tmp/.mount_OpenLaTest");
        }
        let out = host_env_std(&mut std::process::Command::new("/usr/bin/env")).output().unwrap();
        let env = String::from_utf8_lossy(&out.stdout);
        let get = |k: &str| env.lines().find_map(|l| l.strip_prefix(&format!("{k}=")).map(str::to_string));
        assert_eq!(get("LD_LIBRARY_PATH").as_deref(), Some("/opt/mine/lib"));
        assert_eq!(get("XDG_DATA_DIRS").as_deref(), Some("/usr/share:/usr/local/share"));
        for gone in ["APPDIR", "APPIMAGE", "PYTHONHOME", "PYTHONPATH", "GTK_DATA_PREFIX"] {
            assert_eq!(get(gone), None, "{gone} should be removed");
        }
        assert!(get("PATH").is_some());
    }
}
