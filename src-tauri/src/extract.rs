//! Archive detection and extraction.
//!
//! The bundled 7-Zip (`7z` next to the launcher, `7zz` on Linux) reads zip, 7z, rar including
//! multi-volume sets, split `.001` archives, iso and tar, so it is used for everything and
//! nothing needs installing. Where it is missing (a build from source without the sidecars),
//! the system's `bsdtar` and `unrar` stand in. Both 7-Zip and bsdtar refuse absolute paths and
//! `..` entries, which protects against archives that try to write outside the target folder.

use std::path::{Path, PathBuf};
use tokio::process::Command;

use crate::paths;

const ARCHIVE_EXTS: &[&str] = &[
    ".zip", ".7z", ".rar", ".tar", ".tar.gz", ".tgz", ".tar.xz", ".txz", ".tar.zst", ".tzst",
    ".tar.bz2", ".tbz2", ".iso",
];

fn lower_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

/// Parsed multi-volume archive name: the shared base name and the volume number.
#[derive(Debug, PartialEq)]
pub struct Volume {
    pub base: String,
    pub index: u32,
}

/// Recognises `game.part2.rar`, `game.7z.003`, `game.zip.001`, `game.r00`.
pub fn volume_info(path: &Path) -> Option<Volume> {
    let name = lower_name(path);
    // name.partN.rar
    if let Some(stem) = name.strip_suffix(".rar") {
        if let Some(pos) = stem.rfind(".part") {
            let digits = &stem[pos + 5..];
            if !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()) {
                return Some(Volume {
                    base: stem[..pos].to_string(),
                    index: digits.parse().ok()?,
                });
            }
        }
    }
    // name.7z.001 / name.zip.001 / name.rar.001
    if let Some(pos) = name.rfind('.') {
        let digits = &name[pos + 1..];
        if digits.len() == 3 && digits.chars().all(|c| c.is_ascii_digit()) {
            return Some(Volume {
                base: name[..pos].to_string(),
                index: digits.parse().ok()?,
            });
        }
        // old-style name.r00, name.r01 ... (name.rar is the first volume)
        if digits.len() == 3
            && digits.starts_with('r')
            && digits[1..].chars().all(|c| c.is_ascii_digit())
        {
            let n: u32 = digits[1..].parse().ok()?;
            return Some(Volume {
                base: name[..pos].to_string(),
                index: n + 2,
            });
        }
    }
    None
}

pub fn is_multivolume(path: &Path) -> bool {
    if volume_info(path).is_some() {
        return true;
    }
    // game.rar with game.r00 next to it is the first volume of an old-style set.
    let name = lower_name(path);
    if let Some(stem) = name.strip_suffix(".rar") {
        if let Some(dir) = path.parent() {
            return dir.join(format!("{stem}.r00")).exists();
        }
    }
    false
}

pub fn is_archive(path: &Path) -> bool {
    let name = lower_name(path);
    ARCHIVE_EXTS.iter().any(|ext| name.ends_with(ext)) || is_multivolume(path)
}

/// All files in the same folder that belong to the same multi-volume set, sorted, first volume first.
pub fn volume_set(path: &Path) -> Vec<PathBuf> {
    let Some(dir) = path.parent() else {
        return vec![path.to_path_buf()];
    };
    let base = match volume_info(path) {
        Some(v) => v.base,
        None => lower_name(path).trim_end_matches(".rar").to_string(),
    };
    let mut members: Vec<(u32, PathBuf)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            if let Some(v) = volume_info(&p) {
                (v.base == base).then_some((v.index, p))
            } else if lower_name(&p) == format!("{base}.rar") {
                Some((1, p))
            } else {
                None
            }
        })
        .collect();
    members.sort_by_key(|(i, _)| *i);
    if members.is_empty() {
        vec![path.to_path_buf()]
    } else {
        members.into_iter().map(|(_, p)| p).collect()
    }
}

/// The name an archive should become as a folder: strips `.tar.gz`, `.part1.rar`, `.7z.001`, etc.
pub fn archive_stem(path: &Path) -> String {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if let Some(v) = volume_info(path) {
        // base is lowercased; cut the original name to the same length to keep case.
        let base = name.get(..v.base.len()).unwrap_or(&name);
        return strip_archive_ext(base);
    }
    strip_archive_ext(&name)
}

fn strip_archive_ext(name: &str) -> String {
    let lower = name.to_lowercase();
    for ext in ARCHIVE_EXTS {
        if lower.ends_with(ext) {
            return name[..name.len() - ext.len()].to_string();
        }
    }
    name.to_string()
}

async fn run(cmd: &mut Command, what: &str) -> Result<(), String> {
    let output = paths::quiet(cmd)
        .output()
        .await
        .map_err(|e| format!("Couldn't run {what}: {e}"))?;
    if output.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let msg = if stderr.trim().is_empty() {
            stdout
        } else {
            stderr
        };
        let msg: String = msg.trim().chars().take(600).collect();
        Err(format!("{what} failed: {msg}"))
    }
}

/// Extract `archive` (for multi-volume sets, any volume) into the existing directory `dest`.
pub async fn extract_raw(archive: &Path, dest: &Path) -> Result<(), String> {
    let first = if is_multivolume(archive) {
        volume_set(archive)
            .into_iter()
            .next()
            .unwrap_or_else(|| archive.to_path_buf())
    } else {
        archive.to_path_buf()
    };
    let name = lower_name(&first);
    let seven_zip = paths::which("7z").or_else(|| paths::which("7zz")).or_else(|| {
        let p = std::path::PathBuf::from(r"C:\Program Files\7-Zip\7z.exe");
        (cfg!(windows) && p.is_file()).then_some(p)
    });
    let is_rar = name.ends_with(".rar") || name.contains(".rar.");
    let is_split = volume_info(&first).is_some_and(|_| {
        name.rsplit('.')
            .next()
            .is_some_and(|d| d.len() == 3 && d.chars().all(|c| c.is_ascii_digit()))
    });
    let compressed_tar = [".tar.gz", ".tgz", ".tar.xz", ".txz", ".tar.zst", ".tzst", ".tar.bz2", ".tbz2"]
        .iter()
        .any(|ext| name.ends_with(ext));

    if let Some(seven) = &seven_zip {
        if compressed_tar {
            // 7-Zip takes a .tar.gz in two steps: the compression, then the tar inside.
            let inner_dir = dest.join(".tar-unpack");
            std::fs::create_dir_all(&inner_dir).map_err(|e| e.to_string())?;
            let result = async {
                run(Command::new(seven).arg("x").arg("-y").arg(format!("-o{}", inner_dir.display())).arg(&first), "7-Zip").await?;
                let tar = std::fs::read_dir(&inner_dir)
                    .map_err(|e| e.to_string())?
                    .flatten()
                    .map(|e| e.path())
                    .find(|p| p.is_file())
                    .ok_or("7-Zip produced no tar file")?;
                run(Command::new(seven).arg("x").arg("-y").arg("-ttar").arg(format!("-o{}", dest.display())).arg(&tar), "7-Zip").await
            }
            .await;
            let _ = std::fs::remove_dir_all(&inner_dir);
            return result;
        }
        return run(
            Command::new(seven).arg("x").arg("-y").arg(format!("-o{}", dest.display())).arg(&first),
            "7-Zip",
        )
        .await;
    }

    // Without the bundled 7-Zip: the system's tools, as far as they go.
    if is_rar {
        let unrar = paths::which("unrar").or_else(|| {
            let p = std::path::PathBuf::from(r"C:\Program Files\WinRAR\UnRAR.exe");
            (cfg!(windows) && p.is_file()).then_some(p)
        });
        if let Some(unrar) = unrar {
            let mut dest_arg = dest.display().to_string();
            dest_arg.push('/');
            return run(
                Command::new(unrar)
                    .args(["x", "-o+", "-y", "-idq"])
                    .arg(&first)
                    .arg(dest_arg),
                "unrar",
            )
            .await;
        }
    }
    if is_split || (is_rar && is_multivolume(&first)) {
        return Err("This is a split archive, and 7-Zip is missing next to the launcher. Reinstall the launcher or install 7-Zip (7zz).".into());
    }
    // Windows 10/11 ship libarchive's bsdtar as tar.exe.
    let tar = if cfg!(windows) { "tar" } else { "bsdtar" };
    run(
        Command::new(tar)
            .arg("-xf")
            .arg(&first)
            .arg("-C")
            .arg(dest),
        "bsdtar",
    )
    .await
}

/// Extract into a new folder inside `root` and return that folder.
///
/// If the archive holds exactly one top-level folder, that folder becomes the result
/// (so `Game.zip` containing `Game/…` ends up as `root/Game`, not `root/Game/Game`).
pub async fn extract_into(
    archive: &Path,
    root: &Path,
    name_hint: Option<&str>,
) -> Result<PathBuf, String> {
    std::fs::create_dir_all(root).map_err(|e| e.to_string())?;
    let staging = root.join(format!(".extracting-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&staging).map_err(|e| e.to_string())?;

    if let Err(e) = extract_raw(archive, &staging).await {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(e);
    }

    let entries: Vec<_> = std::fs::read_dir(&staging)
        .map_err(|e| e.to_string())?
        .flatten()
        .collect();
    let single_dir = (entries.len() == 1 && entries[0].file_type().is_ok_and(|t| t.is_dir()))
        .then(|| entries[0].path());

    let (source, name) = match &single_dir {
        Some(dir) => (
            dir.clone(),
            dir.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
        ),
        None => (
            staging.clone(),
            name_hint
                .map(str::to_string)
                .unwrap_or_else(|| archive_stem(archive)),
        ),
    };
    let target = paths::unique_path(root.join(paths::sanitize_name(&name)));
    std::fs::rename(&source, &target).map_err(|e| format!("Moving extracted files: {e}"))?;
    if staging.exists() {
        let _ = std::fs::remove_dir_all(&staging);
    }
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_volumes() {
        assert_eq!(
            volume_info(Path::new("Game.part01.rar")),
            Some(Volume {
                base: "game".into(),
                index: 1
            })
        );
        assert_eq!(
            volume_info(Path::new("Game.7z.003")),
            Some(Volume {
                base: "game.7z".into(),
                index: 3
            })
        );
        assert_eq!(
            volume_info(Path::new("game.r00")),
            Some(Volume {
                base: "game".into(),
                index: 2
            })
        );
        assert_eq!(volume_info(Path::new("game.rar")), None);
        assert_eq!(volume_info(Path::new("game.zip")), None);
    }

    #[test]
    fn stems() {
        assert_eq!(
            archive_stem(Path::new("My Game v1.2.tar.gz")),
            "My Game v1.2"
        );
        assert_eq!(archive_stem(Path::new("My Game.part1.rar")), "My Game");
        assert_eq!(archive_stem(Path::new("My Game.7z.001")), "My Game");
        assert_eq!(archive_stem(Path::new("setup.exe")), "setup.exe");
    }

    #[test]
    fn command_token() {
        assert!(is_archive(Path::new("x.ZIP")));
        assert!(!is_archive(Path::new("x.exe")));
    }

    /// Real extraction through the bundled 7-Zip: zip, 7z, tar.gz and a split 7z set. Skipped
    /// when no `7z`/`7zz` is reachable (set PATH to include `binaries/` to run it).
    #[tokio::test]
    async fn extracts_with_seven_zip() {
        let Some(seven) = paths::which("7z").or_else(|| paths::which("7zz")) else {
            eprintln!("7-Zip not found; skipping");
            return;
        };
        let work = std::env::temp_dir().join(format!("ol-extract-{}", uuid::Uuid::new_v4()));
        let src = work.join("Game");
        std::fs::create_dir_all(src.join("data")).unwrap();
        std::fs::write(src.join("game.exe"), b"exe").unwrap();
        // Incompressible data, so the split set really has several volumes.
        let mut x: u32 = 0x9E37_79B9;
        let noise: Vec<u8> = (0..300_000).map(|_| { x ^= x << 13; x ^= x >> 17; x ^= x << 5; x as u8 }).collect();
        std::fs::write(src.join("data/level.bin"), &noise).unwrap();
        let make = |args: &[&str]| {
            let status = std::process::Command::new(&seven).current_dir(&work).args(args).output().unwrap();
            assert!(status.status.success(), "7z {:?}: {}", args, String::from_utf8_lossy(&status.stderr));
        };
        make(&["a", "-y", "game.zip", "Game"]);
        make(&["a", "-y", "game.7z", "Game"]);
        make(&["a", "-y", "-ttar", "game.tar", "Game"]);
        make(&["a", "-y", "-tgzip", "game.tar.gz", "game.tar"]);
        make(&["a", "-y", "-v100k", "split.7z", "Game"]);
        assert!(work.join("split.7z.001").exists() && work.join("split.7z.002").exists());

        for archive in ["game.zip", "game.7z", "game.tar.gz", "split.7z.002"] {
            let out = work.join(format!("out-{archive}"));
            let folder = extract_into(&work.join(archive), &out, None).await.unwrap_or_else(|e| panic!("{archive}: {e}"));
            assert_eq!(std::fs::read(folder.join("game.exe")).unwrap(), b"exe", "{archive}");
            assert_eq!(std::fs::metadata(folder.join("data/level.bin")).unwrap().len(), 300_000, "{archive}");
            assert_eq!(folder.file_name().unwrap(), "Game", "{archive}: single top folder becomes the result");
        }
        let _ = std::fs::remove_dir_all(&work);
    }
}
