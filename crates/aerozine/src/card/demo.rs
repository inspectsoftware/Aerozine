use std::path::Path;
use std::sync::mpsc::Sender;
use std::time::Duration;

use super::draw::{self, Frame};
use super::Look;
use super::motion::Motion;
use crate::brand::Brand;
use crate::log::{LaunchMarks, LogFacts};
use crate::model::{Account, Card, Failure, Game, LaunchEvent, Server};
use crate::now_ms;

pub const ARG: &str = "demo";
pub const SHOT_ARG: &str = "shot";

const CLICK: i64 = -990;
const INFO: i64 = 320;
const UP: i64 = 450;
const FIND: i64 = 730;
const FAIL: i64 = 2_620;
const JOIN: i64 = 2_745;
const REGION: i64 = 2_790;
const DONE: i64 = 2_934;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Variant {
    pub light: bool,
    pub rtl: bool,
    pub error: bool,
    pub motion: Option<bool>,
    pub lang: &'static str,
}

impl Variant {
    pub fn parse(args: &[String]) -> Self {
        let has = |s: &str| args.windows(2).any(|w| w[0] == "--state" && w[1] == s);
        let lang = args.windows(2).find(|w| w[0] == "--lang").map_or("en", |w| crate::strings::base(&w[1]));
        Self { light: has("light"), rtl: has("rtl"), error: has("error"), motion: if has("motion") { Some(true) } else if has("still") { Some(false) } else { None }, lang }
    }

    fn look(self) -> Look {
        Look {
            light: Some(self.light),
            language: if self.rtl { "ar".into() } else { self.lang.into() },
            reduced: self.motion.map(|full| !full),
            ..Look::default()
        }
    }

    fn name(self) -> String {
        [(self.light, "light"), (!self.light, "dark"), (self.rtl, "rtl"), (self.error, "error")].iter().filter(|(on, _)| *on).map(|(_, n)| *n).collect::<Vec<_>>().join("-")
    }
}

fn log_at(base: i64, upto: i64) -> LogFacts {
    let at = |ms: i64| (upto >= ms).then_some(base + ms);
    let mut facts = LogFacts::default();
    facts.marks = LaunchMarks {
        clicked_at: Some(base + CLICK),
        booted_at: at(UP),
        finding_at: at(FIND),
        joining_at: at(JOIN),
        connected_at: at(DONE),
        datacenter_id: at(JOIN).map(|_| 25_960),
        server: None,
    };
    facts
}

fn timeline(base: i64, game: Option<Game>, place: i64, error: bool, app: &str) -> Vec<(i64, LaunchEvent)> {
    let mut out = vec![(0, LaunchEvent::Spawned { at_ms: base, pid: u32::MAX }), (0, LaunchEvent::Server(Server::Public))];
    out.push((INFO, game.map_or(LaunchEvent::GameFailed(place), LaunchEvent::Game)));
    for at in [UP, FIND] {
        out.push((at, LaunchEvent::Log(Box::new(log_at(base, at)))));
    }
    if error {
        out.push((FAIL, LaunchEvent::Failed(Failure::Disconnected(Some(format!("The server is full. Open {app} to pick another server."))))));
        return out;
    }
    out.push((JOIN, LaunchEvent::Log(Box::new(log_at(base, JOIN)))));
    out.push((JOIN, LaunchEvent::Account(Account { user_id: 1, name: "NightOwl_42".into(), color: None, headshot: None })));
    out.push((REGION, LaunchEvent::Region(Some("London, GB".into()))));
    out.push((DONE, LaunchEvent::Log(Box::new(log_at(base, DONE)))));
    out
}

fn game(data_dir: &Path, place: i64) -> Option<Game> {
    if let Some((g, _)) = crate::game::cached(data_dir, place, now_ms()) {
        return Some(g);
    }
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().ok()?;
    rt.block_on(crate::game::fetch(data_dir, place))
}

fn place(args: &[String], flag: &str) -> Option<i64> {
    args.iter().position(|a| a == flag).and_then(|i| args.get(i + 1)).and_then(|p| p.parse().ok())
}

pub fn run(args: &[String], data_dir: &Path, brand: &Brand) -> Option<i32> {
    if let Some(place) = place(args, ARG) {
        return Some(live(place, Variant::parse(args), data_dir, brand));
    }
    let place = place(args, SHOT_ARG)?;
    let out = args.iter().position(|a| a == SHOT_ARG).and_then(|i| args.get(i + 2)).map_or_else(|| data_dir.join("splash-shots"), Into::into);
    Some(match shots(place, Variant::parse(args), data_dir, &out, brand) {
        Ok(n) => {
            println!("{n} frames in {}", out.display());
            0
        }
        Err(e) => {
            eprintln!("splash shots failed: {e}");
            1
        }
    })
}

fn live(place: i64, v: Variant, data_dir: &Path, brand: &Brand) -> i32 {
    let game = game(data_dir, place);
    let (tx, rx) = std::sync::mpsc::channel();
    let base = now_ms();
    let events = timeline(base, game, place, v.error, &brand.name);
    std::thread::spawn(move || play(&tx, events, base));
    match super::window::run(&rx, &v.look(), brand) {
        Ok(first) => {
            println!("first frame after {} ms", first.map_or(0, |d| d.as_millis()));
            0
        }
        Err(e) => {
            eprintln!("splash demo failed: {e}");
            1
        }
    }
}

fn play(tx: &Sender<LaunchEvent>, events: Vec<(i64, LaunchEvent)>, base: i64) {
    for (at, e) in events {
        let wait = base + at - now_ms();
        if wait > 0 {
            std::thread::sleep(Duration::from_millis(wait as u64));
        }
        if tx.send(e).is_err() {
            return;
        }
    }
    std::thread::sleep(Duration::from_secs(12));
}

fn shots(place: i64, asked: Variant, data_dir: &Path, out: &Path, brand: &Brand) -> windows::core::Result<usize> {
    std::fs::create_dir_all(out).map_err(|e| windows::core::Error::new(windows::core::HRESULT(-1), e.to_string()))?;
    let game = game(data_dir, place);
    let frames: [(&str, i64); 6] = [("1-first", 60), ("2-info", 700), ("3-finding", 1_600), ("4-joining", 2_880), ("5-joined", 3_400), ("6-error", 3_400)];
    let mut n = 0;
    let still = Variant { light: false, rtl: false, error: false, motion: Some(false), ..asked };
    for v in [still, Variant { light: true, ..still }, Variant { rtl: true, ..still }] {
        let mut painter = super::window::painter(&v.look(), brand)?;
        for (name, at) in frames {
            let error = name == "6-error";
            let base = 1_800_000_000_000;
            let mut card = Card::default();
            let mut motion = Motion::new(base, true);
            motion.restart_enter(base - super::motion::ENTER_MS);
            for (t, e) in timeline(base, game.clone(), place, error, &brand.name) {
                if t <= at {
                    card.apply(e);
                    card.apply(LaunchEvent::Tick(base + t));
                    motion.observe(&card, base + t);
                }
            }
            let (w, h) = draw::window_size();
            let scale = 2.0;
            painter.gfx.set_dpi(96.0 * scale);
            painter.prepare(&card);
            let target = painter.gfx.offscreen((w * scale) as u32, (h * scale) as u32)?;
            painter.paint(&Frame { card: &card, now: base + at, hover: None }, &mut motion)?;
            let img = painter.gfx.read(&target)?;
            let file = out.join(format!("{}-{name}.png", Variant { error: false, ..v }.name()));
            img.save(&file).map_err(|e| windows::core::Error::new(windows::core::HRESULT(-1), e.to_string()))?;
            n += 1;
        }
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_demo_timeline_ends_joined_or_failed() {
        let mut card = Card::default();
        for (_, e) in timeline(1_000_000, None, 5, false, "Aerozine") {
            card.apply(e);
        }
        assert_eq!(card.stage, crate::model::Stage::Joined);
        assert_eq!(card.ready_ms, Some(DONE - CLICK));
        let mut card = Card::default();
        for (_, e) in timeline(1_000_000, None, 5, true, "Aerozine") {
            card.apply(e);
        }
        assert!(matches!(card.failure, Some(Failure::Disconnected(Some(_)))));
        assert_eq!(card.game_failed, Some(5));
    }

    #[test]
    fn states_parse_from_the_flags() {
        let args: Vec<String> = ["demo", "1", "--state", "light", "--state", "rtl"].map(String::from).to_vec();
        let v = Variant::parse(&args);
        assert!(v.light && v.rtl && !v.error && v.motion.is_none());
        assert_eq!(place(&args, ARG), Some(1));
    }
}
