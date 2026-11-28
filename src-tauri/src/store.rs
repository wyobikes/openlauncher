//! Tiny JSON persistence helpers.

use serde::{Serialize, de::DeserializeOwned};
use std::path::Path;

/// Load `T` from a JSON file. A missing file gives `T::default()`.
/// A file that exists but can't be parsed is backed up first, so a bad
/// write or a format change never silently wipes the user's library.
pub fn load<T: DeserializeOwned + Default>(path: &Path) -> T {
    let Ok(bytes) = std::fs::read(path) else {
        return T::default();
    };
    match serde_json::from_slice(&bytes) {
        Ok(value) => value,
        Err(err) => {
            let backup = path.with_extension(format!("json.broken-{}", crate::paths::now_secs()));
            eprintln!(
                "Could not parse {}: {err}. Backing it up to {}",
                path.display(),
                backup.display()
            );
            let _ = std::fs::rename(path, &backup);
            T::default()
        }
    }
}

/// Atomically write `value` as pretty JSON (write to a temp file, then rename).
pub fn save<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    let json = serde_json::to_vec_pretty(value).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, json).map_err(|e| format!("writing {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("saving {}: {e}", path.display()))
}
