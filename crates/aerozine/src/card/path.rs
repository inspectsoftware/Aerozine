#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pt(pub f32, pub f32);

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Seg {
    Move(Pt),
    Line(Pt),
    Cubic(Pt, Pt, Pt),
    Arc { to: Pt, radii: Pt, rotation: f32, large: bool, sweep: bool },
    Close,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Shape {
    Path(&'static str),
    Circle { cx: f32, cy: f32, r: f32 },
    Rect { x: f32, y: f32, w: f32, h: f32, r: f32 },
}

struct Tokens<'a> {
    s: &'a [u8],
    i: usize,
}

impl Tokens<'_> {
    fn skip(&mut self) {
        while self.i < self.s.len() && (self.s[self.i].is_ascii_whitespace() || self.s[self.i] == b',') {
            self.i += 1;
        }
    }

    fn command(&mut self) -> Option<u8> {
        self.skip();
        let c = *self.s.get(self.i)?;
        c.is_ascii_alphabetic().then(|| {
            self.i += 1;
            c
        })
    }

    fn number(&mut self) -> Option<f32> {
        self.skip();
        let start = self.i;
        if matches!(self.s.get(self.i), Some(b'-' | b'+')) {
            self.i += 1;
        }
        let mut dot = false;
        while let Some(&c) = self.s.get(self.i) {
            match c {
                b'0'..=b'9' => {}
                b'.' if !dot => dot = true,
                b'e' | b'E' if self.i > start => {
                    self.i += 1;
                    if matches!(self.s.get(self.i), Some(b'-' | b'+')) {
                        self.i += 1;
                    }
                    continue;
                }
                _ => break,
            }
            self.i += 1;
        }
        std::str::from_utf8(&self.s[start..self.i]).ok()?.parse().ok()
    }

    fn flag(&mut self) -> Option<bool> {
        self.skip();
        let c = *self.s.get(self.i)?;
        self.i += 1;
        match c {
            b'0' => Some(false),
            b'1' => Some(true),
            _ => None,
        }
    }

    fn more(&mut self) -> bool {
        self.skip();
        self.s.get(self.i).is_some_and(|c| !c.is_ascii_alphabetic())
    }
}

pub fn parse(d: &str) -> Vec<Seg> {
    let mut t = Tokens { s: d.as_bytes(), i: 0 };
    let (mut out, mut at, mut start) = (Vec::new(), Pt(0.0, 0.0), Pt(0.0, 0.0));
    let mut last_ctrl: Option<Pt> = None;
    while let Some(cmd) = t.command() {
        let rel = cmd.is_ascii_lowercase();
        let base = |at: Pt| if rel { at } else { Pt(0.0, 0.0) };
        let mut nth = 0;
        loop {
            let b = base(at);
            let pt = |t: &mut Tokens| Some(Pt(b.0 + t.number()?, b.1 + t.number()?));
            let seg = match cmd.to_ascii_uppercase() {
                b'M' => {
                    let Some(p) = pt(&mut t) else { return out };
                    if nth == 0 {
                        start = p;
                        Seg::Move(p)
                    } else {
                        Seg::Line(p)
                    }
                }
                b'L' => match pt(&mut t) {
                    Some(p) => Seg::Line(p),
                    None => return out,
                },
                b'H' => match t.number() {
                    Some(x) => Seg::Line(Pt(b.0 + x, at.1)),
                    None => return out,
                },
                b'V' => match t.number() {
                    Some(y) => Seg::Line(Pt(at.0, b.1 + y)),
                    None => return out,
                },
                b'C' => match (pt(&mut t), pt(&mut t), pt(&mut t)) {
                    (Some(c1), Some(c2), Some(p)) => Seg::Cubic(c1, c2, p),
                    _ => return out,
                },
                b'S' => match (pt(&mut t), pt(&mut t)) {
                    (Some(c2), Some(p)) => {
                        let c1 = last_ctrl.map_or(at, |c| Pt(2.0 * at.0 - c.0, 2.0 * at.1 - c.1));
                        Seg::Cubic(c1, c2, p)
                    }
                    _ => return out,
                },
                b'A' => {
                    let (Some(rx), Some(ry), Some(rotation), Some(large), Some(sweep)) = (t.number(), t.number(), t.number(), t.flag(), t.flag()) else { return out };
                    match pt(&mut t) {
                        Some(to) => Seg::Arc { to, radii: Pt(rx.abs(), ry.abs()), rotation, large, sweep },
                        None => return out,
                    }
                }
                b'Z' => Seg::Close,
                _ => return out,
            };
            last_ctrl = match seg {
                Seg::Cubic(_, c2, _) => Some(c2),
                _ => None,
            };
            at = match seg {
                Seg::Move(p) | Seg::Line(p) | Seg::Cubic(_, _, p) | Seg::Arc { to: p, .. } => p,
                Seg::Close => start,
            };
            out.push(seg);
            nth += 1;
            if matches!(seg, Seg::Close) || !t.more() {
                break;
            }
        }
    }
    out
}

pub mod icons {
    use super::Shape::{self, Circle, Path, Rect};

    pub const PEOPLE: &[Shape] = &[Circle { cx: 6.2, cy: 5.5, r: 2.5 }, Path("M1.7 13.6c.3-2.5 2.1-4 4.5-4s4.2 1.5 4.5 4M10.4 3.2a2.5 2.5 0 0 1 0 4.6M12.1 9.8c1.3.6 2 1.9 2.2 3.8")];
    pub const THUMB_UP: &[Shape] = &[Path(
        "M5 7.3v6.2H3.3a.8.8 0 0 1-.8-.8V8.1a.8.8 0 0 1 .8-.8zM5 7.3l2.5-4.5a1.5 1.5 0 0 1 2 1.6l-.3 2.3h3.1a1.4 1.4 0 0 1 1.4 1.7l-.9 3.9a1.4 1.4 0 0 1-1.4 1.2H5",
    )];
    pub const SERVERS: &[Shape] = &[
        Rect { x: 2.5, y: 2.5, w: 11.0, h: 4.5, r: 1.3 },
        Rect { x: 2.5, y: 9.0, w: 11.0, h: 4.5, r: 1.3 },
        Path("M5 4.75h.01M5 11.25h.01"),
    ];
    pub const LOCK: &[Shape] = &[Rect { x: 3.0, y: 7.0, w: 10.0, h: 7.0, r: 2.0 }, Path("M5.25 7V5.1a2.75 2.75 0 0 1 5.5 0V7")];
    pub const USER_PLUS: &[Shape] = &[Circle { cx: 6.4, cy: 5.4, r: 2.7 }, Path("M1.5 14c.3-2.7 2.3-4.4 4.9-4.4 1.4 0 2.6.5 3.4 1.3M12.5 8.3v4.2M10.4 10.4h4.2")];
    pub const GLOBE: &[Shape] = &[Circle { cx: 8.0, cy: 8.0, r: 6.0 }, Path("M2 8h12M8 2c1.6 1.6 2.4 3.6 2.4 6S9.6 12.4 8 14C6.4 12.4 5.6 10.4 5.6 8S6.4 3.6 8 2z")];
    pub const X: &[Shape] = &[Path("M4 4l8 8M12 4l-8 8")];
    pub const TICK: &[Shape] = &[Path("M5.5 8.2l1.7 1.7 3.4-3.6")];
}

pub fn seal(points: usize, outer: f32, inner: f32, centre: Pt) -> Vec<Pt> {
    (0..points * 2)
        .map(|i| {
            let r = if i % 2 == 0 { outer } else { inner };
            let a = (-90.0f32).to_radians() + i as f32 * std::f32::consts::PI / points as f32;
            Pt(centre.0 + r * a.cos(), centre.1 + r * a.sin())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: Pt, b: Pt) -> bool {
        (a.0 - b.0).abs() < 1e-4 && (a.1 - b.1).abs() < 1e-4
    }

    #[test]
    fn relative_moves_lines_and_close() {
        let p = parse("M4 4l8 8M12 4l-8 8");
        assert_eq!(p, [Seg::Move(Pt(4.0, 4.0)), Seg::Line(Pt(12.0, 12.0)), Seg::Move(Pt(12.0, 4.0)), Seg::Line(Pt(4.0, 12.0))]);
        let p = parse("M5 7.3v6.2H3.3z");
        assert_eq!(p, [Seg::Move(Pt(5.0, 7.3)), Seg::Line(Pt(5.0, 13.5)), Seg::Line(Pt(3.3, 13.5)), Seg::Close]);
    }

    #[test]
    fn packed_numbers_and_arc_flags() {
        let p = parse("M3.3 8a.8.8 0 0 1-.8-.8");
        let Seg::Arc { to, radii, large, sweep, .. } = p[1] else { panic!("{p:?}") };
        assert!(close(to, Pt(2.5, 7.2)));
        assert_eq!((radii, large, sweep), (Pt(0.8, 0.8), false, true));
        let p = parse("M10 10a2.5 2.5 0 011 4.6");
        let Seg::Arc { to, large, sweep, .. } = p[1] else { panic!("{p:?}") };
        assert!(close(to, Pt(11.0, 14.6)) && !large && sweep, "flags written without spaces");
    }

    #[test]
    fn smooth_curves_mirror_the_last_control() {
        let p = parse("M8 2c1.6 1.6 2.4 3.6 2.4 6S9.6 12.4 8 14");
        let Seg::Cubic(c1, c2, end) = p[2] else { panic!("{p:?}") };
        assert!(close(c1, Pt(10.4, 10.4)));
        assert!(close(c2, Pt(9.6, 12.4)) && close(end, Pt(8.0, 14.0)));
    }

    #[test]
    fn implicit_lines_after_a_move_and_dots() {
        assert_eq!(parse("M1 1 2 2"), [Seg::Move(Pt(1.0, 1.0)), Seg::Line(Pt(2.0, 2.0))]);
        let dot = parse("M5 4.75h.01");
        assert!(close(match dot[1] { Seg::Line(p) => p, _ => panic!() }, Pt(5.01, 4.75)));
    }

    #[test]
    fn every_icon_parses_completely() {
        for shapes in [icons::PEOPLE, icons::THUMB_UP, icons::SERVERS, icons::LOCK, icons::USER_PLUS, icons::GLOBE, icons::X, icons::TICK] {
            for s in shapes {
                if let Shape::Path(d) = s {
                    let segs = parse(d);
                    let commands = d.bytes().filter(u8::is_ascii_alphabetic).count();
                    assert!(segs.len() >= commands, "{d}: {segs:?}");
                    assert!(matches!(segs[0], Seg::Move(_)));
                }
            }
        }
    }

    #[test]
    fn the_seal_alternates_radii_from_the_top() {
        let s = seal(16, 6.7, 5.5, Pt(8.0, 8.0));
        assert_eq!(s.len(), 32);
        assert!(close(s[0], Pt(8.0, 1.3)));
        assert!((((s[1].0 - 8.0).powi(2) + (s[1].1 - 8.0).powi(2)).sqrt() - 5.5).abs() < 1e-4);
    }
}
