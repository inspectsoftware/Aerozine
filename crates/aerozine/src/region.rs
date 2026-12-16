use std::collections::BTreeSet;
use std::net::Ipv4Addr;
use std::path::Path;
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

#[derive(Serialize, Deserialize, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
struct Cache {
    table: Table,
    fetched_at: i64,
    reported: BTreeSet<u32>,
}

pub async fn name(data_dir: &Path, id: u32, server: Option<Ipv4Addr>, now_ms: i64) -> Option<String> {
    let path = data_dir.join(FILE);
    let mut cache: Cache = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let mut changed = false;
    if due(&cache, id, now_ms)
        && let Some(table) = fetch().await
    {
        (cache.table, cache.fetched_at, changed) = (table, now_ms, true);
    }
    let found = lookup(&cache.table, id);
    if found.is_none() && !cache.reported.contains(&id) && report(id, server).await {
        cache.reported.insert(id);
        changed = true;
    }
    if changed && let Err(e) = serde_json::to_vec(&cache).map_err(std::io::Error::other).and_then(|b| write_atomic(&path, &b)) {
        log::debug!("launch card: the region table wasn't saved: {e}");
    }
    found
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
}
