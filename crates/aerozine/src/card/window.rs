use std::cell::Cell;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::{D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_TARGET};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP};
use windows::Win32::Graphics::Direct3D11::ID3D11Device;
use windows::Win32::Graphics::DirectComposition::{DCompositionCreateDevice2, IDCompositionDesktopDevice, IDCompositionTarget, IDCompositionVisual2};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{
    DXGI_PRESENT, DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGIFactory2, IDXGISurface,
    IDXGISwapChain1,
};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTONULL, MONITORINFO, MonitorFromPoint, MonitorFromWindow, ScreenToClient};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, MDT_EFFECTIVE_DPI, SetThreadDpiAwarenessContext};
use windows::Win32::UI::Input::KeyboardAndMouse::{MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey, VK_ESCAPE};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, HSTRING, Interface, Result, w};

use super::draw::{self, Frame, Hit, Painter};
use super::Look;
use super::gfx::{self, Gfx, bitmap_props};
use super::look::Tokens;
use crate::brand::Brand;
use crate::model::{Card, LaunchEvent};
use super::motion::Motion;
use super::session::Journal;
use super::text::Fonts;
use crate::now_ms;

const ESCAPE_ID: i32 = 1;
const FOLLOW_EVERY_MS: i64 = 250;
const FOLLOW_FOR_MS: i64 = 30_000;

thread_local! {
    static CLICKED: Cell<bool> = const { Cell::new(false) };
    static ESCAPED: Cell<bool> = const { Cell::new(false) };
    static HAND: Cell<bool> = const { Cell::new(false) };
}

pub fn windows_light() -> bool {
    let mut value = 0u32;
    let mut size = 4u32;
    // SAFETY: reads one DWORD into a local of that size.
    let read = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some(std::ptr::from_mut(&mut value).cast()),
            Some(&mut size),
        )
    };
    read.is_ok() && value == 1
}

pub fn reduced_motion() -> bool {
    let mut on = BOOL(1);
    // SAFETY: SPI_GETCLIENTAREAANIMATION writes one BOOL.
    let read = unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some(std::ptr::from_mut(&mut on).cast()), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)) };
    read.is_ok() && !on.as_bool()
}

pub fn painter(look: &Look, brand: &Brand) -> Result<Painter> {
    let language = if look.language.is_empty() { "en".to_owned() } else { look.language.clone() };
    let rtl = language.starts_with("ar");
    let fonts = Fonts::new(&language, rtl)?;
    let gfx = match gfx::device(D3D_DRIVER_TYPE_WARP) {
        Ok(warp) => Gfx::new(fonts, &warp, true)?,
        Err(_) => Gfx::new(fonts, &gfx::device(D3D_DRIVER_TYPE_HARDWARE)?, false)?,
    };
    Painter::new(gfx, Tokens::of(look, windows_light()), brand)
}

struct Surface {
    hwnd: HWND,
    swap: IDXGISwapChain1,
    device: IDCompositionDesktopDevice,
    _target: IDCompositionTarget,
    visual: IDCompositionVisual2,
    rebound: bool,
    size: (u32, u32),
    dpi: u32,
}

fn chain(dxgi: &IDXGIDevice, size: (u32, u32)) -> Result<IDXGISwapChain1> {
    let desc = DXGI_SWAP_CHAIN_DESC1 {
        Width: size.0,
        Height: size.1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
        BufferCount: 2,
        Scaling: DXGI_SCALING_STRETCH,
        SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
        AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
        ..Default::default()
    };
    // SAFETY: a factory lookup and a swap chain owned by the caller.
    unsafe {
        let factory: IDXGIFactory2 = dxgi.GetAdapter()?.GetParent()?;
        factory.CreateSwapChainForComposition(dxgi, &desc, None)
    }
}

fn monitor_dpi(m: HMONITOR) -> u32 {
    let (mut x, mut y) = (96, 96);
    // SAFETY: out-pointers to locals.
    unsafe { GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut x, &mut y) }.map_or(96, |()| x)
}

fn placement(m: HMONITOR) -> (RECT, u32) {
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    // SAFETY: cbSize is set; the struct is a local.
    let _ = unsafe { GetMonitorInfoW(m, &mut info) };
    let dpi = monitor_dpi(m);
    let s = dpi as f32 / 96.0;
    let (lw, lh) = draw::window_size();
    let (w, h) = ((lw * s).round() as i32, (lh * s).round() as i32);
    let work = info.rcWork;
    let (cx, cy) = ((work.left + work.right) / 2, (work.top + work.bottom) / 2);
    let x = cx - ((draw::SIDE + draw::W / 2.0) * s).round() as i32;
    let y = cy - ((draw::TOP + draw::SLOT_H / 2.0) * s).round() as i32;
    (RECT { left: x, top: y, right: x + w, bottom: y + h }, dpi)
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_LBUTTONUP => {
            CLICKED.set(true);
            LRESULT(0)
        }
        WM_HOTKEY if wp.0 as i32 == ESCAPE_ID => {
            ESCAPED.set(true);
            LRESULT(0)
        }
        WM_SETCURSOR if HAND.get() => {
            // SAFETY: loads a shared system cursor.
            if let Ok(c) = unsafe { LoadCursorW(None, IDC_HAND) } {
                // SAFETY: sets the cursor for this window's thread.
                unsafe { SetCursor(Some(c)) };
            }
            LRESULT(1)
        }
        WM_DPICHANGED => LRESULT(0),
        // SAFETY: the default handler for everything else.
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

impl Surface {
    fn new(gfx: &Gfx, title: &str) -> Result<Self> {
        // SAFETY: window and composition setup on this thread; every handle is owned by the returned struct.
        unsafe {
            let instance = GetModuleHandleW(None)?;
            let class = w!("AerozineLaunchCard");
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(wndproc),
                hInstance: instance.into(),
                lpszClassName: class,
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                ..Default::default()
            };
            RegisterClassExW(&wc);
            let (r, dpi) = placement(in_use());
            let ex = WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOREDIRECTIONBITMAP | WS_EX_LAYERED | WS_EX_TRANSPARENT;
            let hwnd = CreateWindowExW(ex, class, &HSTRING::from(title), WS_POPUP, r.left, r.top, r.right - r.left, r.bottom - r.top, None, None, Some(instance.into()), None)?;
            SetLayeredWindowAttributes(hwnd, windows::Win32::Foundation::COLORREF(0), 255, LWA_ALPHA)?;
            let size = ((r.right - r.left) as u32, (r.bottom - r.top) as u32);
            let swap = chain(&gfx.dxgi, size)?;
            let device: IDCompositionDesktopDevice = DCompositionCreateDevice2(None)?;
            let target = device.CreateTargetForHwnd(hwnd, true)?;
            let visual = device.CreateVisual()?;
            visual.SetContent(&swap)?;
            target.SetRoot(&visual)?;
            device.Commit()?;
            Ok(Self { hwnd, swap, device, _target: target, visual, rebound: false, size, dpi })
        }
    }

    fn adopt(&mut self, swap: IDXGISwapChain1) {
        (self.swap, self.rebound) = (swap, true);
    }

    fn present(&mut self, painter: &mut Painter, card: &Card, motion: &mut Motion, now: i64, hover: Option<Hit>) -> Result<()> {
        let dpi = self.dpi as f32;
        let dc = &painter.gfx.dc;
        // SAFETY: the back buffer is bound only while drawing and released before Present.
        unsafe {
            let surface: IDXGISurface = self.swap.GetBuffer(0)?;
            let target = dc.CreateBitmapFromDxgiSurface(&surface, Some(&bitmap_props(dpi, D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW)))?;
            dc.SetTarget(&target);
            dc.SetDpi(dpi, dpi);
            dc.BeginDraw();
            dc.Clear(Some(&super::gfx::color(super::look::Rgba(0.0, 0.0, 0.0, 0.0))));
            let painted = painter.paint(&Frame { card, now, hover }, motion);
            let ended = painter.gfx.dc.EndDraw(None, None);
            painter.gfx.dc.SetTarget(None);
            painted?;
            ended?;
            self.swap.Present(1, DXGI_PRESENT(0)).ok()?;
            if self.rebound {
                self.visual.SetContent(&self.swap)?;
                self.device.Commit()?;
                self.rebound = false;
            }
            Ok(())
        }
    }

    fn move_to(&mut self, m: HMONITOR, painter: &mut Painter) -> Result<()> {
        let (r, dpi) = placement(m);
        let size = ((r.right - r.left) as u32, (r.bottom - r.top) as u32);
        // SAFETY: moves and resizes this thread's own window and swap chain.
        unsafe {
            SetWindowPos(self.hwnd, Some(HWND_TOPMOST), r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOACTIVATE)?;
            if size != self.size {
                self.swap.ResizeBuffers(0, size.0, size.1, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SWAP_CHAIN_FLAG(0))?;
            }
        }
        if dpi != self.dpi {
            painter.reset_device_caches();
        }
        (self.size, self.dpi) = (size, dpi);
        Ok(())
    }

    fn cursor(&self) -> Option<(f32, f32)> {
        let mut p = POINT::default();
        // SAFETY: out-pointers to locals; this thread's own window.
        unsafe {
            GetCursorPos(&mut p).ok()?;
            ScreenToClient(self.hwnd, &mut p).ok().ok()?;
        }
        let s = 96.0 / self.dpi as f32;
        Some((p.x as f32 * s, p.y as f32 * s))
    }

    fn set_interactive(&self, on: bool) {
        // SAFETY: style bits on this thread's own window; the hotkey belongs to it too.
        unsafe {
            let ex = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE);
            let transparent = WS_EX_TRANSPARENT.0 as isize;
            SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, if on { ex & !transparent } else { ex | transparent });
            if on {
                let _ = RegisterHotKey(Some(self.hwnd), ESCAPE_ID, MOD_NOREPEAT, u32::from(VK_ESCAPE.0));
            } else {
                let _ = UnregisterHotKey(Some(self.hwnd), ESCAPE_ID);
            }
        }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        // SAFETY: this thread's own window, destroyed once.
        unsafe {
            let _ = UnregisterHotKey(Some(self.hwnd), ESCAPE_ID);
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

fn pump() {
    let mut msg = MSG::default();
    // SAFETY: the standard message pump for this thread.
    unsafe {
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

fn in_use() -> HMONITOR {
    // SAFETY: reads which window is in front and where the pointer is; both answer for a null handle.
    unsafe {
        let front = MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTONULL);
        if !front.is_invalid() {
            return front;
        }
        let mut cursor = POINT::default();
        let _ = GetCursorPos(&mut cursor);
        MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST)
    }
}

fn roblox_window(pid: u32) -> Option<HWND> {
    struct Find(u32, Option<HWND>);
    extern "system" fn each(hwnd: HWND, lp: LPARAM) -> BOOL {
        // SAFETY: `lp` is the `Find` below, alive for the whole enumeration.
        let find = unsafe { &mut *(lp.0 as *mut Find) };
        let mut owner = 0;
        let mut r = RECT::default();
        // SAFETY: plain window queries.
        let found = unsafe { GetWindowThreadProcessId(hwnd, Some(&mut owner)) != 0 && owner == find.0 && IsWindowVisible(hwnd).as_bool() && GetWindowRect(hwnd, &mut r).is_ok() };
        if found && r.right - r.left > 200 && r.bottom - r.top > 200 {
            find.1 = Some(hwnd);
            return BOOL(0);
        }
        BOOL(1)
    }
    let mut find = Find(pid, None);
    // SAFETY: the callback only touches `find`, which outlives the call.
    let _ = unsafe { EnumWindows(Some(each), LPARAM(std::ptr::from_mut(&mut find) as isize)) };
    find.1
}

fn open_url(url: &str) {
    // SAFETY: asks the shell to open a fixed https URL.
    unsafe {
        ShellExecuteW(None, w!("open"), &HSTRING::from(url), None, None, SW_SHOWNORMAL);
    }
}

fn open_host(brand: &Brand) {
    let Some(open) = brand.open.clone() else { return };
    if let Err(e) = std::thread::Builder::new().name("launch-card-open".into()).spawn(move || open()) {
        log::warn!("launch card: {} wasn't opened: {e}", brand.name);
    }
}

fn switch_to_gpu(gpu: Option<std::thread::JoinHandle<Result<ID3D11Device>>>, painter: &mut Painter, surface: &mut Surface) {
    let began = Instant::now();
    let device = gpu.and_then(|h| h.join().ok()).and_then(|d| d.inspect_err(|e| log::info!("launch card: no GPU device, staying on WARP: {e}")).ok());
    let moved = device.as_ref().map(|d3d| -> Result<()> {
        let swap = chain(&d3d.cast()?, surface.size)?;
        painter.switch(Some(d3d))?;
        surface.adopt(swap);
        Ok(())
    });
    match moved {
        Some(Ok(())) => log::info!("launch card: moved to the GPU in {} ms", began.elapsed().as_millis()),
        Some(Err(e)) => {
            log::warn!("launch card: couldn't move to the GPU: {e}");
            let _ = painter.switch(None);
        }
        None => {
            let _ = painter.switch(None);
        }
    }
}

struct Apartment;

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: pairs the successful `CoInitializeEx` on this thread.
        unsafe { CoUninitialize() };
    }
}

pub fn run(rx: &Receiver<LaunchEvent>, look: &Look, brand: &Brand) -> Result<Option<Duration>> {
    let began = Instant::now();
    let mut first_frame = None;
    let mut gpu: Option<std::thread::JoinHandle<Result<ID3D11Device>>> = None;
    // SAFETY: per-thread setup before any window exists; `Apartment` undoes a successful COM init when it drops, after everything below.
    let _com = unsafe {
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok().then_some(Apartment)
    };
    let mut painter = painter(look, brand).inspect_err(|e| log::warn!("launch card: graphics unavailable: {e}"))?;
    let mut surface = Surface::new(&painter.gfx, &brand.name).inspect_err(|e| log::warn!("launch card: no window: {e}"))?;
    let (mut card, mut journal) = (Card::default(), Journal::default());
    let mut motion = Motion::new(now_ms(), look.reduced.unwrap_or_else(reduced_motion));
    let (mut hover, mut interactive) = (None, false);
    let (mut title, mut next_follow, mut followed) = (String::new(), 0, false);
    let mut last_frame = 0i64;
    loop {
        pump();
        loop {
            match rx.try_recv() {
                Ok(e) => card.apply(e),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    if !card.done() {
                        card.apply(LaunchEvent::Dismiss);
                    }
                    break;
                }
            }
        }
        let now = now_ms();
        card.apply(LaunchEvent::Tick(now));
        journal.note(&card);
        motion.observe(&card, now);
        if ESCAPED.take() {
            motion.dismiss(now);
        }
        let over = surface.cursor().and_then(|(x, y)| painter.hit(x, y));
        if CLICKED.take() {
            match over {
                Some(Hit::Close | Hit::Dismiss) => motion.dismiss(now),
                Some(Hit::Open) => {
                    open_host(brand);
                    motion.dismiss(now);
                }
                Some(Hit::Install) => {
                    open_url("https://www.roblox.com/download");
                    motion.dismiss(now);
                }
                Some(Hit::Card) | None => {}
            }
        }
        if over.is_some() != interactive {
            interactive = over.is_some();
            surface.set_interactive(interactive);
        }
        let pointed = over.filter(|h| *h != Hit::Card);
        HAND.set(matches!(pointed, Some(Hit::Open | Hit::Install | Hit::Dismiss | Hit::Close)));
        let repaint_hover = pointed != hover;
        hover = pointed;
        if !followed
            && now >= next_follow
            && let Some(pid) = card.pid
        {
            next_follow = now + FOLLOW_EVERY_MS;
            if let Some(roblox) = roblox_window(pid) {
                // SAFETY: monitor lookups by window handle.
                let (theirs, ours) = unsafe { (MonitorFromWindow(roblox, MONITOR_DEFAULTTONEAREST), MonitorFromWindow(surface.hwnd, MONITOR_DEFAULTTONEAREST)) };
                if theirs != ours {
                    surface.move_to(theirs, &mut painter)?;
                    motion.restart_enter(now);
                }
            }
            followed = card.spawned_at.is_some_and(|s| now - s > FOLLOW_FOR_MS);
        }
        let status = painter.words.title(&card);
        if status != title {
            // SAFETY: sets this thread's own window title, which Narrator reads.
            let _ = unsafe { SetWindowTextW(surface.hwnd, &HSTRING::from(&status)) };
            title = status;
        }
        if motion.finished(now) {
            return Ok(first_frame);
        }
        let period = if motion.busy(now) || !card.done() { if motion.busy(now) { 16 } else { 33 } } else { i64::MAX / 4 };
        if gpu.as_ref().is_some_and(std::thread::JoinHandle::is_finished) {
            switch_to_gpu(gpu.take(), &mut painter, &mut surface);
        }
        if repaint_hover || now - last_frame >= period {
            surface.present(&mut painter, &card, &mut motion, now, hover)?;
            last_frame = now;
            if first_frame.is_none() {
                if painter.gfx.warp {
                    gpu = Some(std::thread::spawn(|| gfx::device(D3D_DRIVER_TYPE_HARDWARE)));
                }
                // SAFETY: shows this thread's own window without activating it.
                let _ = unsafe { ShowWindow(surface.hwnd, SW_SHOWNOACTIVATE) };
                first_frame = Some(began.elapsed());
                log::info!("launch card: first frame after {} ms", began.elapsed().as_millis());
            }
        }
        let wait = (last_frame + period.min(100) - now_ms()).clamp(1, 100) as u32;
        // SAFETY: waits for input or the timeout on this thread.
        unsafe { MsgWaitForMultipleObjects(None, false, wait, QS_ALLINPUT) };
    }
}
