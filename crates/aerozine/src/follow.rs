use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

use crate::card::Events;
use crate::log::{self, LogFacts};
use crate::model::{Failure, GIVE_UP_AFTER_MS, LaunchEvent};

const FOLLOW_FOR: Duration = Duration::from_secs(5 * 60);
const FOLLOW_FAST_FOR: Duration = Duration::from_secs(60);
const FOLLOW_FAST: Duration = Duration::from_millis(100);
const GIVE_UP: Duration = Duration::from_millis(GIVE_UP_AFTER_MS as u64);

pub struct Follow {
    pub logs: PathBuf,
    pub browser_tracker_id: i64,
    pub since: SystemTime,
    pub via_bootstrapper: bool,
    pub place_known: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Found {
    Place(i64),
    Datacenter { id: u32, server: Option<Ipv4Addr> },
}

pub fn follow(f: &Follow, card: &Events, exited: impl Fn() -> bool, mut found: impl FnMut(Found)) {
    let begun = Instant::now();
    let mut gave_up = false;
    let (mut file, mut offset, mut facts, mut sent) = (None, 0, LogFacts::default(), LogFacts::default());
    let (mut place_asked, mut datacenter_told) = (f.place_known, false);
    loop {
        std::thread::sleep(if begun.elapsed() < FOLLOW_FAST_FOR { FOLLOW_FAST } else { Duration::from_secs(1) });
        let exited = exited();
        let gone = !f.via_bootstrapper && exited;
        if gone || begun.elapsed() > FOLLOW_FOR {
            if let Some(last) = last_word(gone, file.is_some(), &facts) {
                let _ = card.send(last);
            }
            return;
        }
        if file.is_none() {
            file = log::find_log(&f.logs, f.browser_tracker_id, f.since);
        }
        if !gave_up && file.is_none() && begun.elapsed() >= GIVE_UP && (!f.via_bootstrapper || exited) {
            gave_up = true;
            let _ = card.send(LaunchEvent::Failed(Failure::GaveUp));
        }
        let Some(path) = &file else { continue };
        match log::read_new(path, offset, &mut facts, |_, _| {}) {
            Ok(o) => offset = o,
            Err(e) => ::log::debug!("the client's log couldn't be read yet: {e}"),
        }
        if facts != sent {
            sent.clone_from(&facts);
            if card.send(LaunchEvent::Log(Box::new(facts.clone()))).is_err() {
                return;
            }
        }
        if !place_asked && let Some(place) = facts.place_id {
            place_asked = true;
            found(Found::Place(place));
        }
        if !datacenter_told && let Some(id) = facts.marks.datacenter_id {
            datacenter_told = true;
            found(Found::Datacenter { id, server: facts.marks.server });
        }
        if joined_or_failed(&facts) {
            return;
        }
    }
}

fn last_word(gone: bool, log_found: bool, facts: &LogFacts) -> Option<LaunchEvent> {
    if joined_or_failed(facts) {
        None
    } else if gone {
        Some(LaunchEvent::Failed(if log_found { Failure::Disconnected(None) } else { Failure::StartFailed }))
    } else {
        Some(LaunchEvent::Dismiss)
    }
}

fn joined_or_failed(f: &LogFacts) -> bool {
    f.in_game || f.marks.connected_at.is_some() || f.disconnected || f.auth_failed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_follow_that_ends_always_closes_the_card() {
        let waiting = LogFacts::default();
        assert_eq!(last_word(false, true, &waiting), Some(LaunchEvent::Dismiss), "timed out, or a bootstrapper's client closed before joining");
        assert_eq!(last_word(true, true, &waiting), Some(LaunchEvent::Failed(Failure::Disconnected(None))));
        assert_eq!(last_word(true, false, &waiting), Some(LaunchEvent::Failed(Failure::StartFailed)));
        let mut joined = LogFacts::default();
        joined.in_game = true;
        assert_eq!(last_word(true, true, &joined), None, "the card already has its last state");
    }
}
