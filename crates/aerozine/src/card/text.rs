use std::cell::RefCell;

use windows::Win32::Graphics::DirectWrite::*;
use windows::core::{HSTRING, Interface, PCWSTR, Result};

type Ranges = &'static [(u32, u32)];

const LATIN: Ranges = &[
    (0x0000, 0x00FF),
    (0x0131, 0x0131),
    (0x0152, 0x0153),
    (0x02BB, 0x02BC),
    (0x02C6, 0x02C6),
    (0x02DA, 0x02DA),
    (0x02DC, 0x02DC),
    (0x0304, 0x0304),
    (0x0308, 0x0308),
    (0x0329, 0x0329),
    (0x2000, 0x206F),
    (0x20AC, 0x20AC),
    (0x2122, 0x2122),
    (0x2191, 0x2191),
    (0x2193, 0x2193),
    (0x2212, 0x2212),
    (0x2215, 0x2215),
    (0xFEFF, 0xFEFF),
    (0xFFFD, 0xFFFD),
];
const LATIN_EXT: Ranges = &[
    (0x0100, 0x02BA),
    (0x02BD, 0x02C5),
    (0x02C7, 0x02CC),
    (0x02CE, 0x02D7),
    (0x02DD, 0x02FF),
    (0x1D00, 0x1DBF),
    (0x1E00, 0x1E9F),
    (0x1EF2, 0x1EFF),
    (0x2020, 0x2020),
    (0x20A0, 0x20AB),
    (0x20AD, 0x20C0),
    (0x2113, 0x2113),
    (0x2C60, 0x2C7F),
    (0xA720, 0xA7FF),
];
const VIETNAMESE: Ranges = &[(0x0300, 0x0301), (0x0303, 0x0303), (0x0309, 0x0309), (0x0323, 0x0323), (0x1EA0, 0x1EF9), (0x20AB, 0x20AB)];
const CYRILLIC: Ranges = &[(0x0400, 0x045F), (0x0490, 0x0491), (0x04B0, 0x04B1), (0x2116, 0x2116)];
const CYRILLIC_EXT: Ranges = &[(0x0460, 0x052F), (0x1C80, 0x1C8A), (0x20B4, 0x20B4), (0x2DE0, 0x2DFF), (0xA640, 0xA69F), (0xFE2E, 0xFE2F)];

const SUBSETS: [(&[u8], Ranges); 5] = [
    (include_bytes!("../../fonts/geist-latin-wght-normal.woff2"), LATIN),
    (include_bytes!("../../fonts/geist-latin-ext-wght-normal.woff2"), LATIN_EXT),
    (include_bytes!("../../fonts/geist-vietnamese-wght-normal.woff2"), VIETNAMESE),
    (include_bytes!("../../fonts/geist-cyrillic-wght-normal.woff2"), CYRILLIC),
    (include_bytes!("../../fonts/geist-cyrillic-ext-wght-normal.woff2"), CYRILLIC_EXT),
];

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Align {
    Start,
    End,
    Center,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Style {
    pub size: f32,
    pub weight: u16,
    pub max_w: f32,
    pub lines: u32,
    pub line_h: Option<f32>,
    pub tracking: f32,
    pub tnum: bool,
    pub align: Align,
    pub hug: bool,
    pub ltr: bool,
}

impl Style {
    pub const fn new(size: f32, weight: u16) -> Self {
        Self { size, weight, max_w: 10_000.0, lines: 1, line_h: None, tracking: 0.0, tnum: false, align: Align::Start, hug: true, ltr: false }
    }

    pub const fn width(mut self, w: f32) -> Self {
        self.max_w = w;
        self.hug = false;
        self
    }

    pub const fn at_most(mut self, w: f32) -> Self {
        self.max_w = w;
        self.hug = true;
        self
    }

    pub const fn ltr(mut self) -> Self {
        self.ltr = true;
        self
    }

    pub const fn tnum(mut self) -> Self {
        self.tnum = true;
        self
    }

    pub const fn align(mut self, a: Align) -> Self {
        self.align = a;
        self
    }

    pub const fn lines(mut self, n: u32, line_h: f32) -> Self {
        self.lines = n;
        self.line_h = Some(line_h);
        self
    }

    pub const fn tracking(mut self, t: f32) -> Self {
        self.tracking = t;
        self
    }
}

pub struct Text {
    pub layout: IDWriteTextLayout,
    pub left: f32,
    pub w: f32,
    pub h: f32,
}

type FormatKey = (u32, u16, u8, bool, bool);

pub struct Fonts {
    dw: IDWriteFactory5,
    family: HSTRING,
    collection: IDWriteFontCollection1,
    fallback: IDWriteFontFallback,
    ascent: f32,
    descent: f32,
    locale: HSTRING,
    language: String,
    rtl: bool,
    formats: RefCell<Vec<(FormatKey, IDWriteTextFormat)>>,
    _loader: IDWriteInMemoryFontFileLoader,
}

impl Drop for Fonts {
    fn drop(&mut self) {
        // SAFETY: the loader was registered on this process-wide factory in `new` and is unregistered once, here.
        let _ = unsafe { self.dw.UnregisterFontFileLoader(&self._loader) };
    }
}

impl Fonts {
    pub fn new(language: &str, rtl: bool) -> Result<Self> {
        // SAFETY: plain DirectWrite factory calls; every pointer handed over lives for the call.
        unsafe {
            let dw: IDWriteFactory5 = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let loader = dw.CreateInMemoryFontFileLoader()?;
            dw.RegisterFontFileLoader(&loader)?;
            let mut collections = Vec::with_capacity(SUBSETS.len());
            for (woff2, _) in SUBSETS {
                let stream = dw.UnpackFontFile(DWRITE_CONTAINER_TYPE_WOFF2, woff2.as_ptr().cast(), woff2.len() as u32)?;
                let size = stream.GetFileSize()?;
                let (mut at, mut context) = (std::ptr::null_mut(), std::ptr::null_mut());
                stream.ReadFileFragment(&mut at, 0, size, &mut context)?;
                let file = loader.CreateInMemoryFontFileReference(&dw, at, size as u32, None);
                stream.ReleaseFileFragment(context);
                let builder = dw.CreateFontSetBuilder()?;
                builder.AddFontFile(&file?)?;
                collections.push(dw.CreateFontCollectionFromFontSet(&builder.CreateFontSet()?)?);
            }
            let first = collections[0].GetFontFamily(0)?;
            let names = first.GetFamilyNames()?;
            let mut name = vec![0u16; names.GetStringLength(0)? as usize + 1];
            names.GetString(0, &mut name)?;
            let family = HSTRING::from_wide(&name[..name.len() - 1]);
            let mut metrics1 = DWRITE_FONT_METRICS1::default();
            first.GetFont(0)?.GetMetrics(&mut metrics1);
            let metrics = metrics1.Base;
            let em = f32::from(metrics.designUnitsPerEm);
            let builder = dw.CreateFontFallbackBuilder()?;
            for (collection, (_, ranges)) in collections.iter().zip(SUBSETS) {
                let ranges: Vec<_> = ranges.iter().map(|&(first, last)| DWRITE_UNICODE_RANGE { first, last }).collect();
                builder.AddMapping(&ranges, &[family.as_ptr()], collection, PCWSTR::null(), PCWSTR::null(), 1.0)?;
            }
            builder.AddMappings(&dw.GetSystemFontFallback()?)?;
            Ok(Self {
                fallback: builder.CreateFontFallback()?,
                collection: collections.swap_remove(0),
                family,
                ascent: f32::from(metrics.ascent) / em,
                descent: f32::from(metrics.descent) / em,
                locale: HSTRING::from(if language.is_empty() { "en-us" } else { language }),
                language: language.to_owned(),
                rtl,
                formats: RefCell::default(),
                dw,
                _loader: loader,
            })
        }
    }

    pub fn language(&self) -> &str {
        &self.language
    }

    pub fn rtl(&self) -> bool {
        self.rtl
    }

    fn format(&self, size: f32, weight: u16, align: Align, wrap: bool, rtl: bool) -> Result<IDWriteTextFormat> {
        let key = ((size * 100.0) as u32, weight, align as u8, wrap, rtl);
        if let Some((_, f)) = self.formats.borrow().iter().find(|(k, _)| *k == key) {
            return Ok(f.clone());
        }
        // SAFETY: DirectWrite calls on objects this struct owns.
        let format = unsafe {
            let axes = [DWRITE_FONT_AXIS_VALUE { axisTag: DWRITE_FONT_AXIS_TAG_WEIGHT, value: f32::from(weight) }];
            let format: IDWriteTextFormat = match self.dw.cast::<IDWriteFactory6>() {
                Ok(dw6) => dw6.CreateTextFormat(&self.family, &self.collection, &axes, size, &self.locale)?.cast()?,
                Err(_) => {
                    self.dw.CreateTextFormat(&self.family, &self.collection, DWRITE_FONT_WEIGHT(i32::from(weight)), DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, size, &self.locale)?
                }
            };
            format.cast::<IDWriteTextFormat1>()?.SetFontFallback(&self.fallback)?;
            if rtl {
                format.SetReadingDirection(DWRITE_READING_DIRECTION_RIGHT_TO_LEFT)?;
            }
            format.SetTextAlignment(match align {
                Align::Start => DWRITE_TEXT_ALIGNMENT_LEADING,
                Align::End => DWRITE_TEXT_ALIGNMENT_TRAILING,
                Align::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
            })?;
            format.SetWordWrapping(if wrap { DWRITE_WORD_WRAPPING_WRAP } else { DWRITE_WORD_WRAPPING_NO_WRAP })?;
            let trimming = DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, delimiter: 0, delimiterCount: 0 };
            format.SetTrimming(&trimming, &self.dw.CreateEllipsisTrimmingSign(&format)?)?;
            format
        };
        self.formats.borrow_mut().push((key, format.clone()));
        Ok(format)
    }

    pub fn layout(&self, text: &str, st: Style) -> Result<Text> {
        let wide: Vec<u16> = text.encode_utf16().collect();
        let rtl = self.rtl && !st.ltr;
        let align = match (self.rtl && st.ltr, st.align) {
            (true, Align::Start) => Align::End,
            (true, Align::End) => Align::Start,
            (_, a) => a,
        };
        let format = self.format(st.size, st.weight, align, st.lines > 1, rtl)?;
        let all = DWRITE_TEXT_RANGE { startPosition: 0, length: wide.len() as u32 };
        // SAFETY: DirectWrite calls on a layout created here.
        unsafe {
            let max_h = st.line_h.map_or(10_000.0, |h| h * st.lines as f32 + 0.5);
            let layout = self.dw.CreateTextLayout(&wide, &format, st.max_w, max_h)?;
            if let Some(h) = st.line_h {
                let a = self.ascent * st.size;
                let baseline = (h - (self.ascent + self.descent) * st.size) / 2.0 + a;
                layout.SetLineSpacing(DWRITE_LINE_SPACING_METHOD_UNIFORM, h, baseline)?;
            }
            if st.tracking != 0.0 {
                layout.cast::<IDWriteTextLayout1>()?.SetCharacterSpacing(0.0, st.tracking, 0.0, all)?;
            }
            if st.tnum {
                let t = self.dw.CreateTypography()?;
                t.AddFontFeature(DWRITE_FONT_FEATURE { nameTag: DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES, parameter: 1 })?;
                layout.SetTypography(&t, all)?;
            }
            let mut m = DWRITE_TEXT_METRICS::default();
            layout.GetMetrics(&mut m)?;
            if st.hug && st.lines == 1 && m.widthIncludingTrailingWhitespace < st.max_w {
                layout.SetMaxWidth(m.widthIncludingTrailingWhitespace.ceil())?;
                layout.GetMetrics(&mut m)?;
            }
            let h = st.line_h.map_or(m.height, |line| line * (m.lineCount.min(st.lines)) as f32);
            Ok(Text { layout, left: m.left, w: m.width.min(st.max_w), h })
        }
    }

    pub fn line_height(&self, size: f32) -> f32 {
        (self.ascent + self.descent) * size
    }
}
