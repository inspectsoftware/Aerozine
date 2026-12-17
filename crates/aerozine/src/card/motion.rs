use crate::model::{Card, Stage};

pub const ENTER_MS: i64 = 420;
pub const EXIT_MS: i64 = 240;
pub const ARRIVE_MS: i64 = 360;
pub const JOINED_HOLD_MS: i64 = 1_300;
pub const ERROR_HOLD_MS: i64 = 10_000;
const PULSE_MS: f32 = 1_100.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Name,
    Creator,
    Players,
    Rating,
    Region,
    Chip,
    Headshot,
    Banner,
    Icon,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fade {
    pub opacity: f32,
    pub rise: f32,
}

impl Fade {
    pub const FULL: Self = Self { opacity: 1.0, rise: 0.0 };
}

pub fn bezier(x1: f32, y1: f32, x2: f32, y2: f32, t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    let at = |a: f32, b: f32, s: f32| 3.0 * a * s * (1.0 - s).powi(2) + 3.0 * b * s * s * (1.0 - s) + s.powi(3);
    let (mut lo, mut hi) = (0.0f32, 1.0f32);
    for _ in 0..30 {
        let mid = (lo + hi) / 2.0;
        if at(x1, x2, mid) < t {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    at(y1, y2, (lo + hi) / 2.0)
}

pub fn ease_out(t: f32) -> f32 {
    bezier(0.22, 1.0, 0.36, 1.0, t)
}

fn ease_in(t: f32) -> f32 {
    bezier(0.4, 0.0, 1.0, 1.0, t)
}

fn progress(since: i64, now: i64, ms: i64) -> f32 {
    (now.saturating_sub(since) as f32 / ms as f32).clamp(0.0, 1.0)
}

pub struct Motion {
    pub reduced: bool,
    shown_at: i64,
    painted: bool,
    seen: Vec<(Key, i64)>,
    stage_at: [Option<i64>; 5],
    status: Option<(u8, i64)>,
    previous_status: Option<u8>,
    exit_at: Option<i64>,
}

impl Motion {
    pub fn new(now: i64, reduced: bool) -> Self {
        Self { reduced, shown_at: now, painted: false, seen: Vec::new(), stage_at: [Some(now), None, None, None, None], status: None, previous_status: None, exit_at: None }
    }

    pub fn restart_enter(&mut self, now: i64) {
        self.shown_at = now;
    }

    pub fn painted(&mut self) {
        self.painted = true;
    }

    pub fn observe(&mut self, card: &Card, now: i64) {
        for at in &mut self.stage_at[1..=card.stage as usize] {
            at.get_or_insert(now);
        }
        let hold = if card.dismissed {
            Some(0)
        } else if card.failure.is_some() {
            Some(ERROR_HOLD_MS)
        } else if card.stage == Stage::Joined {
            Some(JOINED_HOLD_MS)
        } else {
            None
        };
        if let Some(hold) = hold {
            let at = now + hold;
            self.exit_at = Some(self.exit_at.map_or(at, |e| e.min(at)));
        }
    }

    pub fn dismiss(&mut self, now: i64) {
        self.exit_at = Some(self.exit_at.map_or(now, |e| e.min(now)));
    }

    pub fn arrival(&mut self, key: Key, present: bool, now: i64) -> Option<Fade> {
        if !present {
            return None;
        }
        let at = match self.seen.iter().find(|(k, _)| *k == key) {
            Some(&(_, at)) => at,
            None => {
                let at = if self.painted { now } else { i64::MIN / 2 };
                self.seen.push((key, at));
                at
            }
        };
        let p = ease_out(progress(at, now, ARRIVE_MS));
        Some(Fade { opacity: p, rise: if self.reduced { 0.0 } else { 4.0 * (1.0 - p) } })
    }

    pub fn status(&mut self, kind: u8, now: i64) -> (f32, Option<u8>) {
        match self.status {
            Some((k, _)) if k == kind => {}
            Some((k, _)) => {
                self.previous_status = Some(k);
                self.status = Some((kind, if self.painted { now } else { i64::MIN / 2 }));
            }
            None => self.status = Some((kind, i64::MIN / 2)),
        }
        let since = self.status.map_or(i64::MIN / 2, |(_, at)| at);
        let p = ease_out(progress(since, now, ARRIVE_MS));
        (p, if p < 1.0 { self.previous_status } else { None })
    }

    pub fn rail(&self, step: usize, card: &Card, now: i64) -> f32 {
        let current = card.stage as usize;
        if card.stage == Stage::Joined || step < current {
            return 1.0;
        }
        if step > current || card.failure.is_some() {
            return 0.0;
        }
        let tau = if card.stage == Stage::Finding { 900.0 } else { 260.0 };
        let t = now.saturating_sub(self.stage_at[step].unwrap_or(now)) as f32;
        0.92 * (1.0 - (-t / tau).exp())
    }

    pub fn pulse(&self, now: i64) -> f32 {
        if self.reduced {
            return 1.0;
        }
        let phase = (now.rem_euclid(PULSE_MS as i64) as f32 / PULSE_MS) * std::f32::consts::TAU;
        1.0 - 0.65 * (0.5 - 0.5 * phase.cos())
    }

    pub fn card(&self, now: i64) -> (f32, f32, f32) {
        let enter = ease_out(progress(self.shown_at, now, ENTER_MS));
        let leave = self.exit_at.map_or(0.0, |at| ease_in(progress(at, now, EXIT_MS)));
        let opacity = enter * (1.0 - leave);
        if self.reduced {
            return (opacity, 0.0, 1.0);
        }
        (opacity, 14.0 * (1.0 - enter), (0.97 + 0.03 * enter) * (1.0 - 0.02 * leave))
    }

    pub fn finished(&self, now: i64) -> bool {
        self.exit_at.is_some_and(|at| now >= at + EXIT_MS)
    }

    pub fn busy(&self, now: i64) -> bool {
        let fading = self.seen.iter().any(|&(_, at)| now - at < ARRIVE_MS) || self.status.is_some_and(|(_, at)| now - at < ARRIVE_MS);
        now - self.shown_at < ENTER_MS || self.exit_at.is_some_and(|at| now >= at) || fading
    }

    pub fn exit_in_ms(&self, now: i64) -> Option<i64> {
        self.exit_at.map(|at| (at - now).max(0))
    }
}

#[cfg(test)]
mod tests {
    use crate::model::{Failure, LaunchEvent};
    use super::*;

    #[test]
    fn easing_curves_start_and_end_in_place() {
        assert!(ease_out(0.0).abs() < 1e-3 && (ease_out(1.0) - 1.0).abs() < 1e-3);
        assert!(ease_out(0.3) > 0.6, "the enter curve front-loads its motion");
        assert!(ease_in(0.3) < 0.2, "the exit curve starts slow");
    }

    #[test]
    fn things_on_the_first_frame_do_not_fade() {
        let mut m = Motion::new(0, false);
        assert_eq!(m.arrival(Key::Name, true, 0), Some(Fade::FULL));
        m.painted();
        let late = m.arrival(Key::Players, true, 100).unwrap();
        assert!(late.opacity < 0.1 && late.rise > 3.9);
        assert_eq!(m.arrival(Key::Players, true, 100 + ARRIVE_MS), Some(Fade::FULL));
        assert_eq!(m.arrival(Key::Region, false, 100), None);
    }

    #[test]
    fn reduced_motion_keeps_opacity_only() {
        let mut m = Motion::new(0, true);
        m.painted();
        assert_eq!(m.card(100).1, 0.0);
        assert_eq!(m.card(100).2, 1.0);
        assert_eq!(m.arrival(Key::Name, true, 50).unwrap().rise, 0.0);
        assert_eq!(m.pulse(550), 1.0);
    }

    #[test]
    fn the_rail_fills_the_current_step_and_snaps_the_rest() {
        let mut card = Card::default();
        let mut m = Motion::new(0, false);
        m.observe(&card, 0);
        assert_eq!(m.rail(0, &card, 0), 0.0);
        let early = m.rail(0, &card, 260);
        assert!((early - 0.92 * (1.0 - (-1.0f32).exp())).abs() < 1e-4);
        assert!(m.rail(0, &card, 60_000) <= 0.92);
        card.stage = Stage::Finding;
        m.observe(&card, 1_000);
        assert_eq!(m.rail(0, &card, 1_000), 1.0);
        assert_eq!(m.rail(1, &card, 1_000), 1.0);
        assert!(m.rail(2, &card, 1_900) < 0.92 * 0.64, "finding fills slower");
        assert_eq!(m.rail(3, &card, 1_900), 0.0);
        card.stage = Stage::Joined;
        assert_eq!(m.rail(4, &card, 1_900), 1.0);
    }

    #[test]
    fn the_card_leaves_after_its_hold() {
        let mut card = Card::default();
        let mut m = Motion::new(0, false);
        card.stage = Stage::Joined;
        m.observe(&card, 3_000);
        m.observe(&card, 3_500);
        assert!(!m.finished(3_000 + JOINED_HOLD_MS + EXIT_MS - 1));
        assert!(m.finished(3_000 + JOINED_HOLD_MS + EXIT_MS));
        let mut card = Card::default();
        let mut m = Motion::new(0, false);
        card.apply(LaunchEvent::Failed(Failure::GaveUp));
        m.observe(&card, 100);
        assert!(m.finished(100 + ERROR_HOLD_MS + EXIT_MS));
        m.dismiss(200);
        assert!(m.finished(200 + EXIT_MS), "a dismiss cuts the hold short");
    }

    #[test]
    fn a_status_change_crossfades_from_the_old_one() {
        let mut m = Motion::new(0, false);
        assert_eq!(m.status(0, 0), (1.0, None));
        m.painted();
        let (p, old) = m.status(1, 500);
        assert!(p < 0.01);
        assert_eq!(old, Some(0));
        assert_eq!(m.status(1, 500 + ARRIVE_MS), (1.0, None));
    }
}
