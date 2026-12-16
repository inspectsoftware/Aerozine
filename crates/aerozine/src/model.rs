use std::path::PathBuf;

use crate::log::{LaunchMarks, LogFacts};

pub const SLOW_AFTER_MS: i64 = 15_000;
pub const GIVE_UP_AFTER_MS: i64 = 60_000;
const MAX_READY_MS: i64 = 10 * 60_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum Stage {
    #[default]
    Starting,
    Booted,
    Finding,
    Joining,
    Joined,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Server {
    Public,
    Specific,
    Private,
    Friend(Option<String>),
}

#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Game {
    pub place_id: i64,
    pub name: String,
    pub creator: String,
    pub verified: bool,
    pub playing: i64,
    pub rating_pct: Option<u8>,
    pub icon: Option<PathBuf>,
    pub banner: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    pub user_id: i64,
    pub name: String,
    pub color: Option<String>,
    pub headshot: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    NotInstalled,
    QaBlocked,
    Blocked(String),
    StartFailed,
    AuthFailed,
    Disconnected(Option<String>),
    GaveUp,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchEvent {
    Clicked(i64),
    Spawned { at_ms: i64, pid: u32 },
    Server(Server),
    Region(Option<String>),
    Game(Game),
    GameFailed(i64),
    Account(Account),
    Dismiss,
    Log(Box<LogFacts>),
    Failed(Failure),
    Tick(i64),
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Card {
    pub stage: Stage,
    pub server: Option<Server>,
    pub game: Option<Game>,
    pub game_failed: Option<i64>,
    pub dismissed: bool,
    pub account: Option<Account>,
    pub datacenter_id: Option<u32>,
    pub region: Option<Option<String>>,
    pub ready_ms: Option<i64>,
    pub failure: Option<Failure>,
    pub slow: bool,
    pub spawned_at: Option<i64>,
    pub pid: Option<u32>,
    pub clicked_at: Option<i64>,
    pub marks: LaunchMarks,
    log_seen: bool,
}

impl Card {
    pub fn done(&self) -> bool {
        self.stage == Stage::Joined || self.failure.is_some()
    }

    pub fn apply(&mut self, event: LaunchEvent) {
        match event {
            LaunchEvent::Server(s) => self.server = Some(s),
            LaunchEvent::Game(g) => self.game = Some(g),
            LaunchEvent::Account(a) => self.account = Some(a),
            LaunchEvent::Region(r) => self.region = Some(r),
            LaunchEvent::GameFailed(place) => self.game_failed = Some(place),
            LaunchEvent::Dismiss => self.dismissed = true,
            _ if self.done() => {}
            LaunchEvent::Clicked(at) => self.clicked_at = self.clicked_at.or(Some(at)),
            LaunchEvent::Spawned { at_ms, pid } => (self.spawned_at, self.pid) = (Some(at_ms), Some(pid)),
            LaunchEvent::Log(facts) => self.read(&facts),
            LaunchEvent::Failed(f) => self.failure = Some(f),
            LaunchEvent::Tick(now) => self.tick(now),
        }
    }

    fn read(&mut self, facts: &LogFacts) {
        let m = facts.marks;
        self.log_seen = true;
        self.slow = false;
        self.marks = m;
        self.clicked_at = self.clicked_at.or(m.clicked_at);
        self.datacenter_id = m.datacenter_id;
        let reached = if m.connected_at.is_some() || facts.in_game {
            Stage::Joined
        } else if m.joining_at.is_some() || facts.job_id.is_some() {
            Stage::Joining
        } else if m.finding_at.is_some() {
            Stage::Finding
        } else if m.booted_at.is_some() {
            Stage::Booted
        } else {
            Stage::Starting
        };
        self.stage = self.stage.max(reached);
        if self.stage == Stage::Joined {
            self.ready_ms = ready_ms(self.clicked_at, m.connected_at);
        } else if facts.auth_failed {
            self.failure = Some(Failure::AuthFailed);
        } else if facts.disconnected {
            self.failure = Some(Failure::Disconnected(facts.reason.clone()));
        }
    }

    fn tick(&mut self, now: i64) {
        let Some(spawned) = self.spawned_at else { return };
        let waited = now.saturating_sub(spawned);
        if self.log_seen {
            return;
        }
        self.slow = waited >= SLOW_AFTER_MS;
    }
}

fn ready_ms(clicked: Option<i64>, connected: Option<i64>) -> Option<i64> {
    let ms = connected? - clicked?;
    (1..=MAX_READY_MS).contains(&ms).then_some(ms)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLICK: i64 = 1_797_344_974_013;

    fn marks(booted: bool, finding: bool, joining: bool, connected: bool) -> LaunchMarks {
        let at = |on: bool, ms: i64| on.then_some(CLICK + ms);
        LaunchMarks {
            clicked_at: Some(CLICK),
            booted_at: at(booted, 1_433),
            finding_at: at(finding, 1_720),
            joining_at: at(joining, 3_732),
            connected_at: at(connected, 3_921),
            datacenter_id: joining.then_some(25_960),
            server: None,
        }
    }

    fn log(marks: LaunchMarks) -> LaunchEvent {
        facts(|f| f.marks = marks)
    }

    fn facts(edit: impl FnOnce(&mut LogFacts)) -> LaunchEvent {
        let mut f = LogFacts::default();
        edit(&mut f);
        LaunchEvent::Log(Box::new(f))
    }

    fn started() -> Card {
        let mut c = Card::default();
        c.apply(LaunchEvent::Spawned { at_ms: CLICK + 80, pid: 1 });
        c
    }

    #[test]
    fn walks_every_stage_and_reads_out_the_time() {
        let mut c = started();
        let steps = [
            (marks(true, false, false, false), Stage::Booted),
            (marks(true, true, false, false), Stage::Finding),
            (marks(true, true, true, false), Stage::Joining),
            (marks(true, true, true, true), Stage::Joined),
        ];
        for (m, want) in steps {
            c.apply(log(m));
            assert_eq!(c.stage, want);
        }
        assert_eq!(c.ready_ms, Some(3_921));
        assert_eq!(c.datacenter_id, Some(25_960));
        assert!(c.done());
    }

    #[test]
    fn a_later_mark_implies_the_earlier_stages() {
        let mut c = started();
        c.apply(log(marks(false, false, true, false)));
        assert_eq!(c.stage, Stage::Joining, "PreDM and Launching lines missing");
        c.apply(log(marks(true, true, false, false)));
        assert_eq!(c.stage, Stage::Joining, "never goes back");
    }

    #[test]
    fn joined_without_connection_accepted_has_no_readout() {
        let mut c = started();
        c.apply(facts(|f| (f.in_game, f.marks) = (true, marks(true, true, true, false))));
        assert_eq!(c.stage, Stage::Joined);
        assert_eq!(c.ready_ms, None);
    }

    #[test]
    fn the_readout_falls_back_to_roalts_click_and_drops_nonsense() {
        let mut c = Card::default();
        c.apply(LaunchEvent::Clicked(CLICK - 100));
        c.apply(LaunchEvent::Spawned { at_ms: CLICK + 50, pid: 1 });
        c.apply(log(LaunchMarks { clicked_at: None, ..marks(true, true, true, true) }));
        assert_eq!(c.ready_ms, Some(4_021), "RoALT's own click time");
        assert_eq!(ready_ms(None, Some(CLICK)), None, "no click time");
        assert_eq!(ready_ms(Some(CLICK), Some(CLICK - 5)), None, "clock went back");
        assert_eq!(ready_ms(Some(CLICK), Some(CLICK + MAX_READY_MS + 1)), None, "not this launch");
    }

    #[test]
    fn errors_before_the_join_end_the_card() {
        let mut c = started();
        c.apply(facts(|f| (f.auth_failed, f.marks) = (true, marks(true, true, false, false))));
        assert_eq!(c.failure, Some(Failure::AuthFailed));
        let mut c = started();
        c.apply(facts(|f| (f.disconnected, f.reason, f.marks) = (true, Some("Lost connection with reason 277".into()), marks(true, true, true, false))));
        assert_eq!(c.failure, Some(Failure::Disconnected(Some("Lost connection with reason 277".into()))));
        c.apply(log(marks(true, true, true, true)));
        assert_ne!(c.stage, Stage::Joined, "an ended card stays ended");
        let mut c = Card::default();
        c.apply(LaunchEvent::Failed(Failure::StartFailed));
        assert!(c.done());
    }

    #[test]
    fn a_disconnect_after_joining_isnt_a_launch_error() {
        let mut c = started();
        c.apply(log(marks(true, true, true, true)));
        c.apply(facts(|f| (f.disconnected, f.in_game) = (true, true)));
        assert_eq!(c.failure, None);
    }

    #[test]
    fn slow_until_the_log_shows_up() {
        let mut c = started();
        c.apply(LaunchEvent::Tick(CLICK + 80 + SLOW_AFTER_MS - 1));
        assert!(!c.slow);
        c.apply(LaunchEvent::Tick(CLICK + 80 + SLOW_AFTER_MS));
        assert!(c.slow, "no log yet");
        c.apply(LaunchEvent::Tick(CLICK + 80 + GIVE_UP_AFTER_MS * 2));
        assert_eq!(c.failure, None, "a bootstrapper may still be updating Roblox: giving up is the follower's call");
        let mut c = started();
        c.apply(LaunchEvent::Tick(CLICK + 80 + SLOW_AFTER_MS));
        c.apply(log(marks(true, false, false, false)));
        assert!(!c.slow, "the log showed up");
        c.apply(LaunchEvent::Tick(CLICK + 80 + GIVE_UP_AFTER_MS * 3));
        assert_eq!(c.failure, None, "a big game may take long to join once Roblox is up");
    }

    #[test]
    fn game_and_account_fill_in_even_after_the_end() {
        let mut c = started();
        c.apply(log(marks(true, true, true, true)));
        c.apply(LaunchEvent::Game(Game { place_id: 1, name: "G".into(), ..Game::default() }));
        c.apply(LaunchEvent::Account(Account { user_id: 2, name: "A".into(), color: None, headshot: None }));
        assert!(c.game.is_some() && c.account.is_some());
    }
}
