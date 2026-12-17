use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::{Interface, Result};
use windows_numerics::{Matrix3x2, Vector2};

use super::loader;
use super::look::Rgba;
use super::path::{self, Pt, Seg, Shape};
use super::text::{Fonts, Text};

pub const fn v(x: f32, y: f32) -> Vector2 {
    Vector2 { X: x, Y: y }
}

pub fn rotation_around(deg: f32, c: Vector2) -> Matrix3x2 {
    let (s, k) = deg.to_radians().sin_cos();
    Matrix3x2 {
        M11: k,
        M12: s,
        M21: -s,
        M22: k,
        M31: c.X - c.X * k + c.Y * s,
        M32: c.Y - c.X * s - c.Y * k,
    }
}

pub fn scale_around(sx: f32, sy: f32, c: Vector2) -> Matrix3x2 {
    Matrix3x2 {
        M11: sx,
        M12: 0.0,
        M21: 0.0,
        M22: sy,
        M31: c.X - sx * c.X,
        M32: c.Y - sy * c.Y,
    }
}

pub const fn rect(x: f32, y: f32, w: f32, h: f32) -> D2D_RECT_F {
    D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h }
}

pub const fn color(c: Rgba) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r: c.0, g: c.1, b: c.2, a: c.3 }
}

pub fn rounded(x: f32, y: f32, w: f32, h: f32, r: f32) -> D2D1_ROUNDED_RECT {
    let r = r.min(w / 2.0).min(h / 2.0).max(0.0);
    D2D1_ROUNDED_RECT { rect: rect(x, y, w, h), radiusX: r, radiusY: r }
}

#[derive(Clone)]
pub struct Image {
    pub bitmap: ID2D1Bitmap1,
    pub brush: ID2D1BitmapBrush1,
    pub w: f32,
    pub h: f32,
}

#[derive(Clone)]
pub struct BakedShadow {
    pub bitmap: ID2D1Bitmap1,
    pub pad: f32,
    pub w: f32,
    pub h: f32,
}

pub fn device(kind: D3D_DRIVER_TYPE) -> Result<ID3D11Device> {
    loader::d3d11_create_device(None, kind, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION)
}

pub fn device_low_power() -> Result<ID3D11Device> {
    if let Ok(factory) = loader::create_dxgi_factory1()
        && let Ok(f6) = factory.cast::<IDXGIFactory6>()
    {
        for i in 0..8 {
            // SAFETY: enumerating DXGI adapters by minimum-power GPU preference.
            let Ok(adapter): Result<IDXGIAdapter1> = (unsafe { f6.EnumAdapterByGpuPreference(i, DXGI_GPU_PREFERENCE_MINIMUM_POWER) }) else {
                break;
            };
            // SAFETY: querying adapter description.
            let Ok(desc) = (unsafe { adapter.GetDesc1() }) else {
                continue;
            };
            if (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 {
                continue;
            }
            if let Ok(base) = adapter.cast::<IDXGIAdapter>()
                && let Ok(dev) = loader::d3d11_create_device(Some(&base), D3D_DRIVER_TYPE_UNKNOWN, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION)
            {
                return Ok(dev);
            }
        }
    }
    device(D3D_DRIVER_TYPE_HARDWARE)
}

pub struct Gfx {
    pub factory: ID2D1Factory1,
    pub dc: ID2D1DeviceContext,
    pub dxgi: IDXGIDevice,
    pub fonts: Fonts,
    pub warp: bool,
    brush: ID2D1SolidColorBrush,
    round: ID2D1StrokeStyle1,
}

fn bind(factory: &ID2D1Factory1, d3d: &ID3D11Device) -> Result<(ID2D1DeviceContext, IDXGIDevice, ID2D1SolidColorBrush)> {
    let dxgi: IDXGIDevice = d3d.cast()?;
    // SAFETY: factory and context calls on objects owned by the caller.
    unsafe {
        let dc = factory.CreateDevice(&dxgi)?.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
        dc.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        let brush = dc.CreateSolidColorBrush(&color(Rgba(0.0, 0.0, 0.0, 1.0)), None)?;
        Ok((dc, dxgi, brush))
    }
}

impl Gfx {
    pub fn new(fonts: Fonts, d3d: &ID3D11Device, warp: bool) -> Result<Self> {
        let factory = loader::d2d1_create_factory(D2D1_FACTORY_TYPE_SINGLE_THREADED)?;
        let (dc, dxgi, brush) = bind(&factory, d3d)?;
        // SAFETY: factory call on owned factory.
        let round = unsafe {
            factory.CreateStrokeStyle(
                &D2D1_STROKE_STYLE_PROPERTIES1 {
                    startCap: D2D1_CAP_STYLE_ROUND,
                    endCap: D2D1_CAP_STYLE_ROUND,
                    dashCap: D2D1_CAP_STYLE_ROUND,
                    lineJoin: D2D1_LINE_JOIN_ROUND,
                    miterLimit: 10.0,
                    dashStyle: D2D1_DASH_STYLE_SOLID,
                    dashOffset: 0.0,
                    transformType: D2D1_STROKE_TRANSFORM_TYPE_NORMAL,
                },
                None,
            )?
        };
        Ok(Self { factory, dc, dxgi, fonts, warp, brush, round })
    }

    pub fn adopt(&mut self, d3d: &ID3D11Device, warp: bool) -> Result<()> {
        let (dc, dxgi, brush) = bind(&self.factory, d3d)?;
        (self.dc, self.dxgi, self.brush, self.warp) = (dc, dxgi, brush, warp);
        Ok(())
    }

    pub fn paint(&self, c: Rgba) -> &ID2D1SolidColorBrush {
        // SAFETY: setting a colour on a brush this struct owns.
        unsafe { self.brush.SetColor(&color(c)) };
        &self.brush
    }

    pub fn fill_round(&self, r: &D2D1_ROUNDED_RECT, c: Rgba) {
        // SAFETY: drawing between BeginDraw and EndDraw on the owned context.
        unsafe { self.dc.FillRoundedRectangle(r, self.paint(c)) }
    }

    pub fn stroke_round(&self, r: &D2D1_ROUNDED_RECT, c: Rgba, width: f32) {
        // SAFETY: as above.
        unsafe { self.dc.DrawRoundedRectangle(r, self.paint(c), width, None) }
    }

    pub fn fill_rect(&self, r: D2D_RECT_F, c: Rgba) {
        // SAFETY: as above.
        unsafe { self.dc.FillRectangle(&r, self.paint(c)) }
    }

    pub fn circle(&self, cx: f32, cy: f32, r: f32, c: Rgba) {
        // SAFETY: as above.
        unsafe { self.dc.FillEllipse(&D2D1_ELLIPSE { point: v(cx, cy), radiusX: r, radiusY: r }, self.paint(c)) }
    }

    pub fn text(&self, t: &Text, x: f32, y: f32, c: Rgba) {
        // SAFETY: as above.
        unsafe { self.dc.DrawTextLayout(v(x, y), &t.layout, self.paint(c), D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT) }
    }

    pub fn geometry(&self, shapes: &[Shape]) -> Result<ID2D1PathGeometry> {
        // SAFETY: building a path geometry this function owns; the sink is closed before return.
        unsafe {
            let g = self.factory.CreatePathGeometry()?;
            let sink = g.Open()?;
            for shape in shapes {
                let segs = match *shape {
                    Shape::Path(d) => path::parse(d),
                    Shape::Circle { cx, cy, r } => circle_path(cx, cy, r),
                    Shape::Rect { x, y, w, h, r } => rect_path(x, y, w, h, r),
                };
                add(&sink, &segs);
            }
            sink.Close()?;
            g.cast()
        }
    }

    pub fn polygon(&self, points: &[Pt]) -> Result<ID2D1PathGeometry> {
        let mut segs: Vec<Seg> = points.iter().enumerate().map(|(i, &p)| if i == 0 { Seg::Move(p) } else { Seg::Line(p) }).collect();
        segs.push(Seg::Close);
        // SAFETY: as in `geometry`.
        unsafe {
            let g = self.factory.CreatePathGeometry()?;
            let sink = g.Open()?;
            add(&sink, &segs);
            sink.Close()?;
            g.cast()
        }
    }

    pub fn push_transform(&self, m: Matrix3x2) -> Matrix3x2 {
        let mut before = Matrix3x2::default();
        // SAFETY: transform get/set on the owned context.
        unsafe {
            self.dc.GetTransform(&mut before);
            self.dc.SetTransform(&(m * before));
        }
        before
    }

    pub fn restore(&self, before: Matrix3x2) {
        // SAFETY: as above.
        unsafe { self.dc.SetTransform(&before) };
    }

    pub fn with(&self, m: Matrix3x2, draw: impl FnOnce()) {
        let before = self.push_transform(m);
        draw();
        self.restore(before);
    }

    pub fn stroke(&self, g: &ID2D1PathGeometry, c: Rgba, width: f32) {
        // SAFETY: drawing between BeginDraw and EndDraw.
        unsafe { self.dc.DrawGeometry(g, self.paint(c), width, &self.round) }
    }

    pub fn fill(&self, g: &ID2D1PathGeometry, c: Rgba) {
        // SAFETY: as above.
        unsafe { self.dc.FillGeometry(g, self.paint(c), None) }
    }

    pub fn icon(&self, g: &ID2D1PathGeometry, x: f32, y: f32, size: f32, c: Rgba) {
        self.with(Matrix3x2::scale(size / 16.0, size / 16.0) * Matrix3x2::translation(x, y), || self.stroke(g, c, 1.5));
    }

    pub fn layer(&self, bounds: D2D_RECT_F, mask: Option<&ID2D1Geometry>, opacity: f32, draw: impl FnOnce()) {
        if mask.is_none() && opacity >= 0.999 {
            draw();
            return;
        }
        self.push_layer(bounds, mask, opacity);
        draw();
        self.pop_layer();
    }

    pub fn push_layer(&self, bounds: D2D_RECT_F, mask: Option<&ID2D1Geometry>, opacity: f32) {
        let params = D2D1_LAYER_PARAMETERS1 {
            contentBounds: bounds,
            geometricMask: std::mem::ManuallyDrop::new(mask.cloned()),
            maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
            maskTransform: Matrix3x2::identity(),
            opacity,
            opacityBrush: std::mem::ManuallyDrop::new(None),
            layerOptions: D2D1_LAYER_OPTIONS1_NONE,
        };
        // SAFETY: the caller pairs this with `pop_layer`; D2D holds its own reference to the mask.
        unsafe { self.dc.PushLayer(&params, None) };
        drop(std::mem::ManuallyDrop::into_inner(params.geometricMask));
    }

    pub fn pop_layer(&self) {
        // SAFETY: paired with `push_layer`.
        unsafe { self.dc.PopLayer() };
    }

    pub fn round_geometry(&self, r: &D2D1_ROUNDED_RECT) -> Result<ID2D1Geometry> {
        // SAFETY: a factory call.
        unsafe { self.factory.CreateRoundedRectangleGeometry(r)?.cast() }
    }

    pub fn image_pbgra(&self, w: u32, h: u32, pbgra: &[u8]) -> Result<Image> {
        let props = bitmap_props(96.0, D2D1_BITMAP_OPTIONS_NONE);
        let brush_props = D2D1_BITMAP_BRUSH_PROPERTIES1 {
            extendModeX: D2D1_EXTEND_MODE_CLAMP,
            extendModeY: D2D1_EXTEND_MODE_CLAMP,
            interpolationMode: D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
        };
        // SAFETY: `pbgra` holds at least w*h*4 bytes with pitch w*4.
        unsafe {
            let bitmap = self.dc.CreateBitmap(D2D_SIZE_U { width: w, height: h }, Some(pbgra.as_ptr().cast()), w * 4, &props)?;
            let brush = self.dc.CreateBitmapBrush(&bitmap, Some(&brush_props), None)?;
            Ok(Image { bitmap, brush, w: w as f32, h: h as f32 })
        }
    }

    pub fn image_round(&self, img: &Image, shape: &D2D1_ROUNDED_RECT, opacity: f32) {
        self.bind_image_brush(img, shape.rect, opacity);
        // SAFETY: drawing between BeginDraw and EndDraw.
        unsafe { self.dc.FillRoundedRectangle(shape, &img.brush) };
    }

    pub fn image_circle(&self, img: &Image, cx: f32, cy: f32, r: f32, opacity: f32) {
        self.bind_image_brush(img, rect(cx - r, cy - r, 2.0 * r, 2.0 * r), opacity);
        // SAFETY: as above.
        unsafe { self.dc.FillEllipse(&D2D1_ELLIPSE { point: v(cx, cy), radiusX: r, radiusY: r }, &img.brush) };
    }

    pub fn ring(&self, cx: f32, cy: f32, r: f32, c: Rgba, width: f32) {
        // SAFETY: as above.
        unsafe { self.dc.DrawEllipse(&D2D1_ELLIPSE { point: v(cx, cy), radiusX: r, radiusY: r }, self.paint(c), width, None) }
    }

    pub fn fill_with(&self, r: D2D_RECT_F, brush: &ID2D1Brush) {
        // SAFETY: as above.
        unsafe { self.dc.FillRectangle(&r, brush) }
    }

    fn bind_image_brush(&self, img: &Image, dest: D2D_RECT_F, opacity: f32) {
        let (dw, dh) = (dest.right - dest.left, dest.bottom - dest.top);
        let scale = (dw / img.w).max(dh / img.h);
        let (ox, oy) = (dest.left + (dw - img.w * scale) / 2.0, dest.top + (dh - img.h * scale) / 2.0);
        // SAFETY: updates transform and opacity on the cached brush owned by `img`.
        unsafe {
            img.brush.SetTransform(&(Matrix3x2::scale(scale, scale) * Matrix3x2::translation(ox, oy)));
            img.brush.SetOpacity(opacity);
        }
    }

    pub fn cover(&self, img: &Image, dest: D2D_RECT_F, opacity: f32) {
        let (dw, dh) = (dest.right - dest.left, dest.bottom - dest.top);
        let scale = (dw / img.w).max(dh / img.h);
        let (sw, sh) = (dw / scale, dh / scale);
        let src = rect((img.w - sw) / 2.0, (img.h - sh) / 2.0, sw, sh);
        // SAFETY: drawing between BeginDraw and EndDraw.
        unsafe { self.dc.DrawBitmap(&img.bitmap, Some(&dest), opacity, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, Some(&src), None) }
    }

    pub fn gradient(&self, stops: &[(f32, Rgba)], from: Vector2, to: Vector2) -> Result<ID2D1LinearGradientBrush> {
        let stops: Vec<_> = stops.iter().map(|&(position, c)| D2D1_GRADIENT_STOP { position, color: color(c) }).collect();
        // SAFETY: factory calls on the owned context.
        unsafe {
            let collection = self.dc.CreateGradientStopCollection(
                &stops,
                D2D1_COLOR_SPACE_SRGB,
                D2D1_COLOR_SPACE_SRGB,
                D2D1_BUFFER_PRECISION_8BPC_UNORM,
                D2D1_EXTEND_MODE_CLAMP,
                D2D1_COLOR_INTERPOLATION_MODE_PREMULTIPLIED,
            )?;
            self.dc.CreateLinearGradientBrush(&D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES { startPoint: from, endPoint: to }, None, &collection)
        }
    }

    pub fn bake_shadow(&self, w: f32, h: f32, radius: f32, blur: f32, c: Rgba) -> Result<BakedShadow> {
        let dpi = self.dpi();
        let scale = dpi / 96.0;
        let pad = (blur * 1.5).ceil() + 4.0;
        let px = |d: f32| (d * scale).ceil().max(1.0) as u32;
        let (sw, sh) = (px(w), px(h));
        let (bw, bh) = (px(w + 2.0 * pad), px(h + 2.0 * pad));
        // SAFETY: called outside BeginDraw/EndDraw; restores target and transform before return.
        unsafe {
            let mut before_tx = Matrix3x2::default();
            self.dc.GetTransform(&mut before_tx);
            self.dc.SetTransform(&Matrix3x2::identity());
            self.dc.SetDpi(dpi, dpi);

            let shape = self.dc.CreateBitmap(D2D_SIZE_U { width: sw, height: sh }, None, 0, &bitmap_props(dpi, D2D1_BITMAP_OPTIONS_TARGET))?;
            self.dc.SetTarget(&shape);
            self.dc.BeginDraw();
            self.dc.Clear(Some(&color(Rgba(0.0, 0.0, 0.0, 0.0))));
            self.dc.FillRoundedRectangle(&rounded(0.0, 0.0, w, h, radius), self.paint(Rgba(0.0, 0.0, 0.0, 1.0)));
            self.dc.EndDraw(None, None)?;

            let fx = self.dc.CreateEffect(&CLSID_D2D1Shadow)?;
            fx.SetInput(0, &shape, true);
            fx.SetValue(D2D1_SHADOW_PROP_BLUR_STANDARD_DEVIATION.0 as u32, D2D1_PROPERTY_TYPE_FLOAT, &(blur / 2.0).to_le_bytes())?;
            let rgba: Vec<u8> = [c.0, c.1, c.2, c.3].iter().flat_map(|v| v.to_le_bytes()).collect();
            fx.SetValue(D2D1_SHADOW_PROP_COLOR.0 as u32, D2D1_PROPERTY_TYPE_VECTOR4, &rgba)?;
            fx.SetValue(D2D1_SHADOW_PROP_OPTIMIZATION.0 as u32, D2D1_PROPERTY_TYPE_ENUM, &(D2D1_SHADOW_OPTIMIZATION_BALANCED.0 as u32).to_le_bytes())?;

            let baked = self.dc.CreateBitmap(D2D_SIZE_U { width: bw, height: bh }, None, 0, &bitmap_props(dpi, D2D1_BITMAP_OPTIONS_TARGET))?;
            self.dc.SetTarget(&baked);
            self.dc.BeginDraw();
            self.dc.Clear(Some(&color(Rgba(0.0, 0.0, 0.0, 0.0))));
            if let Ok(out) = fx.GetOutput() {
                self.dc.DrawImage(&out, Some(&v(pad, pad)), None, D2D1_INTERPOLATION_MODE_LINEAR, D2D1_COMPOSITE_MODE_SOURCE_OVER);
            }
            self.dc.EndDraw(None, None)?;

            self.dc.SetTarget(None);
            self.dc.SetTransform(&before_tx);
            Ok(BakedShadow { bitmap: baked, pad, w, h })
        }
    }

    pub fn draw_shadow(&self, s: &BakedShadow, x: f32, y: f32) {
        let dest = rect(x - s.pad, y - s.pad, s.w + 2.0 * s.pad, s.h + 2.0 * s.pad);
        // SAFETY: drawing between BeginDraw and EndDraw.
        unsafe {
            self.dc.DrawBitmap(&s.bitmap, Some(&dest), 1.0, D2D1_INTERPOLATION_MODE_LINEAR, None, None);
        }
    }

    pub fn dpi(&self) -> f32 {
        let (mut x, mut y) = (96.0, 96.0);
        // SAFETY: a getter with out-pointers.
        unsafe { self.dc.GetDpi(&mut x, &mut y) };
        x
    }

    pub fn set_dpi(&self, dpi: f32) {
        // SAFETY: a setter on the owned context.
        unsafe { self.dc.SetDpi(dpi, dpi) };
    }

    pub fn offscreen(&self, w: u32, h: u32) -> Result<ID2D1Bitmap1> {
        // SAFETY: binds a new offscreen target and opens a draw on it; `read` closes it.
        unsafe {
            let target = self.dc.CreateBitmap(D2D_SIZE_U { width: w, height: h }, None, 0, &bitmap_props(self.dpi(), D2D1_BITMAP_OPTIONS_TARGET))?;
            self.dc.SetTarget(&target);
            self.dc.BeginDraw();
            self.dc.Clear(Some(&color(Rgba(0.0, 0.0, 0.0, 0.0))));
            Ok(target)
        }
    }

    pub fn read(&self, target: &ID2D1Bitmap1) -> Result<image::RgbaImage> {
        let dpi = self.dpi();
        // SAFETY: closes the draw `offscreen` opened, copies the target into a CPU-readable bitmap and reads it while mapped.
        unsafe {
            self.dc.EndDraw(None, None)?;
            let size = target.GetPixelSize();
            let (w, h) = (size.width, size.height);
            let cpu = self.dc.CreateBitmap(D2D_SIZE_U { width: w, height: h }, None, 0, &bitmap_props(dpi, D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW))?;
            cpu.CopyFromBitmap(None, target, None)?;
            let mapped = cpu.Map(D2D1_MAP_OPTIONS_READ)?;
            let mut out = image::RgbaImage::new(w, h);
            for (y, row) in out.rows_mut().enumerate() {
                let line = std::slice::from_raw_parts(mapped.bits.add(y * mapped.pitch as usize), w as usize * 4);
                for (p, bgra) in row.zip(line.as_chunks::<4>().0) {
                    let a = bgra[3];
                    let un = |c: u8| if a == 0 { 0 } else { ((u16::from(c) * 255 + u16::from(a) / 2) / u16::from(a)).min(255) as u8 };
                    p.0 = [un(bgra[2]), un(bgra[1]), un(bgra[0]), a];
                }
            }
            cpu.Unmap()?;
            self.dc.SetTarget(None);
            Ok(out)
        }
    }
}

pub fn bitmap_props(dpi: f32, options: D2D1_BITMAP_OPTIONS) -> D2D1_BITMAP_PROPERTIES1 {
    D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
        dpiX: dpi,
        dpiY: dpi,
        bitmapOptions: options,
        colorContext: std::mem::ManuallyDrop::new(None),
    }
}

fn circle_path(cx: f32, cy: f32, r: f32) -> Vec<Seg> {
    let arc = |to| Seg::Arc { to, radii: Pt(r, r), rotation: 0.0, large: false, sweep: true };
    vec![Seg::Move(Pt(cx + r, cy)), arc(Pt(cx - r, cy)), arc(Pt(cx + r, cy)), Seg::Close]
}

fn rect_path(x: f32, y: f32, w: f32, h: f32, r: f32) -> Vec<Seg> {
    let r = r.min(w / 2.0).min(h / 2.0);
    let arc = |to| Seg::Arc { to, radii: Pt(r, r), rotation: 0.0, large: false, sweep: true };
    vec![
        Seg::Move(Pt(x + r, y)),
        Seg::Line(Pt(x + w - r, y)),
        arc(Pt(x + w, y + r)),
        Seg::Line(Pt(x + w, y + h - r)),
        arc(Pt(x + w - r, y + h)),
        Seg::Line(Pt(x + r, y + h)),
        arc(Pt(x, y + h - r)),
        Seg::Line(Pt(x, y + r)),
        arc(Pt(x + r, y)),
        Seg::Close,
    ]
}

fn add(sink: &ID2D1GeometrySink, segs: &[Seg]) {
    let p = |p: Pt| v(p.0, p.1);
    let mut open = false;
    // SAFETY: the sink is open; figures are begun and ended in pairs.
    unsafe {
        for &s in segs {
            match s {
                Seg::Move(to) => {
                    if open {
                        sink.EndFigure(D2D1_FIGURE_END_OPEN);
                    }
                    sink.BeginFigure(p(to), D2D1_FIGURE_BEGIN_FILLED);
                    open = true;
                }
                Seg::Line(to) => sink.AddLine(p(to)),
                Seg::Cubic(a, b, to) => sink.AddBezier(&D2D1_BEZIER_SEGMENT { point1: p(a), point2: p(b), point3: p(to) }),
                Seg::Arc { to, radii, rotation, large, sweep } => sink.AddArc(&D2D1_ARC_SEGMENT {
                    point: p(to),
                    size: D2D_SIZE_F { width: radii.0, height: radii.1 },
                    rotationAngle: rotation,
                    sweepDirection: if sweep { D2D1_SWEEP_DIRECTION_CLOCKWISE } else { D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE },
                    arcSize: if large { D2D1_ARC_SIZE_LARGE } else { D2D1_ARC_SIZE_SMALL },
                }),
                Seg::Close => {
                    if open {
                        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                    }
                    open = false;
                }
            }
        }
        if open {
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
        }
    }
}
