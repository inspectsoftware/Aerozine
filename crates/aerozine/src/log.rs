// Logs can contain the launch ticket (`gameinfo:`): lines are parsed and dropped, never stored or logged.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Debug, Default, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct LogFacts {
    pub browser_tracker_id: Option<i64>,
    pub job_id: Option<String>,
    pub place_id: Option<i64>,
    pub user_id: Option<i64>,
    pub in_game: bool,
    pub teleporting: bool,
    pub disconnected: bool,
    pub left: bool,
    pub reason: Option<String>,
    pub challenged: bool,
    pub auth_failed: bool,
    pub replaced: bool,
    pub adapter: Option<String>,
    pub marks: LaunchMarks,
    signalled: bool,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct LaunchMarks {
    pub clicked_at: Option<i64>,
    pub booted_at: Option<i64>,
    pub finding_at: Option<i64>,
    pub joining_at: Option<i64>,
    pub connected_at: Option<i64>,
    pub datacenter_id: Option<u32>,
    pub server: Option<std::net::Ipv4Addr>,
}

const CLICKED: &str = "WebClickELT browserEpoch ";
const BOOTED: &str = "All PreDM modules completed";
const FINDING: &str = "Launching experience at ";
const DATACENTER: &str = "DatacenterId=";
const UDMUX: &str = "UDMUX Address = ";
const CONNECTED: &str = "Connection accepted from ";

const SINCE_SLACK: Duration = Duration::from_secs(5);
const HEAD_BYTES: u64 = 1024 * 1024;
const USER_HEAD_BYTES: u64 = 4 * 1024 * 1024;

const JOINING: &str = "! Joining game '";
pub const SENSITIVE: [&str; 7] = ["gameinfo", "ticket", "placelauncher", "roblosecurity", "cookie", "accesscode", "linkcode"];
// As Bloxstrap reads it (`ActivityWatcher.cs`); not seen in a log here yet.
const TELEPORT: &str = "UgcExperienceController: doTeleport";
// Not `[DFLog::NetworkClient] Client:Disconnect`: Roblox logs it too when a move to another server works.
const DISCONNECTS: [&str; 7] = [
    // Roblox's only line when a game drops the client ("Disconnected from game, please reconnect").
    "Client has been disconnected with reason",
    "Disconnection Notification",
    "Lost connection with reason",
    "Time to disconnect replication data",
    "Sending disconnect with reason",
    "Disconnected from server for reason",
    "Connection closed by server",
];

// Roblox's error 403 dialog as players report it; not seen in a log yet.
const AUTH_FAILED: [&str; 3] = ["encountered during authentication", "Error Code: 403", "WebLogin authentication failure"];

// Reasons 285 (DisconnectClientInitiated: Leave) and 273 (the same account launched elsewhere).
fn client_initiated(line: &str) -> bool {
    let msg = line.find(" [").map_or(line, |i| &line[i..]);
    ["DisconnectClientInitiated", "Same account launched", "DuplicateLogin"].iter().any(|m| msg.contains(m))
        || msg.split(|c: char| !c.is_ascii_digit()).any(|n| n == "285" || n == "273")
}

pub fn find_log(dir: &Path, browser_tracker_id: i64, since: SystemTime) -> Option<PathBuf> {
    find_log_in(&player_logs(dir), browser_tracker_id, since)
}

pub fn find_log_cached(
    dir: &Path,
    browser_tracker_id: i64,
    since: SystemTime,
    checked: &mut std::collections::HashMap<PathBuf, u64>,
) -> Option<PathBuf> {
    let logs = player_logs(dir);
    for path in newest_since(&logs, since, &[]) {
        let len = std::fs::metadata(path).map_or(0, |m| m.len());
        if checked.get(path).copied() == Some(len) && len >= 64 * 1024 {
            continue;
        }
        if names_tracker(path, browser_tracker_id) {
            return Some(path.clone());
        }
        checked.insert(path.clone(), len);
    }
    None
}

pub struct PlayerLog {
    path: PathBuf,
    modified: SystemTime,
    created: Option<SystemTime>,
}

pub fn player_logs(dir: &Path) -> Vec<PlayerLog> {
    let Ok(entries) = std::fs::read_dir(dir).inspect_err(|e| {
        static ONCE: std::sync::Once = std::sync::Once::new();
        if e.kind() != std::io::ErrorKind::NotFound {
            ONCE.call_once(|| log::warn!("Roblox logs folder unreadable: {e}"));
        }
    }) else {
        return Vec::new();
    };
    entries
        .filter_map(|e| e.ok())
        .filter(is_player_log)
        .filter_map(|e| {
            let m = e.metadata().ok()?;
            Some(PlayerLog { path: e.path(), modified: m.modified().ok()?, created: m.created().ok() })
        })
        .collect()
}

fn newest_since<'a>(logs: &'a [PlayerLog], since: SystemTime, exclude: &[PathBuf]) -> impl Iterator<Item = &'a PathBuf> {
    let since = since.checked_sub(SINCE_SLACK).unwrap_or(UNIX_EPOCH);
    let mut candidates: Vec<&PlayerLog> = logs
        .iter()
        // A browser's Play links all carry the same tracker id.
        .filter(|l| l.modified >= since && l.created.is_none_or(|c| c >= since) && !exclude.contains(&l.path))
        .collect();
    candidates.sort_by_key(|l| std::cmp::Reverse(l.modified));
    candidates.into_iter().map(|l| &l.path)
}

pub fn find_log_in(logs: &[PlayerLog], browser_tracker_id: i64, since: SystemTime) -> Option<PathBuf> {
    newest_since(logs, since, &[]).find(|p| names_tracker(p, browser_tracker_id)).cloned()
}

pub fn find_log_by_user(
    logs: &[PlayerLog],
    user_id: i64,
    since: SystemTime,
    exclude: &[PathBuf],
    exclude_btids: &[i64],
) -> Option<PathBuf> {
    newest_since(logs, since, exclude).find(|p| names_user(p, user_id, exclude_btids)).cloned()
}

fn names_user(path: &Path, user_id: i64, exclude_btids: &[i64]) -> bool {
    let mut head = Vec::new();
    if open_shared(path).and_then(|f| f.take(USER_HEAD_BYTES).read_to_end(&mut head)).is_err() {
        return false;
    }
    let text = String::from_utf8_lossy(&head);
    let mut matched = false;
    for line in text.lines() {
        if let Some(btid) = tracker_id(line)
            && exclude_btids.contains(&btid)
        {
            return false;
        }
        if line.contains("[FLog::GameJoinLoadTime] Report game_join_loadtime:") && number_after(line, "userid:") == Some(user_id) {
            matched = true;
        }
    }
    matched
}

fn is_player_log(e: &std::fs::DirEntry) -> bool {
    let name = e.file_name();
    let name = name.to_string_lossy();
    name.contains("_Player_") && !name.contains("_CrashHandler_")
}

pub fn log_started_at(dir: &Path, start: u64, skew: u64) -> Option<PathBuf> {
    std::fs::read_dir(dir)
        .ok()?
        .filter_map(|e| e.ok())
        .filter(is_player_log)
        .filter_map(|e| Some((e.metadata().ok()?.created().ok()?.duration_since(UNIX_EPOCH).ok()?.as_secs().abs_diff(start), e.path())))
        .filter(|&(d, _)| d <= skew)
        .min_by_key(|&(d, _)| d)
        .map(|(_, p)| p)
}

fn names_tracker(path: &Path, browser_tracker_id: i64) -> bool {
    let mut head = Vec::new();
    if open_shared(path).and_then(|f| f.take(HEAD_BYTES).read_to_end(&mut head)).is_err() {
        return false;
    }
    String::from_utf8_lossy(&head).lines().any(|l| tracker_id(l) == Some(browser_tracker_id))
}

const MAX_READ_BYTES: u64 = 16 << 20;

pub fn read_new(path: &Path, offset: u64, facts: &mut LogFacts, on_problem: impl FnMut(&str, usize)) -> std::io::Result<u64> {
    read_new_capped(path, offset, MAX_READ_BYTES, facts, on_problem)
}

pub fn read_new_file(
    f: &mut File,
    offset: u64,
    buf: &mut Vec<u8>,
    facts: &mut LogFacts,
    on_problem: impl FnMut(&str, usize),
) -> std::io::Result<u64> {
    read_new_from_handle(f, offset, MAX_READ_BYTES, buf, facts, on_problem)
}

fn read_new_capped(
    path: &Path,
    offset: u64,
    max_bytes: u64,
    facts: &mut LogFacts,
    on_problem: impl FnMut(&str, usize),
) -> std::io::Result<u64> {
    let mut f = open_shared(path)?;
    let mut buf = Vec::new();
    read_new_from_handle(&mut f, offset, max_bytes, &mut buf, facts, on_problem)
}

fn read_new_from_handle(
    f: &mut File,
    offset: u64,
    max_bytes: u64,
    buf: &mut Vec<u8>,
    facts: &mut LogFacts,
    mut on_problem: impl FnMut(&str, usize),
) -> std::io::Result<u64> {
    let len = f.metadata()?.len();
    let mut offset = if len < offset { 0 } else { offset };
    if len == offset {
        return Ok(offset);
    }
    let skipped = len.saturating_sub(offset) > max_bytes;
    if skipped {
        offset = len.saturating_sub(max_bytes);
    }
    f.seek(SeekFrom::Start(offset))?;
    buf.clear();
    (&*f).take(max_bytes).read_to_end(buf)?;
    let Some(end) = buf.iter().rposition(|&b| b == b'\n') else { return Ok(offset) };
    let start = if skipped {
        match buf[..end].iter().position(|&b| b == b'\n') {
            Some(first) => first + 1,
            None => return Ok(offset + end as u64 + 1),
        }
    } else {
        0
    };
    let mut problems: Vec<(String, usize)> = Vec::new();
    let mut seen: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for line in buf[start..end].split(|&b| b == b'\n') {
        let line = String::from_utf8_lossy(line);
        if let Some(p) = problem_of(&line).or_else(|| update_line(&line)) {
            match seen.get(p) {
                Some(&i) => problems[i].1 += 1,
                None if problems.len() < MAX_PROBLEMS => {
                    seen.insert(p.to_owned(), problems.len());
                    problems.push((p.to_owned(), 1));
                }
                None => {}
            }
        }
        parse_line(&line, facts);
    }
    problems.iter().for_each(|(p, n)| on_problem(p, *n));
    Ok(offset + end as u64 + 1)
}

const MAX_PROBLEMS: usize = 100;

pub fn problem_of(line: &str) -> Option<&str> {
    let start = line.find('[')?;
    let tag = &line[start + 1..start + line[start..].find(']')?];
    if !(tag.ends_with("Error") || tag.ends_with("Warning")) {
        return None;
    }
    let lower = line.to_ascii_lowercase();
    if SENSITIVE.iter().any(|w| lower.contains(w)) || lower.contains("http") {
        return None;
    }
    let rest = line[start..].trim_end();
    Some(&rest[..rest.char_indices().nth(300).map_or(rest.len(), |(i, _)| i)])
}

fn update_line(line: &str) -> Option<&str> {
    const MARKS: [&str; 3] = ["RobloxChannel has been set to ", "Update check thread: updateRequired ", "Update mode is chosen as "];
    if !MARKS.iter().any(|m| line.contains(m)) {
        return None;
    }
    Some(line[line.find('[')?..].trim_end())
}

pub fn parse_line(line: &str, facts: &mut LogFacts) {
    // Game scripts write tagged lines too, and the real join line is an Output line: it only counts before a game runs.
    let tag = first_tag(line);
    let joining = line.find(JOINING).filter(|_| matches!(tag, None | Some("FLog::Output")));
    if !facts.in_game && joining.is_none() && mark_launch(line, tag, &mut facts.marks) {
        return;
    }
    if !facts.in_game && AUTH_FAILED.iter().any(|m| line.contains(m)) {
        facts.auth_failed = true;
        return;
    }
    if !facts.in_game && let Some(id) = tracker_id(line) {
        facts.browser_tracker_id = Some(id);
        return;
    }
    if matches!(tag, Some("FLog::Output" | "FLog::Warning" | "FLog::Error")) && joining.is_none() {
        return;
    }
    if joining.is_some() && facts.in_game && !facts.teleporting && !facts.disconnected {
        return;
    }
    if let Some(name) = adapter_of(line) {
        facts.adapter = Some(name);
        return;
    }
    if let Some(id) = tracker_id(line) {
        facts.browser_tracker_id = Some(id);
    } else if let Some(i) = joining {
        if let Some((job, rest)) = line[i + JOINING.len()..].split_once('\'')
            && is_guid(job)
        {
            facts.job_id = Some(job.to_owned());
            facts.place_id = number_after(rest, " place ");
            first(&mut facts.marks.joining_at, line_ms(line));
            facts.in_game = false;
            facts.teleporting = false;
            facts.disconnected = false;
            facts.left = false;
            facts.auth_failed = false;
            facts.reason = None;
        }
    } else if line.contains("[FLog::Network] Replicator created")
        || line.contains("[FLog::Network] serverId:")
        || line.contains("[cordial] game: joined place")
    {
        facts.in_game = true;
        if let Some(id) = number_after(line, "joined place ")
            && id > 0
        {
            facts.place_id = Some(id);
        }
    } else if line.contains("[cordial] game: left") {
        facts.disconnected = true;
        facts.left = true;
    } else if facts.in_game && line.contains(TELEPORT) {
        facts.teleporting = true;
    } else if let Some(m) = DISCONNECTS.iter().find(|m| line.contains(*m)) {
        facts.disconnected = true;
        facts.left |= client_initiated(line);
        if !facts.reason.as_deref().is_some_and(names_reason) {
            facts.reason = reason_of(line, m).or(facts.reason.take());
        }
    } else if line.contains("challengedByGcs") {
        facts.challenged = true;
    } else if line.contains("[FLog::GameJoinLoadTime] Report game_join_loadtime:") {
        if let Some(id) = number_after(line, "userid:") {
            facts.user_id = Some(id);
        }
    } else if line.contains("EventWaitResultUpdate") {
        facts.signalled = true;
    } else if line.contains("Received close main window request") && facts.signalled {
        facts.replaced = true;
    }
}

fn mark_launch(line: &str, tag: Option<&str>, m: &mut LaunchMarks) -> bool {
    if tag == Some("FLog::Output") {
        let clicked = number_after(line, CLICKED);
        first(&mut m.clicked_at, clicked);
        return clicked.is_some();
    }
    if line.contains(BOOTED) {
        first(&mut m.booted_at, line_ms(line));
    } else if line.contains(FINDING) {
        first(&mut m.finding_at, line_ms(line));
    } else if let Some(id) = number_after(line, DATACENTER) {
        first(&mut m.datacenter_id, u32::try_from(id).ok());
    } else if let Some(i) = line.find(UDMUX) {
        let rest = &line[i + UDMUX.len()..];
        first(&mut m.server, rest[..rest.find(',').unwrap_or(rest.len())].trim().parse().ok());
    } else if line.contains(CONNECTED) {
        first(&mut m.connected_at, line_ms(line));
    } else {
        return false;
    }
    true
}

fn first<T>(slot: &mut Option<T>, value: Option<T>) {
    if slot.is_none() {
        *slot = value;
    }
}

fn line_ms(line: &str) -> Option<i64> {
    let stamp = line.get(..line.find(',')?)?;
    let at = time::OffsetDateTime::parse(stamp, &time::format_description::well_known::Rfc3339).ok()?;
    i64::try_from(at.unix_timestamp_nanos() / 1_000_000).ok()
}

const ADAPTER: &str = "[FLog::Graphics] D3D11 Adapter: ";
const METAL_ADAPTER: &str = "[FLog::Graphics] Metal Device: ";

fn adapter_of(line: &str) -> Option<String> {
    let name = line
        .find(ADAPTER)
        .map(|i| &line[i + ADAPTER.len()..])
        .or_else(|| line.find(METAL_ADAPTER).map(|i| &line[i + METAL_ADAPTER.len()..]))?
        .trim();
    (!name.is_empty() && !name.starts_with("Vendor ")).then(|| name.chars().take(128).collect())
}

fn first_tag(line: &str) -> Option<&str> {
    let start = line.find('[')?;
    Some(&line[start + 1..start + line[start..].find(']')?])
}

fn reason_of(line: &str, marker: &str) -> Option<String> {
    let rest = &line[line.find(marker)?..];
    let end = rest.find(|c: char| !(c.is_ascii_alphanumeric() || " .,:;()_-".contains(c))).unwrap_or(rest.len());
    let text: String = rest[..end].trim_end().chars().take(160).collect();
    (!text.is_empty()).then_some(text)
}

fn names_reason(text: &str) -> bool {
    text.to_ascii_lowercase().contains("reason")
}

fn tracker_id(line: &str) -> Option<i64> {
    const MARKERS: [&str; 3] = ["websiteBTId is ", "BTID is overriden to ", "web browserTrackerId = ["];
    MARKERS.iter().find_map(|m| number_after(line, m))
}

fn number_after(line: &str, marker: &str) -> Option<i64> {
    let rest = &line[line.find(marker)? + marker.len()..];
    let end = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
    rest[..end].parse().ok()
}

fn is_guid(s: &str) -> bool {
    s.len() == 36 && s.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
}

pub(crate) fn open_shared(path: &Path) -> std::io::Result<File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::share_mode(&mut options, 0x1 | 0x2 | 0x4);
    options.open(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::io::Write;

    const BTID: i64 = 7_351_204_118;
    const JOB: &str = "0d6c3f4e-5b2a-4c1d-9e8f-7a6b5c4d3e2f";
    const PLACE: i64 = 920_587_237;
    const USER: i64 = 261;

    fn samples() -> HashMap<String, String> {
        let path = format!("{}/fixtures/multiinstance-log-line-samples.json", env!("CARGO_MANIFEST_DIR"));
        let json: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        json["markers"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(k, v)| {
                let line = v["line"]
                    .as_str()
                    .unwrap()
                    .replace("<BTID>", &BTID.to_string())
                    .replace("<JOBID>", JOB)
                    .replace("<PLACEID>", &PLACE.to_string())
                    .replace("<USERID>", &USER.to_string())
                    .replace("<UNIVERSEID>", "1069")
                    .replace("<SID>", "a1b2c3d4-0000-4000-8000-000000000000")
                    .replace("<T>", "1760864884.514");
                (k.clone(), line)
            })
            .collect()
    }

    fn parsed(lines: &[&str]) -> LogFacts {
        let mut f = LogFacts::default();
        for l in lines {
            parse_line(l, &mut f);
        }
        f
    }

    fn line(msg: &str) -> String {
        format!("2026-10-19T09:08:03.437Z,0.437181,0a50,6,Info {msg}\n")
    }

    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("aerozine-log-{}-{}", std::process::id(), NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn reads_the_launch_marks_in_order() {
        let log = [
            "2026-12-15T14:29:35.203Z,0.203339,227c,6,Warning [FLog::Output] WebClickELT browserEpoch 1797344974013",
            "2026-12-15T14:29:35.203Z,0.203339,227c,6,Warning [FLog::Output] WebClickELT localEpoch 1797344976000",
            "2026-12-15T14:29:35.446Z,0.446475,39b4,6,Warning [FLog::RobloxStarter] All PreDM modules completed",
            "2026-12-15T14:29:35.733Z,0.733230,227c,6,Warning [FLog::DataModelStarterModule] Launching experience at 78828428055974",
            "2026-12-15T14:29:37.745Z,2.745608,502c,6 [FLog::Output] ! Joining game 'd7a91757-7556-41ca-b524-8de15a60548e' place 78828428055974 at 10.34.8.10",
            "2026-12-15T14:29:37.749Z,2.749587,4634,6,Info [DFLog::NetworkClient] Transport selection: useRbxTransportEnabled=true, selectedTransport=RbxTransport, rccPort=52375, DatacenterId=25960",
            "2026-12-15T14:29:37.749Z,2.749587,4634,7 [FLog::Network] UDMUX Address = 128.116.31.33, Port = 49600 | RCC Server Address = 10.34.8.10, Port = 49600",
            "2026-12-15T14:29:37.934Z,2.934210,4634,6,Info [DFLog::NetworkClient] Connection accepted from 128.116.31.33|49600",
            "2026-12-15T14:29:37.937Z,2.937219,4634,7 [FLog::Network] Replicator created for player 128.116.31.33|49600",
            "2026-12-15T14:40:00.000Z,9.0,4634,6,Info [DFLog::NetworkClient] Transport selection: DatacenterId=388",
            "2026-12-15T14:40:00.100Z,9.1,4634,6,Info [DFLog::NetworkClient] Connection accepted from 128.116.1.1|49600",
        ];
        let f = parsed(&log);
        let m = f.marks;
        assert_eq!(m.clicked_at, Some(1_797_344_974_013));
        assert_eq!(m.booted_at, Some(1_797_344_975_446));
        assert_eq!(m.finding_at, Some(1_797_344_975_733));
        assert_eq!(m.joining_at, Some(1_797_344_977_745));
        assert_eq!(m.datacenter_id, Some(25960), "the first server's, not a later one's");
        assert_eq!(m.server, Some(std::net::Ipv4Addr::new(128, 116, 31, 33)));
        assert_eq!(m.connected_at, Some(1_797_344_977_934));
        assert!(f.in_game);
        assert_eq!(f.place_id, Some(78_828_428_055_974));
    }

    #[test]
    fn a_game_cant_fake_launch_marks() {
        let f = parsed(&[
            "2026-12-15T14:29:35.446Z,0.4,39b4,6,Warning [FLog::Output] All PreDM modules completed",
            "2026-12-15T14:29:35.446Z,0.4,39b4,6,Warning [FLog::Output] Connection accepted from 1.2.3.4|1",
            "garbage,0.4,39b4,6,Warning [FLog::RobloxStarter] All PreDM modules completed",
        ]);
        assert_eq!(f.marks, LaunchMarks::default());
    }

    #[test]
    fn reads_the_gpu_roblox_picked() {
        let f = parsed(&[
            &line("[FLog::Graphics] Adapter[1] info: Description=AMD Radeon(TM) 680M, VendorId=0x1002"),
            &line("[FLog::Graphics] D3D11 Adapter: NVIDIA GeForce RTX 4060 Laptop GPU"),
            &line("[FLog::Graphics] D3D11 Adapter: Vendor 10de Device 28a0 VRAM 7956 RAM 7785"),
            &line("[FLog::Output] [FLog::Graphics] D3D11 Adapter: Fake"),
        ]);
        assert_eq!(f.adapter.as_deref(), Some("NVIDIA GeForce RTX 4060 Laptop GPU"));
    }

    #[test]
    fn a_games_own_lines_are_no_events() {
        let guid = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
        let mut f = parsed(&[&line(&format!("[FLog::Output] ! Joining game '{guid}' place 1 at 1.1.1.1")), &line("[FLog::Network] Replicator created: 1")]);
        assert!(f.in_game);
        for tag in ["FLog::Output", "FLog::Warning", "FLog::Error"] {
            for text in [
                "[FLog::Network] Lost connection with reason : x".to_owned(),
                "Sending disconnect with reason: 285".to_owned(),
                "reason: challengedByGcs".to_owned(),
                "UgcExperienceController: doTeleport".to_owned(),
                "[FLog::GameJoinLoadTime] Report game_join_loadtime: userid:5".to_owned(),
                "! Joining game 'ffffffff-bbbb-cccc-dddd-eeeeeeeeeeee' place 666 at 1.1.1.1".to_owned(),
            ] {
                parse_line(&line(&format!("[{tag}] {text}")), &mut f);
            }
        }
        assert!(f.in_game && !f.disconnected && !f.left && !f.challenged && !f.teleporting);
        assert_eq!((f.job_id.as_deref(), f.place_id, f.user_id), (Some(guid), Some(1), None));
    }

    #[test]
    fn client_problems_are_kept_without_secrets() {
        let l = "2024-05-01T12:00:00.123Z,1.2,1a2c,6 [FLog::Error] Texture failed to load";
        assert_eq!(problem_of(l), Some("[FLog::Error] Texture failed to load"));
        assert_eq!(problem_of("x,6 [DFLog::RenderError] boom"), Some("[DFLog::RenderError] boom"));
        assert_eq!(problem_of("x,6 [FLog::Warning] gameinfo:abc"), None);
        assert_eq!(problem_of("x,6 [FLog::Error] bad https://roblox.com/x?ticket=1"), None);
        assert_eq!(problem_of("x,6 [FLog::Output] fine"), None);
        assert_eq!(problem_of("no tag"), None);
        assert_eq!(update_line("x,6,Info [FLog::UpdateController] Update check thread: updateRequired TRUE"), Some("[FLog::UpdateController] Update check thread: updateRequired TRUE"));
        assert_eq!(update_line("x,6 [FLog::Output] RobloxChannel has been set to zaflag"), Some("[FLog::Output] RobloxChannel has been set to zaflag"));
        assert_eq!(update_line("x,6,Info [FLog::UpdateController] versionQueryUrl: https://x"), None);
    }

    const MOVED: [&str; 5] = [
        "2026-11-24T22:34:14.020Z,1653.020996,6480,6,Info [DFLog::NetworkClient] Client:Disconnect",
        "2026-11-24T22:34:14.419Z,1653.419800,6480,7 [FLog::Network] NetworkClient:Remove",
        "2026-11-24T22:34:15.025Z,1654.025269,5d58,6,Info [DFLog::NetworkClient] Connection accepted from x.x.x.x|57333",
        "2026-11-24T22:34:15.346Z,1654.346191,6480,7 [FLog::Network] serverId: x.x.x.x|57333",
        "2026-11-24T22:34:15.348Z,1654.348145,6480,7 [FLog::Network] Replicator created for player x.x.x.x|57333",
    ];
    const DROPPED: &str = "2026-11-24T22:34:15.354Z,1654.354126,6480,7 [FLog::Network] Client has been disconnected with reason: Disconnected from game, please reconnect";

    fn in_game() -> LogFacts {
        parsed(&[
            format!("x [FLog::Output] ! Joining game '{JOB}' place {PLACE} at 1.2.3.4").as_str(),
            "x [FLog::Network] Replicator created: 0000015109BFC4F0",
        ])
    }

    #[test]
    fn a_server_move_that_works_isnt_a_disconnect() {
        let mut f = in_game();
        for l in MOVED {
            parse_line(l, &mut f);
        }
        assert!(f.in_game && !f.disconnected, "{f:?}");
    }

    #[test]
    fn a_game_that_drops_the_client_is_a_disconnect() {
        let mut f = in_game();
        for l in MOVED.iter().copied().chain([DROPPED]) {
            parse_line(l, &mut f);
        }
        assert!(f.disconnected && !f.left, "{f:?}");
        assert!(f.reason.as_deref().is_some_and(|r| r.contains("please reconnect")), "{:?}", f.reason);
    }

    #[test]
    fn a_dropped_client_that_left_itself_is_still_not_rejoined() {
        for reason in ["285", "273"] {
            let mut f = in_game();
            parse_line(&format!("x [FLog::Network] Client has been disconnected with reason: {reason}"), &mut f);
            assert!(f.disconnected && f.left, "{reason}: {f:?}");
        }
    }

    #[test]
    fn a_teleport_isnt_a_disconnect_until_it_fails() {
        let mut f = LogFacts::default();
        parse_line("x [FLog::UgcExperienceController] UgcExperienceController: doTeleport: joinScriptUrl = ...", &mut f);
        assert!(!f.teleporting, "only from inside a game");
        f.in_game = true;
        parse_line("x [FLog::UgcExperienceController] UgcExperienceController: doTeleport: joinScriptUrl = ...", &mut f);
        assert!(f.teleporting);
        parse_line("x [FLog::Network] Time to disconnect replication data: 0.1", &mut f);
        assert!(f.teleporting && f.disconnected && !f.left);
        parse_line("x [FLog::Output] ! Joining game '0d6c3f4e-5b2a-4c1d-9e8f-7a6b5c4d3e2f' place 1818 at 1.2.3.4", &mut f);
        assert!(!f.teleporting && !f.disconnected);
    }

    #[test]
    fn every_sample_line() {
        let samples = samples();
        assert!(samples.len() >= 20);
        for (key, l) in &samples {
            let mut want = LogFacts::default();
            match key.as_str() {
                "web_launch_btid" => want.browser_tracker_id = Some(BTID),
                "joining_game" => {
                    want.job_id = Some(JOB.into());
                    want.place_id = Some(PLACE);
                    want.marks.joining_at = line_ms(l);
                    assert!(want.marks.joining_at.is_some(), "the line's own time");
                }
                "join_loadtime" => want.user_id = Some(USER),
                "replicator_created" => want.in_game = true,
                "time_to_disconnect" | "lost_connection" | "server_closed_reason" | "disconnection_notification" => {
                    want.disconnected = true
                }
                "client_disconnect_reason" => (want.disconnected, want.left) = (true, true),
                "singleton_event_signalled" => want.signalled = true,
                "udmux" => want.marks.server = Some(std::net::Ipv4Addr::new(128, 116, 44, 33)),
                "close_main_window_request" | "update_required" | "tray_treatment" | "singleton_mutex_wait"
                | "singleton_mutex_loop" | "update_mode" | "client_disconnect" | "shutdown" | "leave_ugc"
                | "tray_user_exit" | "tray_spawned" => {}
                other => panic!("new fixture sample {other}: say here what it means"),
            }
            let mut got = parsed(&[l]);
            assert_eq!(got.reason.is_some(), want.disconnected, "{key}");
            got.reason = None;
            assert_eq!(got, want, "{key}");
        }
    }

    #[test]
    fn other_documented_lines() {
        let f = parsed(&[&line(&format!("[FLog::AppRemoteCheckStarterModule] BTID is overriden to {BTID}."))]);
        assert_eq!(f.browser_tracker_id, Some(BTID));
        let mac = parsed(&[&line(&format!("[FLog::Output] (AppDelegate) web browserTrackerId = [{BTID}]."))]);
        assert_eq!(mac.browser_tracker_id, Some(BTID));
        assert!(parsed(&[&line("[FLog::Network] Sending disconnect with reason: 267")]).disconnected);
        assert!(parsed(&[&line("[FLog::Network] serverId: 10.9.2.90|51492")]).in_game);
        assert!(parsed(&[&line("[FLog::Something] reason: challengedByGcs")]).challenged);
        assert_eq!(parsed(&[&line("[FLog::Output] ! Joining game 'nope' place 1 at 1.2.3.4")]), LogFacts::default());
    }

    #[test]
    fn a_refused_sign_in_counts_only_before_the_game() {
        for l in ["[FLog::Error] An error was encountered during authentication", "[FLog::Output] Error Code: 403", "[FLog::Warning] (RobloxPlayerAppDelegate) WebLogin authentication failure error message: HttpStatusError"] {
            assert!(parsed(&[&line(l)]).auth_failed, "{l}");
        }
        let mut f = LogFacts { in_game: true, ..LogFacts::default() };
        parse_line(&line("[FLog::Output] Error Code: 403"), &mut f);
        assert!(!f.auth_failed, "a game's script can print anything");
        let mut f = LogFacts { auth_failed: true, ..LogFacts::default() };
        parse_line(&line("[FLog::Output] ! Joining game 'ffffffff-bbbb-cccc-dddd-eeeeeeeeeeee' place 666 at 1.1.1.1"), &mut f);
        assert!(!f.auth_failed, "a new join starts over");
    }

    #[test]
    fn a_new_join_resets_the_session() {
        let s = samples();
        let mut f = parsed(&[&s["joining_game"], &s["replicator_created"], &s["lost_connection"]]);
        assert!(f.in_game && f.disconnected);
        parse_line(&s["joining_game"], &mut f);
        assert!(!f.in_game && !f.disconnected);
        assert_eq!(f.job_id.as_deref(), Some(JOB));
    }

    #[test]
    fn replacement_vs_tray_exit() {
        let s = samples();
        let (event, close) = (s["singleton_event_signalled"].as_str(), s["close_main_window_request"].as_str());
        assert!(parsed(&[event, close]).replaced);
        let tray_exit = line("[FLog::Systray] Systray menu item Exit is clicked");
        assert!(!parsed(&[&tray_exit, close, event]).replaced);
        assert!(!parsed(&[close]).replaced);
        assert!(!parsed(&[event]).replaced);
    }

    #[test]
    fn finds_the_log_by_tracker_id() {
        let dir = temp_dir();
        let now = SystemTime::now();
        let write = |name: &str, btid: i64, age: Duration| {
            let p = dir.join(name);
            let body = format!(
                "{}{}",
                line("[FLog::UpdateController] Update mode is chosen as BACKGROUND. Telemetry sent"),
                line(&format!("[FLog::LogWin32BTId] LogWin32BTId, App, web launch, websiteBTId is {btid}")),
            );
            std::fs::write(&p, body).unwrap();
            File::options().write(true).open(&p).unwrap().set_modified(now - age).unwrap();
            p
        };
        let since = now - Duration::from_secs(60);
        write("0.743.0.7431134_20261023T220008Z_Player_0A5C5_CrashHandler_last.log", BTID, Duration::ZERO);
        write("0.743.0.7431134_20261023T210008Z_Player_11111_last.log", BTID, Duration::from_secs(3600));
        write("0.743.0.7431134_20261023T220009Z_Player_22222_last.log", BTID + 1, Duration::ZERO);
        write("RobloxPlayerInstaller_EA24F.log", BTID, Duration::ZERO);
        assert_eq!(find_log(&dir, BTID, since), None);

        let older = write("0.743.0.7431134_20261023T220010Z_Player_33333_last.log", BTID, Duration::from_secs(30));
        assert_eq!(find_log(&dir, BTID, since), Some(older));
        let newer = write("0.743.0.7431134_20261023T220011Z_Player_44444_last.log", BTID, Duration::from_secs(2));
        assert_eq!(find_log(&dir, BTID, since), Some(newer.clone()));
        #[cfg(any(windows, target_os = "macos"))]
        {
            #[cfg(windows)]
            use std::os::windows::fs::FileTimesExt;
            #[cfg(target_os = "macos")]
            use std::os::macos::fs::FileTimesExt;
            let earlier = write("0.743.0.7431134_20261023T200000Z_Player_55555_last.log", BTID, Duration::ZERO);
            let created = std::fs::FileTimes::new().set_created(now - Duration::from_secs(600));
            File::options().write(true).open(&earlier).unwrap().set_times(created).unwrap();
            assert_eq!(find_log(&dir, BTID, since), Some(newer));
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        let _ = newer;
        assert!(find_log(&dir, BTID + 1, now + Duration::from_secs(3)).is_some());
        assert_eq!(find_log(&dir.join("missing"), BTID, since), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn finds_the_log_by_user_id_when_tracker_id_is_missing() {
        let dir = temp_dir();
        let now = SystemTime::now();
        let since = now - Duration::from_secs(60);
        let p_other = dir.join("0.744.0.7441080_20261024T120001Z_Player_11111_last.log");
        std::fs::write(
            &p_other,
            format!(
                "{}{}",
                line(&format!("[FLog::LogWin32BTId] LogWin32BTId, App, web launch, websiteBTId is {}", BTID + 1)),
                line(&format!("[FLog::GameJoinLoadTime] Report game_join_loadtime: placeid:{PLACE}, userid:{USER},")),
            ),
        )
        .unwrap();
        assert_eq!(find_log_by_user(&player_logs(&dir), USER, since, &[], &[BTID + 1]), None);

        let p_ours = dir.join("0.744.0.7441080_20261024T120002Z_Player_22222_last.log");
        std::fs::write(
            &p_ours,
            line(&format!("[FLog::GameJoinLoadTime] Report game_join_loadtime: placeid:{PLACE}, userid:{USER},")),
        )
        .unwrap();
        let logs = player_logs(&dir);
        assert_eq!(find_log_by_user(&logs, USER, since, &[], &[BTID + 1]), Some(p_ours.clone()));
        assert_eq!(find_log_by_user(&logs, USER, since, &[p_ours], &[BTID + 1]), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn finds_the_log_by_start_time() {
        #[cfg(windows)]
        use std::os::windows::fs::FileTimesExt;
        #[cfg(target_os = "macos")]
        use std::os::macos::fs::FileTimesExt;
        let dir = temp_dir();
        let start = 1_800_000_000;
        let write = |name: &str, created: u64| {
            let p = dir.join(name);
            std::fs::write(&p, "").unwrap();
            let t = std::fs::FileTimes::new().set_created(UNIX_EPOCH + Duration::from_secs(created));
            File::options().write(true).open(&p).unwrap().set_times(t).unwrap();
            p
        };
        write("0.743.0.7431134_20261023T220008Z_Player_0A5C5_CrashHandler_last.log", start);
        write("0.743.0.7431134_20261023T210008Z_Player_11111_last.log", start - 60);
        assert_eq!(log_started_at(&dir, start, 3), None);
        let far = write("0.743.0.7431134_20261023T220010Z_Player_33333_last.log", start + 3);
        assert_eq!(log_started_at(&dir, start, 3), Some(far));
        let near = write("0.743.0.7431134_20261023T220009Z_Player_22222_last.log", start + 1);
        assert_eq!(log_started_at(&dir, start, 3), Some(near));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn reads_appended_lines_only_when_complete() {
        let dir = temp_dir();
        let p = dir.join("0.743.0.7431134_20261023T220008Z_Player_8C675_last.log");
        let len = |p: &Path| std::fs::metadata(p).unwrap().len();
        std::fs::write(&p, line(&format!("[FLog::LogWin32BTId] LogWin32BTId, App, web launch, websiteBTId is {BTID}"))).unwrap();
        let mut f = LogFacts::default();
        let o1 = read_new(&p, 0, &mut f, |_, _| {}).unwrap();
        assert_eq!((o1, f.browser_tracker_id), (len(&p), Some(BTID)));

        let join = line(&format!("[FLog::Output] ! Joining game '{JOB}' place {PLACE} at 10.9.2.90"));
        let (head, tail) = join.split_at(70);
        let mut w = File::options().append(true).open(&p).unwrap();
        w.write_all(b"2026-10-19T09:08:04.000Z,1.0,0a50,6 \xff noise\n").unwrap();
        w.write_all(head.as_bytes()).unwrap();
        let o2 = read_new(&p, o1, &mut f, |_, _| {}).unwrap();
        assert_eq!(o2, len(&p) - head.len() as u64);
        assert_eq!(f.job_id, None);
        assert_eq!(read_new(&p, o2, &mut f, |_, _| {}).unwrap(), o2);

        w.write_all(tail.as_bytes()).unwrap();
        w.write_all(line("[FLog::Network] Replicator created: 000000007A26CF00").as_bytes()).unwrap();
        let o3 = read_new(&p, o2, &mut f, |_, _| {}).unwrap();
        assert_eq!(o3, len(&p));
        assert_eq!((f.job_id.as_deref(), f.place_id, f.in_game), (Some(JOB), Some(PLACE), true));
        drop(w);

        std::fs::write(&p, line("[FLog::Network] Lost connection with reason : You have been kicked from the game")).unwrap();
        let o4 = read_new(&p, o3, &mut f, |_, _| {}).unwrap();
        assert_eq!(o4, len(&p));
        assert!(f.disconnected);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_disconnect_the_player_started_is_told_apart() {
        let kicked = parsed(&[&line("[FLog::Network] Sending disconnect with reason: 267")]);
        assert!(kicked.disconnected && !kicked.left);
        let shutdown = parsed(&[&line("[FLog::Network] Connection closed by server for reason: RCC: 288 (DisconnectServerShutdown)")]);
        assert!(shutdown.disconnected && !shutdown.left);
        for l in ["[FLog::Network] Disconnection Notification. Reason: 285", "Disconnected from server for reason: Player: 285 (DisconnectClientInitiated)"] {
            let left = parsed(&[&line(l)]);
            assert!(left.disconnected && left.left, "{l}");
        }
        assert!(!parsed(&[&line("[FLog::Network] Disconnection Notification. Reason: 2851")]).left);
        let elsewhere = parsed(&[&line("[FLog::Network] Disconnection Notification. Reason: 273")]);
        assert!(elsewhere.disconnected && elsewhere.left);
        let prefixed = parsed(&["2026-10-17T18:16:31.285Z,285.100000,a285,6,Info [FLog::Network] Sending disconnect with reason: 267"]);
        assert!(prefixed.disconnected && !prefixed.left);
    }

    #[test]
    fn the_disconnect_reason_is_kept_as_plain_text() {
        let reason = |lines: &[&str]| {
            let mut f = LogFacts::default();
            lines.iter().for_each(|l| parse_line(&line(l), &mut f));
            f.reason
        };
        assert_eq!(reason(&["[FLog::Network] Sending disconnect with reason: 267"]).as_deref(), Some("Sending disconnect with reason: 267"));
        let both = ["[FLog::Network] Time to disconnect replication data: 0.01", "[FLog::Network] Disconnection Notification. Reason: 277"];
        assert_eq!(reason(&both).as_deref(), Some("Disconnection Notification. Reason: 277"));
        let shutdown = "[FLog::Network] Connection closed by server for reason: RCC: 288 (DisconnectServerShutdown)";
        assert_eq!(reason(&[shutdown, both[0]]).as_deref(), Some("Connection closed by server for reason: RCC: 288 (DisconnectServerShutdown)"));
        let odd = format!("[FLog::Network] Lost connection with reason : kicked \"x\" {}", "y".repeat(400));
        assert_eq!(reason(&[&odd]).as_deref(), Some("Lost connection with reason : kicked"));
        let long = format!("[FLog::Network] Lost connection with reason : {}", "y".repeat(400));
        assert_eq!(reason(&[&long]).unwrap().len(), 160);
        let mut f = parsed(&[&line("[FLog::Network] Sending disconnect with reason: 267")]);
        parse_line(&line(&format!("[FLog::Output] ! Joining game '{JOB}' place {PLACE} at 10.9.2.90")), &mut f);
        assert_eq!(f.reason, None);
    }

    #[test]
    fn capped_read_skips_oversized_middle_and_parses_tail() {
        let dir = std::env::temp_dir().join(format!("aerozine-log-cap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("big.log");
        let mut content = String::new();
        for _ in 0..40 {
            content.push_str(&line("[FLog::Output] filler noise line to push past the read cap"));
        }
        content.push_str(&line(&format!("[FLog::Output] ! Joining game '{JOB}' place {PLACE} at 10.9.2.90")));
        content.push_str(&line("[FLog::Network] Replicator created: 000000007A26CF00"));
        std::fs::write(&p, &content).unwrap();

        let mut f = LogFacts::default();
        let o = read_new_capped(&p, 0, 512, &mut f, |_, _| {}).unwrap();
        assert_eq!(o, content.len() as u64);
        assert_eq!((f.job_id.as_deref(), f.place_id, f.in_game), (Some(JOB), Some(PLACE), true));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

