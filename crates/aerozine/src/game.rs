use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{OnceLock, RwLock};
use std::time::{Duration, SystemTime};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::model::Game;

const DIR: &str = "splash-cache";
const FRESH_MS: i64 = 24 * 60 * 60 * 1000;
const KEEP_FOR: Duration = Duration::from_secs(30 * 24 * 60 * 60);
const MAX_GAMES: usize = 200;
const MAX_MEM_GAMES: usize = 128;
const PRUNE_EVERY_MS: i64 = 10 * 60 * 1000;
const MAX_IMAGE_BYTES: u64 = 4_000_000;
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";
const TIMEOUT: Duration = Duration::from_secs(15);
const USER_AGENT: &str = concat!("Aerozine/", env!("CARGO_PKG_VERSION"));

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Stored {
    fetched_at: i64,
    #[serde(flatten)]
    game: Game,
}

type GameCache = HashMap<(PathBuf, i64), (Game, i64)>;

static MEM_CACHE: OnceLock<RwLock<GameCache>> = OnceLock::new();
static LAST_PRUNE_MS: AtomicI64 = AtomicI64::new(0);

fn mem_cache() -> &'static RwLock<GameCache> {
    MEM_CACHE.get_or_init(|| RwLock::new(HashMap::new()))
}

pub fn headshot_file(data_dir: &Path, user_id: i64) -> PathBuf {
    dir(data_dir).join(format!("user-{user_id}.png"))
}

fn dir(data_dir: &Path) -> PathBuf {
    data_dir.join(DIR)
}

fn icon_file(dir: &Path, place_id: i64) -> PathBuf {
    dir.join(format!("{place_id}-icon.png"))
}

fn banner_file(dir: &Path, place_id: i64) -> PathBuf {
    dir.join(format!("{place_id}-banner.png"))
}

pub fn cached(data_dir: &Path, place_id: i64, now_ms: i64) -> Option<(Game, bool)> {
    let key = (data_dir.to_path_buf(), place_id);
    if let Ok(guard) = mem_cache().read()
        && let Some((game, fetched_at)) = guard.get(&key)
    {
        return Some((game.clone(), now_ms.saturating_sub(*fetched_at) < FRESH_MS));
    }
    let dir = dir(data_dir);
    let stored: Stored = serde_json::from_slice(&std::fs::read(dir.join(format!("{place_id}.json"))).ok()?).ok()?;
    let (icon, banner) = (icon_file(&dir, place_id), banner_file(&dir, place_id));
    let game = Game { place_id, icon: icon.is_file().then_some(icon), banner: banner.is_file().then_some(banner), ..stored.game };
    if let Ok(mut guard) = mem_cache().write() {
        if guard.len() >= MAX_MEM_GAMES {
            guard.clear();
        }
        guard.insert(key, (game.clone(), stored.fetched_at));
    }
    Some((game, now_ms.saturating_sub(stored.fetched_at) < FRESH_MS))
}

pub async fn fetch(data_dir: &Path, place_id: i64) -> Option<Game> {
    let dir = dir(data_dir);
    let icon_path = icon_file(&dir, place_id);
    let banner_path = banner_file(&dir, place_id);
    let icon_task = async { save(place_icon(place_id).await, icon_path).await };
    let universe_task = async {
        let universe = place_universe(place_id).await?;
        let (details, votes, banner) = tokio::join!(
            details(universe),
            votes(universe),
            async { save(banner(universe).await, banner_path).await }
        );
        Some((details?, votes, banner))
    };
    let (icon, uni) = tokio::join!(icon_task, universe_task);
    let (details, votes, banner) = uni?;
    let fetched_at = crate::now_ms();
    let game = Game {
        place_id,
        name: details.name.unwrap_or_default(),
        creator: details.creator.as_ref().and_then(|c| c.name.clone()).unwrap_or_default(),
        verified: details.creator.is_some_and(|c| c.verified),
        playing: details.playing.unwrap_or_default(),
        rating_pct: votes.and_then(rating_pct),
        icon,
        banner,
    };
    if let Ok(mut guard) = mem_cache().write() {
        if guard.len() >= MAX_MEM_GAMES {
            guard.clear();
        }
        guard.insert((data_dir.to_path_buf(), place_id), (game.clone(), fetched_at));
    }
    let stored = Stored { fetched_at, game: Game { icon: None, banner: None, ..game.clone() } };
    let write_dir = dir.clone();
    if let Ok(json) = serde_json::to_vec(&stored) {
        let _ = tokio::task::spawn_blocking(move || {
            if std::fs::create_dir_all(&write_dir).is_ok()
                && let Err(e) = write_atomic(&write_dir.join(format!("{place_id}.json")), &json)
            {
                log::debug!("launch card: game not cached: {e}");
            }
            let last = LAST_PRUNE_MS.load(Ordering::Relaxed);
            if fetched_at.saturating_sub(last) >= PRUNE_EVERY_MS
                && LAST_PRUNE_MS.compare_exchange(last, fetched_at, Ordering::Relaxed, Ordering::Relaxed).is_ok()
            {
                let _ = std::thread::Builder::new().name("aerozine-game-prune".into()).spawn(move || {
                    prune(&write_dir, SystemTime::now());
                });
            }
        })
        .await;
    }
    Some(game)
}

pub async fn save(url: Option<String>, path: PathBuf) -> Option<PathBuf> {
    let url = url.filter(|u| is_rbxcdn(u))?;
    let bytes = download(&url).await?;
    if !bytes.starts_with(PNG) {
        log::debug!("launch card: an image wasn't a PNG");
        return None;
    }
    let out = path.clone();
    tokio::task::spawn_blocking(move || {
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent).ok()?;
        }
        write_atomic(&out, &bytes).inspect_err(|e| log::debug!("launch card: image not saved: {e}")).ok()?;
        Some(out)
    })
    .await
    .ok()
    .flatten()
}

#[derive(Deserialize)]
struct Data<T> {
    #[serde(default = "Vec::new")]
    data: Vec<T>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Universe {
    universe_id: Option<i64>,
}

#[derive(Deserialize)]
struct Details {
    id: Option<i64>,
    name: Option<String>,
    creator: Option<Creator>,
    playing: Option<i64>,
}

#[derive(Deserialize)]
struct Creator {
    name: Option<String>,
    #[serde(rename = "hasVerifiedBadge", default)]
    verified: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Votes {
    id: Option<i64>,
    up_votes: Option<i64>,
    down_votes: Option<i64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Thumbnail {
    target_id: Option<i64>,
    state: String,
    image_url: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Banners {
    universe_id: i64,
    #[serde(default)]
    thumbnails: Vec<Thumbnail>,
}

pub(crate) fn http() -> Option<&'static reqwest::Client> {
    static HTTP: OnceLock<Option<reqwest::Client>> = OnceLock::new();
    HTTP.get_or_init(|| {
        reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .timeout(TIMEOUT)
            .tcp_nodelay(true)
            .pool_idle_timeout(Duration::from_secs(90))
            .http2_keep_alive_interval(Duration::from_secs(30))
            .http2_keep_alive_while_idle(true)
            .build()
            .inspect_err(|e| log::warn!("launch card: no HTTP client: {e}"))
            .ok()
    })
    .as_ref()
}

async fn get<T: DeserializeOwned>(url: &str) -> Option<T> {
    let resp = http()?.get(url).send().await.inspect_err(|e| log::debug!("launch card: {e}")).ok()?;
    if !resp.status().is_success() {
        log::debug!("launch card: HTTP {} from {}", resp.status().as_u16(), url.split('?').next().unwrap_or_default());
        return None;
    }
    resp.json().await.inspect_err(|e| log::debug!("launch card: unexpected reply: {e}")).ok()
}

async fn download(url: &str) -> Option<Vec<u8>> {
    let mut resp = http()?.get(url).send().await.ok()?.error_for_status().ok()?;
    if resp.content_length().is_some_and(|n| n > MAX_IMAGE_BYTES) {
        return None;
    }
    let mut out = Vec::with_capacity(resp.content_length().unwrap_or(0).min(MAX_IMAGE_BYTES) as usize);
    while let Some(chunk) = resp.chunk().await.ok()? {
        if (out.len() + chunk.len()) as u64 > MAX_IMAGE_BYTES {
            return None;
        }
        out.extend_from_slice(&chunk);
    }
    Some(out)
}

async fn place_universe(place_id: i64) -> Option<i64> {
    if place_id <= 0 {
        return None;
    }
    get::<Universe>(&format!("https://apis.roblox.com/universes/v1/places/{place_id}/universe")).await?.universe_id
}

async fn details(universe: i64) -> Option<Details> {
    get::<Data<Details>>(&format!("https://games.roblox.com/v1/games?universeIds={universe}")).await?.data.into_iter().find(|g| g.id == Some(universe))
}

async fn votes(universe: i64) -> Option<(i64, i64)> {
    let rows = get::<Data<Votes>>(&format!("https://games.roblox.com/v1/games/votes?universeIds={universe}")).await?;
    rows.data.into_iter().find(|r| r.id == Some(universe)).map(|r| (r.up_votes.unwrap_or(0), r.down_votes.unwrap_or(0)))
}

async fn place_icon(place_id: i64) -> Option<String> {
    let url = format!("https://thumbnails.roblox.com/v1/places/gameicons?placeIds={place_id}&returnPolicy=PlaceHolder&size=512x512&format=Png&isCircular=false");
    get::<Data<Thumbnail>>(&url).await?.data.into_iter().find(|t| t.target_id == Some(place_id) && t.state == "Completed")?.image_url
}

async fn banner(universe: i64) -> Option<String> {
    let url = format!("https://thumbnails.roblox.com/v1/games/multiget/thumbnails?universeIds={universe}&countPerUniverse=1&defaults=true&size=768x432&format=Png&isCircular=false");
    let row = get::<Data<Banners>>(&url).await?.data.into_iter().find(|r| r.universe_id == universe)?;
    row.thumbnails.into_iter().find(|t| t.state == "Completed")?.image_url
}

fn is_rbxcdn(url: &str) -> bool {
    reqwest::Url::parse(url).is_ok_and(|u| u.scheme() == "https" && u.host_str().is_some_and(|h| h.ends_with(".rbxcdn.com")))
}

pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    static TMP_SEQ: AtomicU64 = AtomicU64::new(1);
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let ext = format!("tmp-{}-{seq}", std::process::id());
    let tmp = path.with_extension(ext);
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(tmp, path)
}

fn rating_pct((up, down): (i64, i64)) -> Option<u8> {
    let (up, down) = (i128::from(up), i128::from(down));
    let total = Some(up + down).filter(|&t| t > 0 && up >= 0 && down >= 0)?;
    u8::try_from((up * 100 + total / 2) / total).ok()
}

fn prune(dir: &Path, now: SystemTime) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let mut games: Vec<(SystemTime, i64)> = entries
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let place = e.file_name().to_str()?.strip_suffix(".json")?.parse().ok()?;
            Some((e.metadata().ok()?.modified().ok()?, place))
        })
        .collect();
    games.sort_unstable_by_key(|&(at, _)| std::cmp::Reverse(at));
    for (i, (at, place)) in games.into_iter().enumerate() {
        if i >= MAX_GAMES || now.duration_since(at).is_ok_and(|age| age > KEEP_FOR) {
            for f in [dir.join(format!("{place}.json")), icon_file(dir, place), banner_file(dir, place)] {
                let _ = std::fs::remove_file(f);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    fn temp() -> PathBuf {
        let d = std::env::temp_dir().join(format!("aerozine-card-{}-{}", std::process::id(), NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
        std::fs::create_dir_all(dir(&d)).unwrap();
        d
    }

    #[test]
    fn rating_rounds_and_ignores_no_votes() {
        assert_eq!(rating_pct((0, 0)), None);
        assert_eq!(rating_pct((1, 0)), Some(100));
        assert_eq!(rating_pct((2, 1)), Some(67));
        assert_eq!(rating_pct((1, 2)), Some(33));
        assert_eq!(rating_pct((-1, 2)), None);
        assert_eq!(rating_pct((i64::MAX, 0)), Some(100), "no overflow");
    }

    #[test]
    fn cache_reads_back_with_only_the_images_that_exist() {
        let d = temp();
        let game = Game { place_id: 7, name: "Game".into(), creator: "Maker".into(), verified: true, playing: 12, rating_pct: Some(91), icon: None, banner: None };
        let json = serde_json::to_vec(&Stored { fetched_at: 1_000, game: game.clone() }).unwrap();
        std::fs::write(dir(&d).join("7.json"), json).unwrap();
        std::fs::write(icon_file(&dir(&d), 7), PNG).unwrap();
        let (read, fresh) = cached(&d, 7, 1_000 + FRESH_MS - 1).unwrap();
        assert!(fresh);
        assert_eq!(read, Game { icon: Some(icon_file(&dir(&d), 7)), ..game });
        assert!(!cached(&d, 7, 1_000 + FRESH_MS).unwrap().1, "a day old");
        assert!(cached(&d, 8, 0).is_none());
        std::fs::write(dir(&d).join("9.json"), b"{broken").unwrap();
        assert!(cached(&d, 9, 0).is_none());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn only_roblox_cdn_images_are_downloaded() {
        assert!(is_rbxcdn("https://tr.rbxcdn.com/abc/512/512/Image/Png"));
        assert!(!is_rbxcdn("http://tr.rbxcdn.com/abc"));
        assert!(!is_rbxcdn("https://rbxcdn.com.evil.example/abc"));
        assert!(!is_rbxcdn("https://evil.example/tr.rbxcdn.com"));
    }

    #[test]
    fn prune_drops_old_games_and_their_images() {
        let d = temp();
        let dir = dir(&d);
        for place in [1, 2] {
            std::fs::write(dir.join(format!("{place}.json")), b"{}").unwrap();
            std::fs::write(icon_file(&dir, place), PNG).unwrap();
        }
        std::fs::write(dir.join("notes.txt"), b"x").unwrap();
        prune(&dir, SystemTime::now() + KEEP_FOR + Duration::from_secs(60));
        assert!(!dir.join("1.json").exists() && !icon_file(&dir, 1).exists());
        assert!(dir.join("notes.txt").exists(), "only cache files");
        let _ = std::fs::remove_dir_all(d);
    }
}
