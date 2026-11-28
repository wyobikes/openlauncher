//! Finding installed Proton builds and downloading new ones (GE-Proton, Proton-CachyOS).

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Manager};

use crate::{AppState, downloads, paths};

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ProtonInstall {
    pub name: String,
    /// Folder containing the `proton` script.
    pub path: String,
    /// "app", "steam" or "system".
    pub source: String,
    /// Only builds in the app's own folder or Steam's user compatibilitytools.d can be removed.
    pub removable: bool,
}

fn search_dirs() -> Vec<(PathBuf, &'static str, bool)> {
    let home = dirs::home_dir().unwrap_or_default();
    let data = dirs::data_dir().unwrap_or_else(|| home.join(".local/share"));
    vec![
        (paths::compat_tools(), "app", true),
        (data.join("Steam/compatibilitytools.d"), "steam", true),
        (home.join(".steam/root/compatibilitytools.d"), "steam", true),
        (
            home.join(".steam/steam/compatibilitytools.d"),
            "steam",
            true,
        ),
        (
            home.join(".var/app/com.valvesoftware.Steam/data/Steam/compatibilitytools.d"),
            "steam",
            true,
        ),
        (data.join("Steam/steamapps/common"), "steam", false),
        (
            PathBuf::from("/usr/share/steam/compatibilitytools.d"),
            "system",
            false,
        ),
    ]
}

/// Natural-ish sort key so "GE-Proton10-9" < "GE-Proton10-10".
fn natural_key(s: &str) -> Vec<(String, u64)> {
    let mut parts = Vec::new();
    let mut text = String::new();
    let mut num = String::new();
    for c in s.chars() {
        if c.is_ascii_digit() {
            num.push(c);
        } else {
            if !num.is_empty() {
                parts.push((std::mem::take(&mut text), num.parse().unwrap_or(0)));
                num.clear();
            }
            text.push(c.to_ascii_lowercase());
        }
    }
    parts.push((text, num.parse().unwrap_or(0)));
    parts
}

pub fn list_installed() -> Vec<ProtonInstall> {
    let mut seen = std::collections::HashSet::new();
    let mut installs = Vec::new();
    for (dir, source, removable) in search_dirs() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.join("proton").is_file() {
                continue;
            }
            let canonical = path.canonicalize().unwrap_or_else(|_| path.clone());
            if !seen.insert(canonical) {
                continue;
            }
            installs.push(ProtonInstall {
                name: entry.file_name().to_string_lossy().into_owned(),
                path: path.display().to_string(),
                source: source.into(),
                removable,
            });
        }
    }
    // Newest-looking first.
    installs.sort_by(|a, b| natural_key(&b.name).cmp(&natural_key(&a.name)));
    installs
}

#[tauri::command]
pub fn list_proton() -> Vec<ProtonInstall> {
    list_installed()
}

#[tauri::command]
pub fn remove_proton(path: String) -> Result<(), String> {
    let path = PathBuf::from(path);
    let allowed = search_dirs()
        .into_iter()
        .filter(|(_, _, removable)| *removable)
        .any(|(dir, _, _)| paths::is_inside(&path, &dir));
    if !allowed || !path.join("proton").is_file() {
        return Err(
            "Only Proton builds in the app's or Steam's compatibilitytools.d can be removed here."
                .into(),
        );
    }
    std::fs::remove_dir_all(&path).map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------
// GitHub releases
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
    size: u64,
}

#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
    name: Option<String>,
    published_at: Option<String>,
    draft: bool,
    assets: Vec<GhAsset>,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseAsset {
    name: String,
    url: String,
    size: u64,
    checksum_url: Option<String>,
    installed: bool,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct ProtonRelease {
    tag: String,
    title: String,
    published_at: Option<String>,
    assets: Vec<ReleaseAsset>,
}

fn repo_for(flavor: &str) -> Result<&'static str, String> {
    match flavor {
        "ge" => Ok("GloriousEggroll/proton-ge-custom"),
        "cachyos" => Ok("CachyOS/proton-cachyos"),
        other => Err(format!("Unknown Proton flavor {other}")),
    }
}

const TARBALL_EXTS: &[&str] = &[".tar.gz", ".tar.xz", ".tar.zst", ".tar.bz2"];

fn tarball_stem(name: &str) -> Option<&str> {
    TARBALL_EXTS.iter().find_map(|ext| name.strip_suffix(ext))
}

#[tauri::command]
pub async fn proton_releases(flavor: String) -> Result<Vec<ProtonRelease>, String> {
    let repo = repo_for(&flavor)?;
    let url = format!("https://api.github.com/repos/{repo}/releases?per_page=25");
    let releases: Vec<GhRelease> = reqwest::Client::new()
        .get(&url)
        .header("User-Agent", "open-launcher")
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| format!("Couldn't reach GitHub: {e}"))?
        .error_for_status()
        .map_err(|e| format!("GitHub returned an error (rate limited?): {e}"))?
        .json()
        .await
        .map_err(|e| e.to_string())?;

    let installed: std::collections::HashSet<String> =
        list_installed().into_iter().map(|p| p.name).collect();

    Ok(releases
        .into_iter()
        .filter(|r| !r.draft)
        .map(|r| {
            let checksums: Vec<&GhAsset> = r
                .assets
                .iter()
                .filter(|a| a.name.ends_with(".sha512sum"))
                .collect();
            let assets = r
                .assets
                .iter()
                .filter_map(|a| {
                    let stem = tarball_stem(&a.name)?;
                    let checksum_url = checksums
                        .iter()
                        .find(|c| {
                            c.name == format!("{}.sha512sum", a.name)
                                || c.name == format!("{stem}.sha512sum")
                        })
                        .map(|c| c.browser_download_url.clone());
                    Some(ReleaseAsset {
                        name: a.name.clone(),
                        url: a.browser_download_url.clone(),
                        size: a.size,
                        checksum_url,
                        installed: installed.contains(stem) || installed.contains(&r.tag_name),
                    })
                })
                .collect::<Vec<_>>();
            ProtonRelease {
                title: r
                    .name
                    .clone()
                    .filter(|n| !n.is_empty())
                    .unwrap_or_else(|| r.tag_name.clone()),
                tag: r.tag_name,
                published_at: r.published_at,
                assets,
            }
        })
        .filter(|r| !r.assets.is_empty())
        .collect())
}

#[tauri::command]
pub async fn install_proton(
    app: AppHandle,
    name: String,
    url: String,
    checksum_url: Option<String>,
) -> Result<(), String> {
    if !url.starts_with("https://github.com/") {
        return Err("Proton downloads must come from GitHub releases.".into());
    }
    downloads::enqueue(
        &app,
        downloads::NewDownload {
            url,
            headers: vec![],
            name: Some(name),
            kind: downloads::Kind::Proton { checksum_url },
            source: "proton".into(),
            user_agent: None,
        },
    )
    .await
    .map(|_| ())
}

/// Verify (if a checksum is published) and unpack a downloaded Proton tarball.
pub async fn install_downloaded(
    app: &AppHandle,
    file: &Path,
    checksum_url: Option<&str>,
) -> Result<PathBuf, String> {
    if let Some(url) = checksum_url {
        let expected = reqwest::Client::new()
            .get(url)
            .header("User-Agent", "open-launcher")
            .send()
            .await
            .map_err(|e| format!("Fetching checksum: {e}"))?
            .text()
            .await
            .map_err(|e| e.to_string())?;
        let expected = expected
            .split_whitespace()
            .next()
            .ok_or("Empty checksum file")?
            .to_lowercase();
        let file_owned = file.to_path_buf();
        let actual = tauri::async_runtime::spawn_blocking(move || sha512_file(&file_owned))
            .await
            .map_err(|e| e.to_string())??;
        if actual != expected {
            return Err(
                "Checksum mismatch: the download is corrupt or was tampered with. Not installing."
                    .into(),
            );
        }
    }
    let target = crate::extract::extract_into(file, &paths::compat_tools(), None).await?;
    if !target.join("proton").is_file() {
        let _ = std::fs::remove_dir_all(&target);
        return Err("That archive doesn't contain a Proton build.".into());
    }
    let _ = std::fs::remove_file(file);

    // Use it as the default if there wasn't one yet.
    let state = app.state::<AppState>();
    let mut settings = state.settings.lock().unwrap();
    if settings.default_proton.is_none() {
        settings.default_proton = Some(target.display().to_string());
        let _ = crate::store::save(&paths::settings_file(), &*settings);
    }
    Ok(target)
}

fn sha512_file(path: &Path) -> Result<String, String> {
    use sha2::{Digest, Sha512};
    use std::io::Read;
    let mut file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut hasher = Sha512::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}
