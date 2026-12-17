use std::path::{Path, PathBuf};
use std::sync::Arc;

use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::{ID2D1Brush, ID2D1Geometry, ID2D1PathGeometry};
use windows::Win32::Graphics::Direct3D11::ID3D11Device;
use windows::core::{Interface, Result};
use windows_numerics::Matrix3x2;

use super::Look;
use super::gfx::{BakedShadow, Gfx, Image, rect, rotation_around, rounded, scale_around, v};
use super::look::{self, Rgba, Tokens};
use super::motion::{Fade, Key, Motion};
use super::path::{Pt, icons, seal};
use super::text::{Align, Style, Text};
use super::wic::{self, DecodedImage, Lookup};
use crate::brand::Brand;
use crate::model::{Card, Failure, Server, Stage};
use crate::strings;

pub const W: f32 = 480.0;
pub const SLOT_H: f32 = 520.0;
pub const SIDE: f32 = 72.0;
pub const TOP: f32 = 48.0;
pub const BOTTOM: f32 = 120.0;

const PAD: f32 = 20.0;
const BANNER_H: f32 = 248.0;
const ICON_Y: f32 = 194.0;
const ICON: f32 = 72.0;
const MARK_SHARE: f32 = 0.625;
const TEXT_X: f32 = 106.0;
const TEXT_W: f32 = W - TEXT_X - PAD;
const NAME_Y: f32 = 219.0;
const CREATOR_Y: f32 = 245.0;
const ID_BOTTOM: f32 = 262.0;
const STATS_Y: f32 = 278.0;
const STATS_H: f32 = 58.0;
const TILE_W: f32 = (W - 2.0 * PAD) / 4.0;
const STATUS_Y: f32 = 350.0;
const RAIL_Y: f32 = 378.0;
const CARD_H: f32 = 425.0;

const WHITE: Rgba = Rgba(1.0, 1.0, 1.0, 1.0);
const BLACK: Rgba = Rgba(0.0, 0.0, 0.0, 1.0);
const NEUTRAL: Rgba = Rgba(127.0 / 255.0, 127.0 / 255.0, 127.0 / 255.0, 0.14);

pub fn window_size() -> (f32, f32) {
    (W + 2.0 * SIDE, TOP + SLOT_H + BOTTOM)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hit {
    Close,
    Install,
    Open,
    Dismiss,
    Card,
}

pub struct Words {
    language: String,
    app: String,
    decimal: char,
    stages: [String; 5],
    rail: [String; 5],
    slow: String,
    players: String,
    rating: String,
    server: String,
    region: String,
    public: String,
    specific: String,
    private: String,
    unknown: String,
    open: String,
    close: String,
    install: String,
}

impl Words {
    pub fn new(language: &str, app: &str) -> Self {
        let t = |key: &'static str| strings::t(language, key, &[("app", &app)]);
        Self {
            language: language.to_owned(),
            app: app.to_owned(),
            decimal: if look::decimal_comma(language) { ',' } else { '.' },
            stages: [t("Starting Roblox"), t("Roblox is up"), t("Finding a server"), t("Joining server"), t("Joined")],
            rail: [t("Launch"), t("Roblox up"), t("Server"), t("Joining"), t("Joined")],
            slow: t("Roblox is taking longer than usual"),
            players: t("Players"),
            rating: t("Rating"),
            server: t("Server"),
            region: t("Region"),
            public: t("Public"),
            specific: t("Specific"),
            private: t("Private"),
            unknown: t("Unknown"),
            open: t("Open {app}"),
            close: t("Close"),
            install: t("Install Roblox"),
        }
    }

    fn t(&self, key: &'static str, args: &[(&str, &dyn std::fmt::Display)]) -> String {
        let mut all = vec![("app", &self.app as &dyn std::fmt::Display)];
        all.extend_from_slice(args);
        strings::t(&self.language, key, &all)
    }

    pub fn status(&self, card: &Card) -> String {
        match (&card.failure, card.slow) {
            (Some(f), _) => self.failure(f).0,
            (None, true) => self.slow.clone(),
            (None, false) => self.stages[card.stage as usize].clone(),
        }
    }

    pub fn failure(&self, f: &Failure) -> (String, String) {
        let t = |key| self.t(key, &[]);
        match f {
            Failure::NotInstalled => (t("Roblox isn't installed"), t("Install Roblox, then open the game again.")),
            Failure::QaBlocked => (t("This QA build is locked"), t("Open {app} and sign in to the QA channel to play.")),
            Failure::Blocked(why) => (t("Couldn't start Roblox"), why.clone()),
            Failure::StartFailed => (t("Roblox didn't start"), t("Roblox closed before it opened. Open {app} to try again.")),
            Failure::AuthFailed => (t("Couldn't sign in"), t("Roblox couldn't sign in to this account. Open {app} to check it.")),
            Failure::Disconnected(Some(reason)) => (t("Couldn't join"), reason.clone()),
            Failure::Disconnected(None) => (t("Couldn't join"), t("Roblox lost the connection before the game loaded.")),
            Failure::GaveUp => (t("Roblox isn't responding"), t("Roblox didn't start within a minute. Open {app} to try again.")),
        }
    }

    pub fn seconds(&self, ms: i64) -> String {
        look::seconds(ms, self.decimal)
    }

    pub fn title(&self, card: &Card) -> String {
        let game = card.game.as_ref().map_or_else(|| self.t("Roblox", &[]), |g| g.name.clone());
        self.t("{game} launching: {status}", &[("game", &game), ("status", &self.status(card))])
    }
}

type MarkLayer = (ID2D1PathGeometry, Rgba, Option<(f32, Pt)>);

struct Geo {
    people: ID2D1PathGeometry,
    thumb: ID2D1PathGeometry,
    servers: ID2D1PathGeometry,
    lock: ID2D1PathGeometry,
    user_plus: ID2D1PathGeometry,
    globe: ID2D1PathGeometry,
    x: ID2D1PathGeometry,
    tick: ID2D1PathGeometry,
    seal: ID2D1PathGeometry,
    diamond: ID2D1PathGeometry,
    mark: Vec<MarkLayer>,
    mark_ptr: usize,
    view: f32,
}

impl Geo {
    fn new(g: &Gfx, brand: &Brand) -> Result<Self> {
        Ok(Self {
            people: g.geometry(icons::PEOPLE)?,
            thumb: g.geometry(icons::THUMB_UP)?,
            servers: g.geometry(icons::SERVERS)?,
            lock: g.geometry(icons::LOCK)?,
            user_plus: g.geometry(icons::USER_PLUS)?,
            globe: g.geometry(icons::GLOBE)?,
            x: g.geometry(icons::X)?,
            tick: g.geometry(icons::TICK)?,
            seal: g.polygon(&seal(16, 6.7, 5.5, Pt(8.0, 8.0)))?,
            diamond: g.polygon(&[Pt(6.0, 1.6), Pt(10.4, 6.0), Pt(6.0, 10.4), Pt(1.6, 6.0)])?,
            mark: brand.mark.iter().map(|l| Ok((g.geometry(l.shapes)?, Rgba::hex(l.color), l.turn))).collect::<Result<_>>()?,
            mark_ptr: brand.mark.as_ptr() as usize,
            view: brand.view,
        })
    }

    fn set_brand(&mut self, g: &Gfx, brand: &Brand) -> Result<()> {
        let ptr = brand.mark.as_ptr() as usize;
        if self.mark_ptr == ptr && (self.view - brand.view).abs() < f32::EPSILON {
            return Ok(());
        }
        self.mark = brand.mark.iter().map(|l| Ok((g.geometry(l.shapes)?, Rgba::hex(l.color), l.turn))).collect::<Result<_>>()?;
        self.mark_ptr = ptr;
        self.view = brand.view;
        Ok(())
    }
}

struct Picture {
    path: PathBuf,
    image: Option<Image>,
    decoded: Option<Arc<DecodedImage>>,
}

pub struct Painter {
    pub gfx: Gfx,
    pub t: Tokens,
    pub words: Words,
    geo: Geo,
    images: Vec<Picture>,
    awaiting_gpu: bool,
    shadows: Vec<((u32, u32), BakedShadow)>,
    icon_shadow: Option<BakedShadow>,
    card_shape: Option<(u32, u32, ID2D1Geometry)>,
    banner_placeholder: Option<ID2D1Brush>,
    banner_fade: Option<ID2D1Brush>,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
    pub hits: Vec<(Hit, D2D_RECT_F)>,
    pub card_rect: D2D_RECT_F,
    can_open: bool,
}

pub struct Frame<'a> {
    pub card: &'a Card,
    pub now: i64,
    pub hover: Option<Hit>,
}

impl Painter {
    pub fn new(gfx: Gfx, t: Tokens, brand: &Brand) -> Result<Self> {
        let geo = Geo::new(&gfx, brand)?;
        let words = Words::new(gfx.fonts.language(), &brand.name);
        let awaiting_gpu = gfx.warp;
        Ok(Self {
            gfx,
            t,
            words,
            geo,
            images: Vec::new(),
            awaiting_gpu,
            shadows: Vec::new(),
            icon_shadow: None,
            card_shape: None,
            banner_placeholder: None,
            banner_fade: None,
            wake: None,
            hits: Vec::with_capacity(8),
            card_rect: rect(0.0, 0.0, 0.0, 0.0),
            can_open: brand.open.is_some(),
        })
    }

    pub fn set_wake(&mut self, wake: Arc<dyn Fn() + Send + Sync>) {
        self.wake = Some(wake);
    }

    pub fn reconfigure(&mut self, look: &Look, brand: &Brand, windows_light: bool) -> Result<()> {
        let language = if look.language.is_empty() { "en" } else { look.language.as_str() };
        let rtl = language.starts_with("ar");
        self.gfx.fonts.set_language(language, rtl);
        let next_tokens = Tokens::of(look, windows_light);
        if next_tokens != self.t {
            self.t = next_tokens;
            self.shadows.clear();
            self.icon_shadow = None;
            self.card_shape = None;
            self.banner_placeholder = None;
            self.banner_fade = None;
        }
        if self.words.language != language || self.words.app != brand.name {
            self.words = Words::new(language, &brand.name);
        }
        self.geo.set_brand(&self.gfx, brand)?;
        self.can_open = brand.open.is_some();
        self.images.clear();
        self.hits.clear();
        Ok(())
    }

    fn rtl(&self) -> bool {
        self.gfx.fonts.rtl()
    }

    fn x(&self, x: f32, w: f32) -> f32 {
        if self.rtl() { W - x - w } else { x }
    }

    fn image(&mut self, path: &Path) -> Option<&Image> {
        if let Some(idx) = self.images.iter().position(|p| p.path == path) {
            return self.images[idx].image.as_ref();
        }
        let decoded = match &self.wake {
            Some(wake) => match wic::lookup_or_decode_async(path, wake.clone()) {
                Lookup::Ready(img) => img,
                Lookup::Pending => return None,
            },
            None => wic::decode_sync(path),
        };
        let image = decoded.as_ref().and_then(|d| self.gfx.image_pbgra(d.w, d.h, &d.pbgra).ok());
        if image.is_none() {
            log::debug!("launch card: an image didn't decode");
        }
        self.images.push(Picture { path: path.to_owned(), image, decoded: decoded.filter(|_| self.awaiting_gpu) });
        self.images.last().and_then(|p| p.image.as_ref())
    }

    pub fn switch(&mut self, gpu: Option<&ID3D11Device>) -> Result<()> {
        self.awaiting_gpu = false;
        let adopted = gpu.map_or(Ok(()), |d3d| self.gfx.adopt(d3d, false));
        for p in &mut self.images {
            let decoded = p.decoded.take();
            if gpu.is_some() && adopted.is_ok() {
                p.image = decoded.and_then(|d| self.gfx.image_pbgra(d.w, d.h, &d.pbgra).ok());
            }
        }
        self.reset_device_caches();
        adopted
    }

    pub fn adopt_new_device(&mut self, d3d: &ID3D11Device, warp: bool) -> Result<()> {
        self.awaiting_gpu = warp;
        self.gfx.adopt(d3d, warp)?;
        self.images.clear();
        self.reset_device_caches();
        Ok(())
    }

    fn shadow(&mut self, w: f32, h: f32, radius: f32, blur: f32, c: Rgba) -> Option<BakedShadow> {
        let key = ((w * 10.0) as u32 ^ ((blur as u32) << 24), (h * 10.0) as u32 ^ (((self.gfx.dpi() as u32) & 0xff) << 24));
        if let Some((_, baked)) = self.shadows.iter().find(|(k, _)| *k == key) {
            return Some(baked.clone());
        }
        let baked = self.gfx.bake_shadow(w, h, radius, blur, c).inspect_err(|e| log::debug!("launch card: no shadow: {e}")).ok()?;
        self.shadows.push((key, baked.clone()));
        Some(baked)
    }

    fn cached_shadow(&self, w: f32, h: f32, blur: f32) -> Option<BakedShadow> {
        let key = ((w * 10.0) as u32 ^ ((blur as u32) << 24), (h * 10.0) as u32 ^ (((self.gfx.dpi() as u32) & 0xff) << 24));
        self.shadows.iter().find(|(k, _)| *k == key).map(|(_, b)| b.clone())
    }

    pub fn prepare(&mut self, card: &Card) {
        let h = self.height(card);
        let r = self.t.r(22.0);
        let _ = self.shadow(W - 24.0, h - 24.0, (r - 12.0).max(0.0), 80.0, self.t.shadow);
        if self.icon_shadow.is_none() {
            self.icon_shadow = self.shadow(ICON, ICON, self.t.r(18.0), 20.0, BLACK.alpha(0.4));
        }
    }

    fn card_clip(&mut self, h: f32, r: f32) -> Result<ID2D1Geometry> {
        let (hk, rk) = ((h * 10.0) as u32, (r * 10.0) as u32);
        if let Some((ch, cr, ref g)) = self.card_shape
            && ch == hk
            && cr == rk
        {
            return Ok(g.clone());
        }
        let g = self.gfx.round_geometry(&rounded(0.0, 0.0, W, h, r))?;
        self.card_shape = Some((hk, rk, g.clone()));
        Ok(g)
    }

    pub fn reset_device_caches(&mut self) {
        self.shadows.clear();
        self.icon_shadow = None;
        self.banner_placeholder = None;
        self.banner_fade = None;
    }

    fn layout(&self, s: &str, st: Style) -> Option<Text> {
        self.gfx.fonts.layout(s, st).inspect_err(|e| log::debug!("launch card: text layout failed: {e}")).ok()
    }

    pub fn height(&self, card: &Card) -> f32 {
        match &card.failure {
            None => CARD_H,
            Some(f) => {
                let reason = self.layout(&self.words.failure(f).1, Style::new(13.0, 400).width(W - 2.0 * PAD).lines(3, 18.85));
                STATS_Y + 18.0 + 10.0 + reason.map_or(19.0, |r| r.h) + 12.0 + 34.0 + PAD
            }
        }
    }

    pub fn paint(&mut self, f: &Frame, m: &mut Motion) -> Result<()> {
        let h = self.height(f.card);
        let (left, top) = (SIDE, TOP + (SLOT_H - h) / 2.0);
        let (opacity, dy, scale) = m.card(f.now);
        let centre = v(left + W / 2.0, top + h / 2.0);
        let place = Matrix3x2::translation(left, top) * scale_around(scale, scale, centre) * Matrix3x2::translation(0.0, dy);
        self.card_rect = rect(left, top, W, h);
        self.hits.clear();
        let r = self.t.r(22.0);
        let card_shape = self.card_clip(h, r)?;
        let shadow = self.cached_shadow(W - 24.0, h - 24.0, 80.0);
        let before = self.gfx.push_transform(place);
        let outer_bounds = rect(-SIDE, -TOP, W + 2.0 * SIDE, h + TOP + BOTTOM);
        let has_outer = opacity < 0.999;
        if has_outer {
            self.gfx.push_layer(outer_bounds, None, opacity);
        }
        if let Some(sh) = &shadow {
            self.gfx.draw_shadow(sh, 12.0, 12.0 + 32.0);
        }
        self.gfx.stroke_round(&rounded(-0.5, -0.5, W + 1.0, h + 1.0, r + 0.5), self.t.line, 1.0);
        self.gfx.push_layer(rect(0.0, 0.0, W, h), Some(&card_shape), 1.0);
        let result = self.body(f, m, h);
        self.gfx.pop_layer();
        if has_outer {
            self.gfx.pop_layer();
        }
        self.gfx.restore(before);
        m.painted();
        result
    }

    fn body(&mut self, f: &Frame, m: &mut Motion, h: f32) -> Result<()> {
        let (t, now, card) = (self.t, f.now, f.card);
        self.gfx.fill_rect(rect(0.0, 0.0, W, h), t.float);
        self.banner(card, m, now)?;
        self.chip(card, m, now)?;
        self.close(f.hover == Some(Hit::Close));
        self.icon(card, m, now)?;
        self.identity(card, m, now);
        match &card.failure {
            Some(fail) => self.error(fail, f.hover),
            None => {
                self.stats(card, m, now);
                self.status(card, m, now);
                self.rail(card, m, now);
            }
        }
        self.hits.push((Hit::Card, rect(0.0, 0.0, W, h)));
        Ok(())
    }

    fn banner(&mut self, card: &Card, m: &mut Motion, now: i64) -> Result<()> {
        let t = self.t;
        let area = rect(0.0, 0.0, W, BANNER_H);
        if self.banner_placeholder.is_none() {
            let (sin, cos) = (160f32.to_radians().sin(), 160f32.to_radians().cos());
            let len = W * sin.abs() + BANNER_H * cos.abs();
            let (cx, cy, dx, dy) = (W / 2.0, BANNER_H / 2.0, sin * len / 2.0, -cos * len / 2.0);
            let b: ID2D1Brush = self.gfx.gradient(&[(0.0, t.s3), (0.7, t.s1)], v(cx - dx, cy - dy), v(cx + dx, cy + dy))?.cast()?;
            self.banner_placeholder = Some(b);
        }
        if let Some(placeholder) = &self.banner_placeholder {
            self.gfx.fill_with(area, placeholder);
        }
        let img = card.game.as_ref().and_then(|g| g.banner.clone()).and_then(|p| self.image(&p).cloned());
        if let Some(fade) = m.arrival(Key::Banner, img.is_some(), now)
            && let Some(img) = img
        {
            self.gfx.cover(&img, area, fade.opacity);
        }
        if self.banner_fade.is_none() {
            let b: ID2D1Brush = self.gfx.gradient(&[(0.4, t.float.alpha(0.0)), (1.0, t.float)], v(0.0, 0.0), v(0.0, BANNER_H))?.cast()?;
            self.banner_fade = Some(b);
        }
        if let Some(fade) = &self.banner_fade {
            self.gfx.fill_with(area, fade);
        }
        Ok(())
    }

    fn chip(&mut self, card: &Card, m: &mut Motion, now: i64) -> Result<()> {
        let Some(a) = card.account.clone() else { return Ok(()) };
        let Some(fade) = m.arrival(Key::Chip, true, now) else { return Ok(()) };
        let Some(name) = self.layout(&a.name, Style::new(12.0, 500).at_most(200.0)) else { return Ok(()) };
        let w = 4.0 + 20.0 + 7.0 + name.w + 12.0;
        let (x, y) = (self.x(12.0, w), 12.0 + fade.rise);
        let r = self.t.r(14.0);
        let avatar_x = self.x(12.0 + 4.0, 20.0);
        let (ax, ay) = (avatar_x + 10.0, y + 14.0);
        let swatch = look::swatch(a.color.as_deref(), a.user_id);
        let headshot = a.headshot.as_deref().and_then(|p| self.image(p).cloned());
        let shot_fade = m.arrival(Key::Headshot, headshot.is_some(), now);
        let initials = self.layout(&look::initials(&a.name), Style::new(9.0, 600).width(20.0).align(Align::Center));
        let text_x = self.x(12.0 + 4.0 + 20.0 + 7.0, name.w);
        self.gfx.layer(rect(x - 1.0, y - 1.0, w + 2.0, 30.0), None, fade.opacity, || {
            self.gfx.fill_round(&rounded(x, y, w, 28.0, r), Rgba(10.0 / 255.0, 10.0 / 255.0, 10.0 / 255.0, 0.6));
            self.gfx.stroke_round(&rounded(x + 0.5, y + 0.5, w - 1.0, 27.0, r - 0.5), WHITE.alpha(0.14), 1.0);
            self.gfx.circle(ax, ay, 10.0, swatch);
            let shot = shot_fade.map_or(0.0, |s| s.opacity);
            if shot < 1.0
                && let Some(i) = &initials
            {
                self.gfx.text(i, avatar_x, ay - i.h / 2.0, look::ink(swatch).alpha(1.0 - shot));
            }
            if let Some(img) = &headshot {
                self.gfx.image_circle(img, ax, ay, 10.0, shot);
            }
            self.gfx.text(&name, text_x, y + 14.0 - name.h / 2.0, WHITE);
        });
        Ok(())
    }

    fn close(&mut self, hover: bool) {
        let x = self.x(W - 12.0 - 28.0, 28.0);
        let r = self.t.r(14.0);
        self.gfx.fill_round(&rounded(x, 12.0, 28.0, 28.0, r), BLACK.alpha(0.45));
        if hover {
            self.gfx.fill_round(&rounded(x, 12.0, 28.0, 28.0, r), NEUTRAL);
        }
        self.gfx.icon(&self.geo.x, x + 6.0, 18.0, 16.0, WHITE);
        self.hits.push((Hit::Close, rect(x, 12.0, 28.0, 28.0)));
    }

    fn icon(&mut self, card: &Card, m: &mut Motion, now: i64) -> Result<()> {
        let t = self.t;
        let x = self.x(PAD, ICON);
        let r = t.r(18.0);
        if let Some(sh) = &self.icon_shadow {
            self.gfx.draw_shadow(sh, x, ICON_Y + 8.0);
        }
        self.gfx.fill_round(&rounded(x - 3.0, ICON_Y - 3.0, ICON + 6.0, ICON + 6.0, r + 3.0), t.float);
        self.gfx.fill_round(&rounded(x, ICON_Y, ICON, ICON, r), Rgba::hex(0x1c1c1e));
        let scale = ICON * MARK_SHARE / self.geo.view;
        let inset = ICON * (1.0 - MARK_SHARE) / 2.0;
        self.gfx.with(Matrix3x2::scale(scale, scale) * Matrix3x2::translation(x + inset, ICON_Y + inset), || {
            for (shape, color, turn) in &self.geo.mark {
                match turn {
                    Some((deg, Pt(cx, cy))) => self.gfx.with(rotation_around(*deg, v(*cx, *cy)), || self.gfx.fill(shape, *color)),
                    None => self.gfx.fill(shape, *color),
                }
            }
        });
        let path = card.game.as_ref().and_then(|g| g.icon.clone());
        let img = path.as_deref().and_then(|p| self.image(p).cloned());
        if let Some(fade) = m.arrival(Key::Icon, img.is_some(), now)
            && let Some(img) = img
        {
            self.gfx.image_round(&img, &rounded(x, ICON_Y, ICON, ICON, r), fade.opacity);
        }
        Ok(())
    }

    fn skeleton(&self, x: f32, y: f32, w: f32, h: f32) {
        let x = self.x(x, w);
        self.gfx.fill_round(&rounded(x, y, w, h, self.t.r(6.0)), self.t.skeleton);
    }

    fn faded(&self, bounds: D2D_RECT_F, fade: Fade, draw: impl FnOnce(f32)) {
        if fade.opacity >= 0.999 {
            draw(0.0);
        } else {
            self.gfx.layer(bounds, None, fade.opacity, || draw(fade.rise));
        }
    }

    fn identity(&mut self, card: &Card, m: &mut Motion, now: i64) {
        let t = self.t;
        let failed = card.game.is_none() && card.game_failed.is_some();
        let name = match &card.game {
            Some(g) => Some(g.name.clone()),
            None if failed => Some(self.words.t("Place {id}", &[("id", &card.game_failed.unwrap_or_default())])),
            None => None,
        };
        let creator = card.game.as_ref().filter(|g| !g.creator.is_empty()).map(|g| (self.words.t("by {name}", &[("name", &g.creator)]), g.verified));
        let sub_h = self.gfx.fonts.line_height(12.0);
        let has_sub = creator.is_some() || !failed && card.game.is_none();
        let name_layout = name.as_ref().and_then(|n| self.layout(n, Style::new(20.0, 600).width(TEXT_W).lines(2, 24.0).tracking(-0.3)));
        let lines = name_layout.as_ref().map_or(1.0, |l| (l.h / 24.0).round().max(1.0));
        let name_y = if has_sub { NAME_Y - 24.0 * (lines - 1.0) } else { ID_BOTTOM - 24.0 * lines };
        let name_x = self.x(TEXT_X, TEXT_W);
        match (&name_layout, m.arrival(Key::Name, name_layout.is_some(), now)) {
            (Some(l), Some(fade)) => self.faded(rect(name_x - 2.0, name_y - 2.0, TEXT_W + 4.0, l.h + 10.0), fade, |rise| self.gfx.text(l, name_x, name_y + rise, t.fg)),
            _ => self.skeleton(TEXT_X, NAME_Y + 3.0, 220.0, 18.0),
        }
        let seal_room = if creator.as_ref().is_some_and(|c| c.1) { 15.0 } else { 0.0 };
        let layout = creator.as_ref().and_then(|(c, _)| self.layout(c, Style::new(12.0, 400).width(TEXT_W - seal_room)));
        match (layout, m.arrival(Key::Creator, creator.is_some(), now)) {
            (Some(l), Some(fade)) => {
                let box_x = self.x(TEXT_X, TEXT_W - seal_room);
                let seal_x = if self.rtl() { box_x + l.left - 3.0 - 12.0 } else { box_x + l.left + l.w + 3.0 };
                let verified = creator.as_ref().is_some_and(|c| c.1);
                self.faded(rect(self.x(TEXT_X, TEXT_W) - 2.0, CREATOR_Y - 2.0, TEXT_W + 4.0, sub_h + 10.0), fade, |rise| {
                    let y = CREATOR_Y + rise + (sub_h - l.h) / 2.0;
                    self.gfx.text(&l, box_x, y, t.fg3);
                    if verified {
                        self.seal(seal_x, CREATOR_Y + rise + sub_h / 2.0 - 6.0 + 0.5);
                    }
                });
            }
            _ if has_sub => self.skeleton(TEXT_X, CREATOR_Y + (sub_h - 10.8) / 2.0, 120.0, 10.8),
            _ => {}
        }
    }

    fn seal(&self, x: f32, y: f32) {
        let (t, geo) = (self.t, &self.geo);
        self.gfx.with(Matrix3x2::scale(0.75, 0.75) * Matrix3x2::translation(x, y), || {
            self.gfx.fill(&geo.seal, t.fg2);
            self.gfx.stroke(&geo.seal, t.fg2, 0.9);
            self.gfx.stroke(&geo.tick, t.float, 1.7);
        });
    }

    fn stats(&mut self, card: &Card, m: &mut Motion, now: i64) {
        let t = self.t;
        let r = t.r(14.0);
        self.gfx.fill_round(&rounded(PAD, STATS_Y, W - 2.0 * PAD, STATS_H, r), t.s1);
        self.gfx.stroke_round(&rounded(PAD + 0.5, STATS_Y + 0.5, W - 2.0 * PAD - 1.0, STATS_H - 1.0, (r - 0.5).max(0.0)), t.line, 1.0);
        for i in 1..4 {
            let x = PAD + TILE_W * i as f32;
            self.gfx.fill_rect(rect(x - 0.5, STATS_Y, 1.0, STATS_H), t.line);
        }
        let failed = card.game.is_none() && card.game_failed.is_some();
        let players = card.game.as_ref().map(|g| look::compact(g.playing, self.words.decimal));
        let rating = card.game.as_ref().map(|g| g.rating_pct.map_or_else(|| "—".to_owned(), |p| format!("{p}%")));
        let (server_icon, server) = match card.server.clone().unwrap_or(Server::Public) {
            Server::Public => (self.geo.servers.clone(), self.words.public.clone()),
            Server::Specific => (self.geo.servers.clone(), self.words.specific.clone()),
            Server::Private => (self.geo.lock.clone(), self.words.private.clone()),
            Server::Friend(name) => (self.geo.user_plus.clone(), name.unwrap_or_else(|| self.words.unknown.clone())),
        };
        let region = match &card.region {
            Some(Some(r)) => Some(r.clone()),
            Some(None) => Some(self.words.unknown.clone()),
            None if card.done() => Some(self.words.unknown.clone()),
            None => None,
        };
        let tiles = [
            (self.geo.people.clone(), self.words.players.clone(), players.or_else(|| failed.then(|| "—".to_owned())), 40.0, Some(Key::Players), Style::new(13.5, 600).width(TILE_W - 24.0).tnum().ltr()),
            (self.geo.thumb.clone(), self.words.rating.clone(), rating.or_else(|| failed.then(|| "—".to_owned())), 32.0, Some(Key::Rating), Style::new(13.5, 600).width(TILE_W - 24.0).ltr()),
            (server_icon, self.words.server.clone(), Some(server), 0.0, None, Style::new(13.5, 600).width(TILE_W - 24.0)),
            (self.geo.globe.clone(), self.words.region.clone(), region, 56.0, Some(Key::Region), Style::new(13.5, 600).width(TILE_W - 24.0)),
        ];
        let label_h = self.gfx.fonts.line_height(11.0);
        let value_h = self.gfx.fonts.line_height(13.5);
        for (i, (icon, label, value, skeleton, key, st)) in tiles.into_iter().enumerate() {
            let tx = PAD + TILE_W * i as f32;
            let row = STATS_Y + 10.0 + label_h / 2.0;
            self.gfx.icon(&icon, self.x(tx + 12.0, 11.0), row - 5.5, 11.0, t.fg3);
            if let Some(l) = self.layout(&label, Style::new(11.0, 400).width(TILE_W - 12.0 - 16.0 - 8.0)) {
                self.gfx.text(&l, self.x(tx + 28.0, TILE_W - 36.0), row - l.h / 2.0, t.fg3);
            }
            let vy = STATS_Y + 29.0;
            let fade = match key {
                Some(key) => m.arrival(key, value.is_some(), now),
                None => value.as_ref().map(|_| Fade::FULL),
            };
            let vx = self.x(tx + 12.0, TILE_W - 24.0);
            match (value, fade) {
                (Some(text), Some(fade)) => {
                    if let Some(l) = self.layout(&text, st) {
                        self.faded(rect(vx - 2.0, vy - 2.0, TILE_W - 20.0, value_h + 10.0), fade, |rise| self.gfx.text(&l, vx, vy + rise, t.fg));
                    }
                }
                _ => self.skeleton(tx + 12.0, vy + (value_h - 12.15) / 2.0, skeleton, 12.15),
            }
        }
    }

    fn mark(&self, kind: u8, x: f32, y: f32, alpha: f32) {
        let t = self.t;
        match kind {
            0 => self.gfx.ring(x + 6.0, y + 6.0, 3.9, t.info.alpha(alpha), 2.2),
            1 => self.gfx.circle(x + 6.0, y + 6.0, 4.5, t.ok.alpha(alpha)),
            _ => self.gfx.with(Matrix3x2::translation(x, y), || {
                self.gfx.fill(&self.geo.diamond, t.attention.alpha(alpha));
                self.gfx.stroke(&self.geo.diamond, t.attention.alpha(alpha), 1.2);
            }),
        }
    }

    fn status(&mut self, card: &Card, m: &mut Motion, now: i64) {
        let t = self.t;
        let joined = card.stage == Stage::Joined;
        let kind = if joined { 1 } else if card.slow { 2 } else { 0 };
        let (p, previous) = m.status(card.stage as u8 * 4 + u8::from(card.slow), now);
        let centre = STATUS_Y + 9.0;
        let label_w = W - 2.0 * PAD - 20.0 - 110.0;
        let pulse = m.pulse(now);
        let draw_label = |me: &Self, text: &str, kind: u8, alpha: f32| {
            me.mark(kind, me.x(PAD, 12.0), centre - 6.0, if kind == 0 { alpha * pulse } else { alpha });
            if let Some(l) = me.layout(text, Style::new(13.0, 400).width(label_w)) {
                me.gfx.text(&l, me.x(PAD + 20.0, label_w), centre - l.h / 2.0, t.fg2.alpha(t.fg2.3 * alpha));
            }
        };
        if let Some(prev) = previous {
            let (stage, slow) = (usize::from(prev / 4).min(4), prev % 4 == 1);
            let text = if slow { self.words.slow.clone() } else { self.words.stages[stage].clone() };
            draw_label(self, &text, if stage == 4 { 1 } else { 0 }, 1.0 - p);
        }
        draw_label(self, &self.words.status(card), kind, p);
        let from = card.clicked_at.or(card.spawned_at);
        let timer = if joined {
            let ready = card.ready_ms.or_else(|| Some(card.marks.connected_at? - from?));
            ready.map(|ms| self.words.t("Ready in {seconds} s", &[("seconds", &self.words.seconds(ms))]))
        } else {
            from.map(|f| self.words.t("{seconds} s", &[("seconds", &self.words.seconds(now - f))]))
        };
        if let Some(text) = timer
            && let Some(l) = self.layout(&text, Style::new(13.0, 400).width(140.0).tnum().align(Align::End))
        {
            let x = self.x(W - PAD - 140.0, 140.0);
            self.gfx.text(&l, x, centre - l.h / 2.0, t.fg3);
        }
    }

    fn rail(&mut self, card: &Card, m: &Motion, now: i64) {
        let t = self.t;
        let col = (W - 2.0 * PAD - 16.0) / 5.0;
        let bar = if card.stage == Stage::Joined { t.ok } else { t.accent };
        let r = t.r(2.0);
        for i in 0..5 {
            let cx = self.x(PAD + i as f32 * (col + 4.0), col);
            self.gfx.fill_round(&rounded(cx, RAIL_Y, col, 4.0, r), t.s3);
            let fill = m.rail(i, card, now);
            if fill > 0.0 {
                let w = col * fill;
                let fx = if self.rtl() { cx + col - w } else { cx };
                self.gfx.fill_round(&rounded(fx, RAIL_Y, w, 4.0, r), bar);
            }
            let reached = i <= card.stage as usize;
            if let Some(l) = self.layout(&self.words.rail[i], Style::new(11.0, 400).width(col)) {
                self.gfx.text(&l, cx, RAIL_Y + 4.0 + 7.0, if reached { t.fg } else { t.fg3 });
            }
        }
    }

    fn error(&mut self, fail: &Failure, hover: Option<Hit>) {
        let t = self.t;
        let (title, reason) = self.words.failure(fail);
        self.mark(2, self.x(PAD, 12.0), STATS_Y + 3.0, 1.0);
        if let Some(l) = self.layout(&title, Style::new(14.0, 600).width(W - 2.0 * PAD - 20.0)) {
            self.gfx.text(&l, self.x(PAD + 20.0, W - 2.0 * PAD - 20.0), STATS_Y + 9.0 - l.h / 2.0, t.fg);
        }
        let reason_y = STATS_Y + 18.0 + 10.0;
        let reason_h = match self.layout(&reason, Style::new(13.0, 400).width(W - 2.0 * PAD).lines(3, 18.85)) {
            Some(l) => {
                self.gfx.text(&l, PAD, reason_y, t.fg2);
                l.h
            }
            None => 19.0,
        };
        let y = reason_y + reason_h + 12.0;
        let mut buttons: Vec<_> = self.can_open.then(|| (Hit::Open, self.words.open.clone())).into_iter().collect();
        if *fail == Failure::NotInstalled {
            buttons.insert(0, (Hit::Install, self.words.install.clone()));
        }
        buttons.push((Hit::Dismiss, self.words.close.clone()));
        let mut at = PAD;
        let r = t.r(17.0);
        for (i, (hit, label)) in buttons.into_iter().enumerate() {
            let primary = i == 0;
            let Some(l) = self.layout(&label, Style::new(13.0, if primary { 600 } else { 500 })) else { continue };
            let w = l.w + 28.0;
            let x = self.x(at, w);
            let shape = rounded(x, y, w, 34.0, r);
            if primary {
                self.gfx.fill_round(&shape, t.accent);
            } else {
                self.gfx.fill_round(&shape, t.s2);
                self.gfx.stroke_round(&rounded(x + 0.5, y + 0.5, w - 1.0, 33.0, (r - 0.5).max(0.0)), t.line, 1.0);
            }
            if hover == Some(hit) {
                self.gfx.fill_round(&shape, NEUTRAL);
            }
            self.gfx.text(&l, x + 14.0, y + 17.0 - l.h / 2.0, if primary { t.on_accent } else { t.fg });
            self.hits.push((hit, rect(x, y, w, 34.0)));
            at += w + 8.0;
        }
    }

    pub fn hit(&self, x: f32, y: f32) -> Option<Hit> {
        let (cx, cy) = (x - self.card_rect.left, y - self.card_rect.top);
        self.hits.iter().find(|(_, r)| cx >= r.left && cx < r.right && cy >= r.top && cy < r.bottom).map(|(h, _)| *h)
    }
}
