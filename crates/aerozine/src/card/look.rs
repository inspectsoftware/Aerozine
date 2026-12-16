use super::Look;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rgba(pub f32, pub f32, pub f32, pub f32);

impl Rgba {
    pub const fn hex(v: u32) -> Self {
        Self(((v >> 16) & 0xff) as f32 / 255.0, ((v >> 8) & 0xff) as f32 / 255.0, (v & 0xff) as f32 / 255.0, 1.0)
    }

    pub const fn alpha(self, a: f32) -> Self {
        Self(self.0, self.1, self.2, a)
    }

    pub fn parse(s: &str) -> Option<Self> {
        let h = s.trim().strip_prefix('#')?;
        (h.len() == 6).then(|| u32::from_str_radix(h, 16).ok()).flatten().map(Self::hex)
    }

    fn luminance(self) -> f32 {
        let lin = |c: f32| if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) };
        0.2126 * lin(self.0) + 0.7152 * lin(self.1) + 0.0722 * lin(self.2)
    }
}

const WHITE: Rgba = Rgba(1.0, 1.0, 1.0, 1.0);
const BLACK: Rgba = Rgba(0.0, 0.0, 0.0, 1.0);

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tokens {
    pub light: bool,
    pub float: Rgba,
    pub s1: Rgba,
    pub s2: Rgba,
    pub s3: Rgba,
    pub fg: Rgba,
    pub fg2: Rgba,
    pub fg3: Rgba,
    pub line: Rgba,
    pub accent: Rgba,
    pub on_accent: Rgba,
    pub ok: Rgba,
    pub info: Rgba,
    pub attention: Rgba,
    pub skeleton: Rgba,
    pub shadow: Rgba,
    pub radius: f32,
}

impl Tokens {
    pub fn of(look: &Look, windows_light: bool) -> Self {
        let light = look.light.unwrap_or(windows_light);
        let mut t = if light { Self::LIGHT } else { Self::DARK };
        if let Some(accent) = Rgba::parse(&look.accent) {
            t.accent = accent;
            t.on_accent = if accent.luminance() > 0.179 { BLACK } else { WHITE };
        }
        t.radius = f32::from(look.corners.min(200)) / 100.0;
        t
    }

    pub fn r(&self, px: f32) -> f32 {
        px * self.radius
    }

    const DARK: Self = Self {
        light: false,
        float: Rgba::hex(0x161616),
        s1: Rgba::hex(0x111111),
        s2: Rgba::hex(0x1b1b1b),
        s3: Rgba::hex(0x222222),
        fg: Rgba::hex(0xededed),
        fg2: Rgba::hex(0xb0b0b0),
        fg3: Rgba::hex(0x949494),
        line: WHITE.alpha(0.08),
        accent: Rgba::hex(0xf5f5f5),
        on_accent: Rgba::hex(0x0a0a0a),
        ok: Rgba::hex(0x4ade80),
        info: Rgba::hex(0x60a5fa),
        attention: Rgba::hex(0xfb923c),
        skeleton: WHITE.alpha(0.07),
        shadow: BLACK.alpha(0.75),
        radius: 1.0,
    };

    const LIGHT: Self = Self {
        light: true,
        float: Rgba::hex(0xffffff),
        s1: Rgba::hex(0xffffff),
        s2: Rgba::hex(0xf2f2f2),
        s3: Rgba::hex(0xe2e2e2),
        fg: Rgba::hex(0x111111),
        fg2: Rgba::hex(0x4d4d4d),
        fg3: Rgba::hex(0x616161),
        line: BLACK.alpha(0.09),
        accent: Rgba::hex(0x111111),
        on_accent: Rgba::hex(0xffffff),
        ok: Rgba::hex(0x166534),
        info: Rgba::hex(0x1d4ed8),
        attention: Rgba::hex(0x9a3412),
        skeleton: BLACK.alpha(0.07),
        shadow: BLACK.alpha(0.28),
        radius: 1.0,
    };
}

pub const SWATCHES: [u32; 8] = [0xC6F432, 0x7AB0FF, 0x5FE0C8, 0xFFA05C, 0xB49CFF, 0xFF8FC7, 0xECEEF1, 0x5E6672];

pub fn swatch(color: Option<&str>, user_id: i64) -> Rgba {
    color.and_then(Rgba::parse).unwrap_or_else(|| Rgba::hex(SWATCHES[(user_id.unsigned_abs() % 6) as usize]))
}

pub fn ink(on: Rgba) -> Rgba {
    let lum = 255.0 * (0.2126 * on.0 + 0.7152 * on.1 + 0.0722 * on.2);
    if lum > 110.0 { Rgba::hex(0x0a0b0d) } else { WHITE }
}

pub fn initials(name: &str) -> String {
    let two: String = name.chars().filter(|c| c.is_alphanumeric()).take(2).flat_map(char::to_uppercase).collect();
    if two.is_empty() { "?".to_owned() } else { two }
}

pub fn compact(n: i64, decimal: char) -> String {
    let n = n.max(0) as f64;
    let (value, unit) = [(1e9, "B"), (1e6, "M"), (1e3, "K")].into_iter().find(|(d, _)| n >= *d).map_or((n, ""), |(d, u)| (n / d, u));
    if unit.is_empty() {
        return format!("{value:.0}");
    }
    let text = if value < 10.0 && (value * 10.0).floor() % 10.0 != 0.0 { format!("{:.1}", (value * 10.0).floor() / 10.0) } else { format!("{:.0}", value.floor()) };
    format!("{}{unit}", text.replace('.', &decimal.to_string()))
}

pub fn decimal_comma(language: &str) -> bool {
    !matches!(language.split(['-', '_']).next().unwrap_or(""), "" | "en" | "ja" | "ko" | "zh" | "th" | "fil" | "ar")
}

pub fn seconds(ms: i64, decimal: char) -> String {
    format!("{:.1}", ms.max(0) as f64 / 1000.0).replace('.', &decimal.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_numbers_read_like_the_web() {
        assert_eq!(compact(0, '.'), "0");
        assert_eq!(compact(999, '.'), "999");
        assert_eq!(compact(1_234, '.'), "1.2K");
        assert_eq!(compact(1_000, '.'), "1K");
        assert_eq!(compact(12_345, '.'), "12K");
        assert_eq!(compact(210_000, '.'), "210K");
        assert_eq!(compact(1_560_000, ','), "1,5M");
        assert_eq!(compact(3_000_000_000, '.'), "3B");
        assert_eq!(compact(-5, '.'), "0");
    }

    #[test]
    fn seconds_and_separators() {
        assert_eq!(seconds(3_921, '.'), "3.9");
        assert_eq!(seconds(3_960, ','), "4,0");
        assert!(decimal_comma("de") && decimal_comma("pt-BR") && !decimal_comma("en") && !decimal_comma(""));
    }

    #[test]
    fn initials_from_names() {
        assert_eq!(initials("NightOwl_42"), "NI", "the same rule as the app's avatars");
        assert_eq!(initials("_x"), "X");
        assert_eq!(initials("__"), "?");
        assert_eq!(ink(Rgba::hex(0x7ab0ff)), Rgba::hex(0x0a0b0d));
        assert_eq!(ink(Rgba::hex(0x5e6672)), WHITE);
    }

    #[test]
    fn theme_follows_the_profile() {
        let dark = Tokens::of(&Look::default(), true);
        assert!(!dark.light, "the profile's choice beats Windows");
        let system = Tokens::of(&Look { light: None, ..Look::default() }, true);
        assert!(system.light);
        let mine = Tokens::of(&Look { accent: "#7AB0FF".into(), corners: 50, ..Look::default() }, false);
        assert_eq!(mine.accent, Rgba::hex(0x7ab0ff));
        assert_eq!(mine.on_accent, BLACK, "dark ink on a light accent");
        assert!((mine.r(22.0) - 11.0).abs() < 1e-6);
        assert_eq!(Tokens::of(&Look { accent: "not a colour".into(), ..Look::default() }, false).accent, Tokens::DARK.accent);
        assert_eq!(swatch(None, 3), Rgba::hex(SWATCHES[3]));
        assert_eq!(swatch(None, -7), Rgba::hex(SWATCHES[1]), "the app cycles the first six");
    }
}
