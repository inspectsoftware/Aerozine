use std::collections::{BTreeSet, HashMap};
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::game::{http, write_atomic};

const TABLE_URL: &str = "https://aerozine-geo.roalt-counterlive.workers.dev/v1/datacenters";
const SEEN_URL: &str = "https://aerozine-geo.roalt-counterlive.workers.dev/v1/datacenters/seen";
const FILE: &str = "geo.json";
const TIMEOUT: Duration = Duration::from_secs(4);
const DAY_MS: i64 = 24 * 60 * 60 * 1000;
const WEEK_MS: i64 = 7 * DAY_MS;

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
struct Table {
    version: String,
    entries: Vec<Entry>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Entry {
    ids: Vec<u32>,
    city: String,
    region: String,
    country: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
struct Cache {
    table: Table,
    fetched_at: i64,
    reported: BTreeSet<u32>,
}

struct Loaded {
    cache: Cache,
    index: HashMap<u32, String>,
}

impl Loaded {
    fn from_cache(cache: Cache) -> Self {
        let mut index = HashMap::new();
        for e in &cache.table.entries {
            let label = format!("{}, {}", e.city, e.country);
            for &id in &e.ids {
                index.insert(id, label.clone());
            }
        }
        Self { cache, index }
    }
}

static MEM: OnceLock<RwLock<HashMap<PathBuf, Loaded>>> = OnceLock::new();

fn mem() -> &'static RwLock<HashMap<PathBuf, Loaded>> {
    MEM.get_or_init(|| RwLock::new(HashMap::new()))
}

pub async fn name(data_dir: &Path, id: u32, server: Option<Ipv4Addr>, now_ms: i64) -> Option<String> {
    let path = data_dir.join(FILE);
    if let Ok(guard) = mem().read()
        && let Some(loaded) = guard.get(&path)
        && !due_loaded(loaded, id, now_ms)
    {
        if let Some(found) = loaded.index.get(&id) {
            return Some(found.clone());
        }
        if loaded.cache.reported.contains(&id) {
            return None;
        }
    }

    let mut cache = {
        let existing = mem().read().ok().and_then(|g| g.get(&path).map(|l| l.cache.clone()));
        match existing {
            Some(c) => c,
            None => std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default(),
        }
    };

    let mut changed = false;
    if due(&cache, id, now_ms)
        && let Some(table) = fetch().await
    {
        (cache.table, cache.fetched_at, changed) = (table, now_ms, true);
    }

    let loaded = Loaded::from_cache(cache.clone());
    let found = loaded.index.get(&id).cloned();
    let should_report = found.is_none() && !cache.reported.contains(&id);

    if let Ok(mut guard) = mem().write() {
        if guard.len() >= 16 {
            guard.clear();
        }
        guard.insert(path.clone(), loaded);
    }

    if changed {
        let save_path = path.clone();
        let save_cache = cache.clone();
        tokio::task::spawn_blocking(move || save_disk(&save_path, &save_cache));
    }

    if should_report {
        let rep_path = path;
        tokio::spawn(async move {
            if report(id, server).await {
                let updated = {
                    if let Ok(mut guard) = mem().write()
                        && let Some(loaded) = guard.get_mut(&rep_path)
                    {
                        loaded.cache.reported.insert(id);
                        Some(loaded.cache.clone())
                    } else {
                        None
                    }
                };
                if let Some(c) = updated {
                    let _ = tokio::task::spawn_blocking(move || save_disk(&rep_path, &c)).await;
                }
            }
        });
    }

    found
}

fn save_disk(path: &Path, cache: &Cache) {
    if let Err(e) = serde_json::to_vec(cache).map_err(std::io::Error::other).and_then(|b| write_atomic(path, &b)) {
        log::debug!("launch card: the region table wasn't saved: {e}");
    }
}

fn due_loaded(loaded: &Loaded, id: u32, now_ms: i64) -> bool {
    let age = now_ms - loaded.cache.fetched_at;
    loaded.cache.table.entries.is_empty() || age > WEEK_MS || (age > DAY_MS && !loaded.index.contains_key(&id))
}

fn due(cache: &Cache, id: u32, now_ms: i64) -> bool {
    let age = now_ms - cache.fetched_at;
    cache.table.entries.is_empty() || age > WEEK_MS || (age > DAY_MS && lookup(&cache.table, id).is_none())
}

fn lookup(table: &Table, id: u32) -> Option<String> {
    table.entries.iter().find(|e| e.ids.contains(&id)).map(|e| format!("{}, {}", e.city, e.country))
}

fn prefix(server: Ipv4Addr) -> String {
    let [a, b, c, _] = server.octets();
    format!("{a}.{b}.{c}.0/24")
}

async fn fetch() -> Option<Table> {
    let resp = http()?.get(TABLE_URL).timeout(TIMEOUT).send().await.inspect_err(|e| log::debug!("launch card: no region table: {e}")).ok()?;
    resp.error_for_status().ok()?.json().await.inspect_err(|e| log::debug!("launch card: unexpected region table: {e}")).ok()
}

async fn report(id: u32, server: Option<Ipv4Addr>) -> bool {
    let Some(http) = http() else { return false };
    let body = serde_json::json!({ "id": id, "prefix": server.map(prefix) });
    http.post(SEEN_URL).timeout(TIMEOUT).json(&body).send().await.is_ok_and(|r| r.status().is_success())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table() -> Table {
        Table { version: "1".into(), entries: vec![Entry { ids: vec![25_960, 7], city: "London".into(), region: "Europe".into(), country: "GB".into() }] }
    }

    #[test]
    fn a_known_id_reads_as_city_and_country() {
        assert_eq!(lookup(&table(), 25_960).as_deref(), Some("London, GB"));
        assert_eq!(lookup(&table(), 7).as_deref(), Some("London, GB"));
        assert_eq!(lookup(&table(), 8), None);
        assert_eq!(lookup(&Table::default(), 25_960), None);
    }

    #[test]
    fn the_table_refreshes_weekly_or_daily_for_an_unknown_id() {
        let cache = Cache { table: table(), fetched_at: 0, reported: BTreeSet::new() };
        assert!(due(&Cache::default(), 25_960, 1), "never fetched");
        assert!(!due(&cache, 25_960, 2 * DAY_MS));
        assert!(due(&cache, 25_960, WEEK_MS + 1));
        assert!(!due(&cache, 8, DAY_MS - 1));
        assert!(due(&cache, 8, DAY_MS + 1));
    }

    #[test]
    fn only_the_servers_slash_24_is_sent() {
        assert_eq!(prefix(Ipv4Addr::new(128, 116, 31, 33)), "128.116.31.0/24");
    }

    #[test]
    fn the_cache_reads_the_workers_table_shape() {
        let json = include_str!("../../../server/geo/datacenters.json");
        let t: Table = serde_json::from_str(json).unwrap();
        assert_eq!(lookup(&t, 25_960).as_deref(), Some("London, GB"));
        let old: Cache = serde_json::from_str(r#"{"fetchedAt":5}"#).unwrap();
        assert_eq!(old.fetched_at, 5);
    }

    #[tokio::test]
    async fn cached_and_unknown_lookups_return_without_blocking() {
        let dir = std::env::temp_dir().join(format!("aerozine-e13-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let now = crate::now_ms();
        let cache = Cache { table: table(), fetched_at: now, reported: BTreeSet::new() };
        std::fs::write(dir.join(FILE), serde_json::to_vec(&cache).unwrap()).unwrap();
        let t0 = std::time::Instant::now();
        let hit = name(&dir, 25_960, None, now).await;
        let miss = name(&dir, 999_999, Some(Ipv4Addr::new(128, 116, 31, 33)), now).await;
        let elapsed = t0.elapsed();
        assert_eq!(hit.as_deref(), Some("London, GB"));
        assert_eq!(miss, None);
        assert!(elapsed < Duration::from_millis(50), "lookup blocked for {elapsed:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
