use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::Mutex;
#[cfg(windows)]
use std::sync::OnceLock;
use std::time::Duration;
#[cfg(windows)]
use std::time::Instant;

use super::Look;
use crate::brand::Brand;
use crate::model::{Card, LaunchEvent, Stage};
use crate::now_ms;

const TICK: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Closed;

#[derive(Clone)]
pub struct Events {
    tx: Sender<LaunchEvent>,
    #[cfg(windows)]
    wake: Option<super::window::WakeHandle>,
}

impl Events {
    pub fn send(&self, event: LaunchEvent) -> Result<(), Closed> {
        let res = self.tx.send(event).map_err(|_| Closed);
        #[cfg(windows)]
        if res.is_ok()
            && let Some(w) = &self.wake
        {
            w.wake();
        }
        res
    }
}

impl From<Sender<LaunchEvent>> for Events {
    fn from(tx: Sender<LaunchEvent>) -> Self {
        Self {
            tx,
            #[cfg(windows)]
            wake: None,
        }
    }
}

static CURRENT: Mutex<Option<Events>> = Mutex::new(None);

#[cfg(windows)]
struct Resident {
    jobs: Mutex<Sender<super::window::LaunchJob>>,
    wake: super::window::WakeHandle,
}

#[cfg(windows)]
static RESIDENT: OnceLock<Resident> = OnceLock::new();

#[cfg(windows)]
fn resident() -> &'static Resident {
    RESIDENT.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel();
        let wake = super::window::WakeHandle::new();
        let worker_wake = wake.clone();
        if let Err(e) = std::thread::Builder::new().name("aerozine-card".into()).spawn(move || {
            super::window::serve(rx, worker_wake);
        }) {
            log::warn!("launch card: resident thread not started: {e}");
        }
        Resident { jobs: Mutex::new(tx), wake }
    })
}

pub fn warm() {
    #[cfg(windows)]
    {
        let _ = resident();
    }
}

pub fn show(look: Look, brand: Brand) -> Events {
    show_timed(look, brand, None)
}

#[cfg(windows)]
pub fn show_timed(look: Look, brand: Brand, first_frame: Option<Sender<Duration>>) -> Events {
    let began = Instant::now();
    let res = resident();
    let (tx, rx) = std::sync::mpsc::channel();
    let events = Events { tx, wake: Some(res.wake.clone()) };
    if let Some(old) = CURRENT.lock().unwrap_or_else(|e| e.into_inner()).replace(events.clone()) {
        let _ = old.send(LaunchEvent::Dismiss);
    }
    let job = super::window::LaunchJob { look, brand, rx, began, first_frame };
    let sent = res.jobs.lock().unwrap_or_else(|e| e.into_inner()).send(job);
    if sent.is_ok() {
        res.wake.wake();
    } else {
        log::warn!("launch card: resident worker unavailable");
    }
    events
}

#[cfg(not(windows))]
pub fn show_timed(look: Look, brand: Brand, _first_frame: Option<Sender<Duration>>) -> Events {
    let (tx, rx) = std::sync::mpsc::channel();
    let events = Events { tx };
    if let Some(old) = CURRENT.lock().unwrap_or_else(|e| e.into_inner()).replace(events.clone()) {
        let _ = old.send(LaunchEvent::Dismiss);
    }
    let _ = (&look, &brand);
    let started = std::thread::Builder::new().name("launch-card".into()).spawn(move || log_only(&rx));
    if let Err(e) = started {
        log::warn!("launch card: not started: {e}");
    }
    events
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

pub(super) fn log_only(rx: &Receiver<LaunchEvent>) {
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
