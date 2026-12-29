//! Identify games on Steam: clean up a download's folder name, fuzzy-match it against the
//! Steam store search, and apply the official name, artwork and umu GAMEID.
//!
//! Endpoints (no API key needed):
//! - search:  https://store.steampowered.com/api/storesearch/?term=…&l=english&cc=US
//! - artwork: IStoreBrowseService/GetItems with include_assets (gives the hashed file names
//!   newer games use), falling back to the classic CDN paths.
//!
//! - details: https://store.steampowered.com/api/appdetails?appids=… (description, developer,
//!   release date, genres), one request per game, kept in the library.
//!
//! umu: Steam games use GAMEID `umu-<appid>`, which lets umu-protonfixes apply the same
//! per-game fixes Steam's Proton would.

use serde::Serialize;
use serde_json::{json, Value};
use std::path::PathBuf;
use tauri::{AppHandle, Manager, State};

use crate::library::{self, Game, GameArt, GameInfo};
use crate::{emit_ui, paths, AppState};

const CDN: &str = "https://shared.akamai.steamstatic.com/store_item_assets/";

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct SteamResult {
    pub app_id: u64,
    pub name: String,
    pub image: String,
    /// 0..1 similarity to the search text.
    pub score: f64,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct SteamGuess {
    /// The cleaned-up title we searched for.
    pub query: String,
    /// Our best guess, if it's a convincing match.
    pub best: Option<SteamResult>,
    pub results: Vec<SteamResult>,
}

/// Words that show up in download names but aren't part of the game's title.
const JUNK: &[&str] = &[
    "repack", "repacks", "fitgirl", "dodi", "elamigos", "steamrip", "gog", "codex", "plaza", "skidrow",
    "tenoke", "empress", "flt", "rune", "razor1911", "goldberg", "portable", "multi", "multi2", "multi5",
    "multi10", "multi11", "multi12", "multi13", "update", "incl", "including", "dlc", "dlcs", "build",
    "setup", "x64", "x86", "win64", "win32", "windows", "pc", "rip", "cracked", "crack", "preinstalled",
    "pre-installed", "games", "torrent", "free", "download", "early", "access", "bonus", "ost",
];

fn is_version(token: &str) -> bool {
    let t = token.trim_start_matches(['v', 'V']);
    !t.is_empty()
        && t.chars().next().is_some_and(|c| c.is_ascii_digit())
        && t.chars().all(|c| c.is_ascii_digit() || c == '.' || c.is_ascii_lowercase())
        && (t.contains('.') || token.starts_with(['v', 'V']))
}

/// "Hollow-Knight-Silksong-SteamRIP.com" → "Hollow Knight Silksong",
/// "Hades [FitGirl Repack]" → "Hades", "Some_Game_v1.2.3_Build_456" → "Some Game".
pub fn clean_title(raw: &str) -> String {
    // Drop anything in brackets.
    let mut s = String::new();
    let mut depth = 0i32;
    for c in raw.chars() {
        match c {
            '[' | '(' | '{' => depth += 1,
            ']' | ')' | '}' => depth = (depth - 1).max(0),
            _ if depth == 0 => s.push(c),
            _ => {}
        }
    }
    let mut words = Vec::new();
    let mut skip_next_number = false;
    for token in s.split(|c: char| c.is_whitespace() || c == '-' || c == '_' || c == '+') {
        if token.is_empty() {
            continue;
        }
        let lower = token.to_lowercase();
        if lower.ends_with(".com") || lower.ends_with(".net") || lower.ends_with(".org") || lower.starts_with("www.") {
            continue;
        }
        if is_version(token) {
            continue;
        }
        if skip_next_number && token.chars().all(|c| c.is_ascii_digit() || c == '.') {
            skip_next_number = false;
            continue;
        }
        skip_next_number = lower == "build" || lower == "update";
        if JUNK.contains(&lower.as_str()) {
            continue;
        }
        words.push(token.replace('.', " "));
    }
    let cleaned = words.join(" ").split_whitespace().collect::<Vec<_>>().join(" ");
    if cleaned.is_empty() { raw.trim().to_string() } else { cleaned }
}

fn normalize(s: &str) -> String {
    s.to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect()
}

/// Sørensen–Dice similarity over character bigrams, 0..1.
pub fn similarity(a: &str, b: &str) -> f64 {
    let (a, b) = (normalize(a), normalize(b));
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    if a == b {
        return 1.0;
    }
    let bigrams = |s: &str| -> Vec<(char, char)> {
        let chars: Vec<char> = s.chars().collect();
        chars.windows(2).map(|w| (w[0], w[1])).collect()
    };
    let (ba, mut bb) = (bigrams(&a), bigrams(&b));
    if ba.is_empty() || bb.is_empty() {
        return if a.contains(&b) || b.contains(&a) { 0.5 } else { 0.0 };
    }
    let total = ba.len() + bb.len();
    let mut hits = 0;
    for g in ba {
        if let Some(pos) = bb.iter().position(|x| *x == g) {
            bb.swap_remove(pos);
            hits += 1;
        }
    }
    2.0 * hits as f64 / total as f64
}

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent("open-launcher")
        .timeout(std::time::Duration::from_secs(20))
        .build()
        .expect("http client")
}

async fn store_search(term: &str) -> Result<Vec<SteamResult>, String> {
    let v: Value = client()
        .get("https://store.steampowered.com/api/storesearch/")
        .query(&[("term", term), ("l", "english"), ("cc", "US")])
        .send()
        .await
        .map_err(|e| format!("Couldn't reach Steam: {e}"))?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    Ok(v["items"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .filter(|i| i["type"].as_str().unwrap_or("app") == "app")
        .filter_map(|i| {
            Some(SteamResult {
                app_id: i["id"].as_u64()?,
                name: i["name"].as_str()?.to_string(),
                image: i["tiny_image"].as_str().unwrap_or_default().to_string(),
                score: similarity(term, i["name"].as_str()?),
            })
        })
        .collect())
}

#[tauri::command]
pub async fn steam_search(query: String) -> Result<Vec<SteamResult>, String> {
    let q = query.trim();
    if q.is_empty() {
        return Ok(vec![]);
    }
    store_search(q).await
}

/// Guess which Steam game a library entry is.
#[tauri::command]
pub async fn steam_guess(state: State<'_, AppState>, id: String) -> Result<SteamGuess, String> {
    let game = library::find_game(&state, &id)?;
    let folder = game
        .install_dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut candidates = vec![clean_title(&game.name)];
    let from_folder = clean_title(&folder);
    if !candidates.contains(&from_folder) && !from_folder.is_empty() {
        candidates.push(from_folder);
    }

    let mut best_query = candidates[0].clone();
    let mut results: Vec<SteamResult> = Vec::new();
    for query in candidates {
        let found = store_search(&query).await.unwrap_or_default();
        let top = found.iter().map(|r| r.score).fold(0.0, f64::max);
        let current = results.iter().map(|r| r.score).fold(0.0, f64::max);
        if top > current || results.is_empty() {
            best_query = query;
            results = found;
        }
        if top >= 0.95 {
            break;
        }
    }
    let best = results
        .iter()
        .cloned()
        .max_by(|a, b| a.score.partial_cmp(&b.score).unwrap_or(std::cmp::Ordering::Equal))
        .filter(|r| r.score >= 0.45);
    Ok(SteamGuess { query: best_query, best, results })
}

/// Steam artwork URLs: (portrait cover, hero banner, header, logo).
async fn art_urls(app_id: u64) -> (Option<String>, Option<String>, Option<String>, Option<String>) {
    let input = json!({
        "ids": [{ "appid": app_id }],
        "context": { "language": "english", "country_code": "US" },
        "data_request": { "include_assets": true }
    });
    let assets = async {
        let v: Value = client()
            .get("https://api.steampowered.com/IStoreBrowseService/GetItems/v1/")
            .query(&[("input_json", input.to_string())])
            .send()
            .await
            .ok()?
            .json()
            .await
            .ok()?;
        Some(v["response"]["store_items"][0]["assets"].clone())
    }
    .await;

    match assets.filter(|a| a["asset_url_format"].is_string()) {
        Some(a) => {
            let fmt = a["asset_url_format"].as_str().unwrap_or_default().to_string();
            let url = |key: &str| {
                a[key]
                    .as_str()
                    .map(|file| format!("{CDN}{}", fmt.replace("${FILENAME}", file)))
            };
            (
                url("library_capsule_2x").or_else(|| url("library_capsule")),
                url("library_hero").or_else(|| url("hero_capsule")),
                url("header"),
                url("library_logo"),
            )
        }
        None => {
            let legacy = |file: &str| Some(format!("{CDN}steam/apps/{app_id}/{file}"));
            (
                legacy("library_600x900_2x.jpg"),
                legacy("library_hero.jpg"),
                legacy("header.jpg"),
                legacy("logo.png"),
            )
        }
    }
}

async fn fetch_image(url: Option<String>, dir: &std::path::Path, stem: &str) -> Option<String> {
    let url = url?;
    let resp = client().get(&url).send().await.ok()?.error_for_status().ok()?;
    let bytes = resp.bytes().await.ok()?;
    if bytes.len() < 512 {
        return None;
    }
    let ext = if url.split('?').next().unwrap_or("").ends_with(".png") { "png" } else { "jpg" };
    let path = dir.join(format!("{stem}.{ext}"));
    std::fs::write(&path, &bytes).ok()?;
    Some(path.display().to_string())
}

/// Store text comes with HTML entities and the odd tag; the page shows plain text.
fn plain_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut in_tag = false;
    for c in raw.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    let out = out
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&nbsp;", " ")
        .replace("&amp;", "&");
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn info_from(details: &Value) -> GameInfo {
    let strings = |v: &Value| -> Vec<String> {
        v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default()
    };
    GameInfo {
        description: plain_text(details["short_description"].as_str().unwrap_or_default()),
        developers: strings(&details["developers"]),
        release_date: details["release_date"]["date"].as_str().unwrap_or_default().to_string(),
        genres: details["genres"]
            .as_array()
            .map(|a| a.iter().filter_map(|g| g["description"].as_str().map(str::to_string)).collect())
            .unwrap_or_default(),
    }
}

/// The store page's short description, developer, release date and genres.
async fn store_info(app_id: u64) -> Option<GameInfo> {
    let v: Value = client()
        .get("https://store.steampowered.com/api/appdetails")
        .query(&[("appids", app_id.to_string()), ("l", "english".to_string()), ("cc", "US".to_string())])
        .send()
        .await
        .ok()?
        .json()
        .await
        .ok()?;
    let entry = &v[app_id.to_string()];
    (entry["success"].as_bool() == Some(true)).then(|| info_from(&entry["data"]))
}

pub fn art_dir(game_id: &str) -> PathBuf {
    paths::base().join("art").join(game_id)
}

/// Apply a Steam match: name, artwork, Steam app id and umu GAMEID.
#[tauri::command]
pub async fn steam_apply(app: AppHandle, id: String, app_id: u64, name: String) -> Result<Game, String> {
    let state = app.state::<AppState>();
    library::find_game(&state, &id)?;
    let dir = art_dir(&id);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;

    let (portrait, hero, header, logo) = art_urls(app_id).await;
    let info = store_info(app_id).await;
    let (portrait, hero, header, logo) = tokio::join!(
        fetch_image(portrait, &dir, "portrait"),
        fetch_image(hero, &dir, "hero"),
        fetch_image(header, &dir, "header"),
        fetch_image(logo, &dir, "logo"),
    );

    let _updated = {
        let mut games = state.library.lock().unwrap();
        let game = games.iter_mut().find(|g| g.id == id).ok_or("Game not found")?;
        game.name = name.trim().to_string();
        game.steam_app_id = Some(app_id);
        game.art = Some(GameArt { portrait, hero, header, logo });
        game.info = info;
        if game.umu_id.is_empty() || game.umu_id == "0" || game.umu_id.starts_with("umu-") {
            game.umu_id = format!("umu-{app_id}");
        }
        game.clone()
    };
    library::save(&state);
    library::refresh_prefix_links(&state);
    let game = library::find_game(&state, &id)?;
    emit_ui(&app, "library-changed", ());
    Ok(game)
}

/// The store details for a game that was matched before they were kept. Asked for once,
/// when its page is first opened; afterwards they come from the library.
#[tauri::command]
pub async fn steam_info(app: AppHandle, id: String) -> Result<Game, String> {
    let state = app.state::<AppState>();
    let game = library::find_game(&state, &id)?;
    let Some(app_id) = game.steam_app_id else { return Ok(game) };
    if game.info.is_some() {
        return Ok(game);
    }
    let info = store_info(app_id).await.ok_or("Steam didn't return details for this game.")?;
    {
        let mut games = state.library.lock().unwrap();
        let game = games.iter_mut().find(|g| g.id == id).ok_or("Game not found")?;
        game.info = Some(info);
    }
    library::save(&state);
    let game = library::find_game(&state, &id)?;
    emit_ui(&app, "library-changed", ());
    Ok(game)
}

/// Forget the Steam match and artwork.
#[tauri::command]
pub fn steam_clear(app: AppHandle, id: String) -> Result<Game, String> {
    let state = app.state::<AppState>();
    let _ = std::fs::remove_dir_all(art_dir(&id));
    let game = {
        let mut games = state.library.lock().unwrap();
        let game = games.iter_mut().find(|g| g.id == id).ok_or("Game not found")?;
        game.steam_app_id = None;
        game.art = None;
        game.info = None;
        if game.umu_id.starts_with("umu-") {
            game.umu_id.clear();
        }
        game.clone()
    };
    library::save(&state);
    emit_ui(&app, "library-changed", ());
    Ok(game)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_download_names() {
        assert_eq!(clean_title("Hades [FitGirl Repack]"), "Hades");
        assert_eq!(clean_title("Hollow-Knight-Silksong-SteamRIP.com"), "Hollow Knight Silksong");
        assert_eq!(clean_title("Megabonk-SteamRIP.com"), "Megabonk");
        assert_eq!(clean_title("Some_Game_v1.2.3_Build_456"), "Some Game");
        assert_eq!(clean_title("Cool Game (v2.0) - [DODI Repack]"), "Cool Game");
    }

    #[test]
    fn fuzzy() {
        assert!(similarity("Hollow Knight Silksong", "Hollow Knight: Silksong") > 0.95);
        assert!(similarity("Hades", "Hades II") < similarity("Hades", "Hades"));
        assert!(similarity("Megabonk", "MEGABONK") > 0.99);
    }

    #[test]
    fn store_details_become_plain_text() {
        assert_eq!(plain_text("Tom &amp; Jerry&#39;s <b>big</b>\n &quot;day&quot;"), "Tom & Jerry's big \"day\"");
        let v = json!({
            "short_description": "Smash &amp; grab.",
            "developers": ["A", "B"],
            "release_date": { "coming_soon": false, "date": "Sep 18, 2025" },
            "genres": [{ "id": "1", "description": "Action" }, { "id": "4", "description": "Casual" }]
        });
        let info = info_from(&v);
        assert_eq!(info.description, "Smash & grab.");
        assert_eq!(info.developers, vec!["A", "B"]);
        assert_eq!(info.release_date, "Sep 18, 2025");
        assert_eq!(info.genres, vec!["Action", "Casual"]);
        // Missing fields are empty, not an error.
        assert!(info_from(&json!({})).description.is_empty());
    }
}
