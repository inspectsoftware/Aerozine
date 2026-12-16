use std::sync::Mutex;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::Duration;

use super::Look;
use crate::brand::Brand;
use crate::model::{Card, LaunchEvent, Stage};
use crate::now_ms;

const TICK: Duration = Duration::from_millis(500);

pub type Events = Sender<LaunchEvent>;

static CURRENT: Mutex<Option<Events>> = Mutex::new(None);

pub fn show(look: Look, brand: Brand) -> Events {
    let (tx, rx) = std::sync::mpsc::channel();
    if let Some(old) = CURRENT.lock().unwrap_or_else(|e| e.into_inner()).replace(tx.clone()) {
        let _ = old.send(LaunchEvent::Dismiss);
    }
    let started = std::thread::Builder::new().name("launch-card".into()).spawn(move || {
        #[cfg(windows)]
        if super::window::run(&rx, &look, &brand).is_ok() {
            return;
        }
        let _ = (&look, &brand);
        log_only(&rx);
    });
    if let Err(e) = started {
        log::warn!("launch card: not started: {e}");
    }
    tx
}

pub fn dismiss() {
    if let Some(card) = CURRENT.lock().unwrap_or_else(|e| e.into_inner()).take() {
        let _ = card.send(LaunchEvent::Dismiss);
    }
}

#[derive(Default)]
pub struct Journal {
    shown: Stage,
    told: bool,
}

impl Journal {
    pub fn note(&mut self, card: &Card) {
        if card.stage != self.shown {
            self.shown = card.stage;
            log::info!("launch card: {:?}", card.stage);
        }
        if card.done() && !self.told {
            self.told = true;
            log::info!("{}", timing_line(card));
        }
    }
}

fn log_only(rx: &Receiver<LaunchEvent>) {
    let (mut card, mut journal) = (Card::default(), Journal::default());
    loop {
        match rx.recv_timeout(TICK) {
            Ok(LaunchEvent::Dismiss) => return,
            Ok(e) => card.apply(e),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return log::debug!("launch card: the launch stopped reporting"),
        }
        card.apply(LaunchEvent::Tick(now_ms()));
        journal.note(&card);
        if card.done() {
            return;
        }
    }
}

fn timing_line(c: &Card) -> String {
    let from = c.clicked_at.or(c.spawned_at);
    let at = |ms: Option<i64>| match (from, ms) {
        (Some(f), Some(m)) => format!("{} ms", m - f),
        _ => "-".to_owned(),
    };
    let m = c.marks;
    let outcome = match (&c.failure, c.stage) {
        (Some(f), _) => format!("failed ({f:?})"),
        (None, Stage::Joined) => "joined".to_owned(),
        (None, s) => format!("{s:?}"),
    };
    format!(
        "launch timing: from the {} spawned {}, PreDM {}, finding {}, joining {}, connected {}, datacenter {}, {outcome}",
        if c.clicked_at.is_some() { "click" } else { "spawn" },
        at(c.spawned_at),
        at(m.booted_at),
        at(m.finding_at),
        at(m.joining_at),
        at(m.connected_at),
        c.datacenter_id.map_or_else(|| "-".to_owned(), |d| d.to_string()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::log::{LaunchMarks, LogFacts};

    #[test]
    fn the_timing_line_counts_from_the_click() {
        let mut c = Card::default();
        c.apply(LaunchEvent::Spawned { at_ms: 1_000, pid: 1 });
        let marks = LaunchMarks { clicked_at: Some(900), booted_at: Some(1_400), finding_at: Some(1_700), joining_at: Some(3_700), connected_at: Some(3_900), datacenter_id: Some(25_960), server: None };
        let mut facts = LogFacts::default();
        facts.marks = marks;
        c.apply(LaunchEvent::Log(Box::new(facts)));
        assert_eq!(
            timing_line(&c),
            "launch timing: from the click spawned 100 ms, PreDM 500 ms, finding 800 ms, joining 2800 ms, connected 3000 ms, datacenter 25960, joined"
        );
        let mut c = Card::default();
        c.apply(LaunchEvent::Failed(crate::model::Failure::StartFailed));
        assert!(timing_line(&c).ends_with("spawned -, PreDM -, finding -, joining -, connected -, datacenter -, failed (StartFailed)"));
    }
}
