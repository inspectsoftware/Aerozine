use std::cell::Cell;
use std::sync::Arc;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::{D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_TARGET};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP};
use windows::Win32::Graphics::Direct3D11::ID3D11Device;
use windows::Win32::Graphics::DirectComposition::{IDCompositionDesktopDevice, IDCompositionTarget, IDCompositionVisual2};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{
    DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET, DXGI_PRESENT, DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1,
    DXGI_SWAP_CHAIN_FLAG, DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
    DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGIDevice, IDXGIFactory2, IDXGISurface, IDXGISwapChain1, IDXGISwapChain2,
};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTONULL, MONITORINFO, MonitorFromPoint, MonitorFromWindow, ScreenToClient};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::Win32::System::Threading::INFINITE;
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, MDT_EFFECTIVE_DPI, SetThreadDpiAwarenessContext};
use windows::Win32::UI::Input::KeyboardAndMouse::{MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey, VK_ESCAPE};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, HSTRING, Interface, Result, w};

use super::Look;
use super::draw::{self, Frame, Hit, Painter};
use super::gfx::{self, Gfx, bitmap_props};
use super::loader;
use super::look::Tokens;
use super::motion::Motion;
use super::session::Journal;
use super::text::{self, Fonts};
use crate::brand::Brand;
use crate::model::{Card, LaunchEvent};
use crate::now_ms;

const ESCAPE_ID: i32 = 1;
pub const WM_APP_WAKE: u32 = WM_APP + 1;
const SWAP_FLAGS: DXGI_SWAP_CHAIN_FLAG = DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT;

thread_local! {
    static CLICKED: Cell<bool> = const { Cell::new(false) };
    static ESCAPED: Cell<bool> = const { Cell::new(false) };
    static HAND: Cell<bool> = const { Cell::new(false) };
    static WOKEN: Cell<bool> = const { Cell::new(false) };
    static FOLLOW_HWND: Cell<isize> = const { Cell::new(0) };
}

pub struct WakeHandle(Arc<AtomicIsize>);

impl Clone for WakeHandle {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl WakeHandle {
    pub fn new() -> Self {
        Self(Arc::new(AtomicIsize::new(0)))
    }

    pub fn bind(&self, hwnd: HWND) {
        self.0.store(hwnd.0 as isize, Ordering::Release);
    }

    pub fn unbind(&self) {
        self.0.store(0, Ordering::Release);
    }

    pub fn wake(&self) {
        let raw = self.0.load(Ordering::Acquire);
        if raw != 0 {
            // SAFETY: posts an application wake message to our own card window; harmless if closed.
            let _ = unsafe { PostMessageW(Some(HWND(raw as *mut _)), WM_APP_WAKE, WPARAM(0), LPARAM(0)) };
        }
    }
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

fn painter_prefer_gpu(look: &Look, brand: &Brand) -> Result<Painter> {
    let language = if look.language.is_empty() { "en".to_owned() } else { look.language.clone() };
    let rtl = language.starts_with("ar");
    let fonts = Fonts::new(&language, rtl)?;
    let gfx = match gfx::device_low_power() {
        Ok(hw) => Gfx::new(fonts, &hw, false)?,
        Err(_) => Gfx::new(fonts, &gfx::device(D3D_DRIVER_TYPE_WARP)?, true)?,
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
    rect: RECT,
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
        Flags: SWAP_FLAGS.0 as u32,
        ..Default::default()
    };
    // SAFETY: a factory lookup and a swap chain owned by the caller.
    unsafe {
        let factory: IDXGIFactory2 = dxgi.GetAdapter()?.GetParent()?;
        let swap = factory.CreateSwapChainForComposition(dxgi, &desc, None)?;
        if let Ok(swap2) = swap.cast::<IDXGISwapChain2>() {
            let _ = swap2.SetMaximumFrameLatency(1);
        }
        Ok(swap)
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
        WM_APP_WAKE => {
            WOKEN.set(true);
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

extern "system" fn win_event_proc(_hook: HWINEVENTHOOK, _event: u32, hwnd: HWND, id_object: i32, _id_child: i32, _thread: u32, _time: u32) {
    if id_object == OBJID_WINDOW.0 && !hwnd.is_invalid() {
        FOLLOW_HWND.set(hwnd.0 as isize);
    }
}

struct WinHook(HWINEVENTHOOK);

impl Drop for WinHook {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: unhooks the event hook installed on this thread.
            let _ = unsafe { UnhookWinEvent(self.0) };
        }
    }
}

fn watch_pid(pid: u32) -> Option<WinHook> {
    // SAFETY: out-of-context WinEvent hook scoped strictly to `pid`, unhooked on Drop.
    let h = unsafe { SetWinEventHook(EVENT_OBJECT_SHOW, EVENT_OBJECT_SHOW, None, Some(win_event_proc), pid, 0, WINEVENT_OUTOFCONTEXT) };
    (!h.is_invalid()).then_some(WinHook(h))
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
            let device = loader::dcomp_create_desktop_device(None)?;
            let target = device.CreateTargetForHwnd(hwnd, true)?;
            let visual = device.CreateVisual()?;
            visual.SetContent(&swap)?;
            target.SetRoot(&visual)?;
            device.Commit()?;
            Ok(Self { hwnd, swap, device, _target: target, visual, rebound: false, rect: r, size, dpi })
        }
    }

    fn adopt(&mut self, swap: IDXGISwapChain1) {
        (self.swap, self.rebound) = (swap, true);
    }

    fn present(&mut self, painter: &mut Painter, card: &Card, motion: &mut Motion, now: i64, hover: Option<Hit>, sync: u32) -> Result<()> {
        let dpi = self.dpi as f32;
        painter.gfx.set_dpi(dpi);
        painter.prepare(card);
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
            drop(target);
            drop(surface);
            painted?;
            ended?;
            self.swap.Present(sync, DXGI_PRESENT(0)).ok()?;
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
        if r == self.rect && dpi == self.dpi {
            return Ok(());
        }
        let size = ((r.right - r.left) as u32, (r.bottom - r.top) as u32);
        // SAFETY: moves and resizes this thread's own window and swap chain.
        unsafe {
            SetWindowPos(self.hwnd, Some(HWND_TOPMOST), r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOACTIVATE)?;
            if size != self.size {
                self.swap.ResizeBuffers(0, size.0, size.1, DXGI_FORMAT_B8G8R8A8_UNORM, SWAP_FLAGS)?;
            }
        }
        if dpi != self.dpi {
            painter.reset_device_caches();
        }
        (self.rect, self.size, self.dpi) = (r, size, dpi);
        Ok(())
    }

    fn hide(&self) {
        self.set_interactive(false);
        // SAFETY: hides this thread's own window.
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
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

fn is_big_visible(hwnd: HWND) -> bool {
    let mut r = RECT::default();
    // SAFETY: plain window queries.
    unsafe { IsWindowVisible(hwnd).as_bool() && GetWindowRect(hwnd, &mut r).is_ok() && r.right - r.left > 200 && r.bottom - r.top > 200 }
}

fn roblox_window(pid: u32) -> Option<HWND> {
    struct Find(u32, Option<HWND>);
    extern "system" fn each(hwnd: HWND, lp: LPARAM) -> BOOL {
        // SAFETY: `lp` is the `Find` below, alive for the whole enumeration.
        let find = unsafe { &mut *(lp.0 as *mut Find) };
        let mut owner = 0;
        // SAFETY: plain window query.
        let owned = unsafe { GetWindowThreadProcessId(hwnd, Some(&mut owner)) != 0 && owner == find.0 };
        if owned && is_big_visible(hwnd) {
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

fn recover_device(painter: &mut Painter, surface: &mut Surface) -> Result<()> {
    let (d3d, warp) = match gfx::device_low_power() {
        Ok(d) => (d, false),
        Err(_) => (gfx::device(D3D_DRIVER_TYPE_WARP)?, true),
    };
    let swap = chain(&d3d.cast()?, surface.size)?;
    painter.adopt_new_device(&d3d, warp)?;
    surface.adopt(swap);
    Ok(())
}

struct Apartment;

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: pairs the successful `CoInitializeEx` on this thread.
        unsafe { CoUninitialize() };
    }
}

pub struct LaunchJob {
    pub look: Look,
    pub brand: Brand,
    pub rx: Receiver<LaunchEvent>,
    pub began: Instant,
    pub first_frame: Option<std::sync::mpsc::Sender<Duration>>,
}

pub fn serve(jobs: Receiver<LaunchJob>, wake: WakeHandle) {
    // SAFETY: per-thread DPI & COM setup for the resident card worker thread.
    let _com = unsafe {
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok().then_some(Apartment)
    };
    text::prewarm();
    let default_look = Look::default();
    let default_brand = Brand::aerozine();
    let Ok(mut painter) = painter_prefer_gpu(&default_look, &default_brand).inspect_err(|e| log::warn!("launch card: resident graphics unavailable: {e}")) else {
        while let Ok(job) = jobs.recv() {
            super::session::log_only(&job.rx);
        }
        return;
    };
    let Ok(mut surface) = Surface::new(&painter.gfx, &default_brand.name).inspect_err(|e| log::warn!("launch card: resident window unavailable: {e}")) else {
        while let Ok(job) = jobs.recv() {
            super::session::log_only(&job.rx);
        }
        return;
    };
    wake.bind(surface.hwnd);
    let waker = wake.clone();
    painter.set_wake(Arc::new(move || waker.wake()));
    painter.gfx.set_dpi(surface.dpi as f32);
    painter.prepare(&Card::default());

    let mut pending: Option<LaunchJob> = None;
    loop {
        let job = match pending.take() {
            Some(j) => j,
            None => match jobs.try_recv() {
                Ok(j) => j,
                Err(TryRecvError::Disconnected) => break,
                Err(TryRecvError::Empty) => {
                    pump();
                    match jobs.try_recv() {
                        Ok(j) => j,
                        Err(TryRecvError::Disconnected) => break,
                        Err(TryRecvError::Empty) => {
                            // SAFETY: blocks at 0% CPU until WM_APP_WAKE arrives from show() or OS input.
                            unsafe { MsgWaitForMultipleObjects(None, false, INFINITE, QS_ALLINPUT) };
                            continue;
                        }
                    }
                }
            },
        };
        if let Err(e) = surface.move_to(in_use(), &mut painter) {
            log::debug!("launch card: monitor placement failed: {e}");
        }
        if let Err(e) = painter.reconfigure(&job.look, &job.brand, windows_light()) {
            log::warn!("launch card: reconfigure failed: {e}");
        }
        pending = run_session(&mut painter, &mut surface, job, Some(&jobs), &wake).ok().flatten();
        if pending.is_none() {
            surface.hide();
        }
    }
    wake.unbind();
}

pub fn run(rx: &Receiver<LaunchEvent>, look: &Look, brand: &Brand) -> Result<Option<Duration>> {
    let began = Instant::now();
    // SAFETY: per-thread setup before any window exists; `Apartment` undoes a successful COM init when it drops.
    let _com = unsafe {
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok().then_some(Apartment)
    };
    let mut painter = painter_prefer_gpu(look, brand).inspect_err(|e| log::warn!("launch card: graphics unavailable: {e}"))?;
    let mut surface = Surface::new(&painter.gfx, &brand.name).inspect_err(|e| log::warn!("launch card: no window: {e}"))?;
    let wake = WakeHandle::new();
    wake.bind(surface.hwnd);
    let waker = wake.clone();
    painter.set_wake(Arc::new(move || waker.wake()));
    let (ftx, frx) = std::sync::mpsc::channel();
    let res = run_session_ref(&mut painter, &mut surface, rx, look, brand, began, Some(ftx), None, &wake);
    wake.unbind();
    res?;
    Ok(frx.try_recv().ok())
}

fn run_session(
    painter: &mut Painter,
    surface: &mut Surface,
    job: LaunchJob,
    next_jobs: Option<&Receiver<LaunchJob>>,
    wake: &WakeHandle,
) -> Result<Option<LaunchJob>> {
    run_session_ref(painter, surface, &job.rx, &job.look, &job.brand, job.began, job.first_frame, next_jobs, wake)
}

#[allow(clippy::too_many_arguments)]
fn run_session_ref(
    painter: &mut Painter,
    surface: &mut Surface,
    rx: &Receiver<LaunchEvent>,
    look: &Look,
    brand: &Brand,
    began: Instant,
    mut first_frame_tx: Option<std::sync::mpsc::Sender<Duration>>,
    next_jobs: Option<&Receiver<LaunchJob>>,
    wake: &WakeHandle,
) -> Result<Option<LaunchJob>> {
    let mut first_frame = None;
    let mut gpu: Option<std::thread::JoinHandle<Result<ID3D11Device>>> = None;
    let (mut card, mut journal) = (Card::default(), Journal::default());
    let reduced = look.reduced.unwrap_or_else(reduced_motion);
    let mut motion = Motion::new(now_ms(), reduced);
    let (mut hover, mut interactive) = (None, false);
    let (mut title, mut hook_pid, mut hook): (String, Option<u32>, Option<WinHook>) = (String::new(), None, None);
    let mut last_frame = 0i64;
    let mut dirty = true;
    CLICKED.set(false);
    ESCAPED.set(false);
    FOLLOW_HWND.set(0);

    loop {
        pump();
        if let Some(jobs) = next_jobs
            && let Ok(newer) = jobs.try_recv()
        {
            return Ok(Some(newer));
        }
        if WOKEN.take() {
            dirty = true;
        }
        loop {
            match rx.try_recv() {
                Ok(e) => {
                    card.apply(e);
                    dirty = true;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    if !card.done() {
                        card.apply(LaunchEvent::Dismiss);
                        dirty = true;
                    }
                    break;
                }
            }
        }
        let now = now_ms();
        let was_slow = card.slow;
        card.apply(LaunchEvent::Tick(now));
        if card.slow != was_slow {
            dirty = true;
        }
        journal.note(&card);
        motion.observe(&card, now);
        if ESCAPED.take() {
            motion.dismiss(now);
            dirty = true;
        }
        let over = surface.cursor().and_then(|(x, y)| painter.hit(x, y));
        if CLICKED.take() {
            match over {
                Some(Hit::Close | Hit::Dismiss) => {
                    motion.dismiss(now);
                    dirty = true;
                }
                Some(Hit::Open) => {
                    open_host(brand);
                    motion.dismiss(now);
                    dirty = true;
                }
                Some(Hit::Install) => {
                    open_url("https://www.roblox.com/download");
                    motion.dismiss(now);
                    dirty = true;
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
        if pointed != hover {
            hover = pointed;
            dirty = true;
        }
        if let Some(pid) = card.pid
            && hook_pid != Some(pid)
        {
            hook_pid = Some(pid);
            hook = watch_pid(pid);
            if let Some(roblox) = roblox_window(pid) {
                FOLLOW_HWND.set(roblox.0 as isize);
            }
        }
        let found_raw = FOLLOW_HWND.take();
        if found_raw != 0 {
            let roblox = HWND(found_raw as *mut _);
            if is_big_visible(roblox) {
                // SAFETY: monitor lookups by window handle.
                let (theirs, ours) = unsafe { (MonitorFromWindow(roblox, MONITOR_DEFAULTTONEAREST), MonitorFromWindow(surface.hwnd, MONITOR_DEFAULTTONEAREST)) };
                if theirs != ours {
                    surface.move_to(theirs, painter)?;
                    motion.restart_enter(now);
                    dirty = true;
                }
                drop(hook.take());
            }
        }
        let status = painter.words.title(&card);
        if status != title {
            // SAFETY: sets this thread's own window title, which Narrator reads.
            let _ = unsafe { SetWindowTextW(surface.hwnd, &HSTRING::from(&status)) };
            title = status;
        }
        if motion.finished(now) {
            return Ok(None);
        }
        if gpu.as_ref().is_some_and(std::thread::JoinHandle::is_finished) {
            switch_to_gpu(gpu.take(), painter, surface);
            dirty = true;
        }
        let animating = motion.busy(now);
        let period = if animating {
            16
        } else if !card.done() {
            if motion.reduced { 100 } else { 33 }
        } else {
            motion.exit_in_ms(now).map_or(500, |ms| ms.clamp(16, 500))
        };
        if dirty || now - last_frame >= period {
            let sync = u32::from(first_frame.is_some());
            if let Err(e) = surface.present(painter, &card, &mut motion, now, hover, sync) {
                if e.code() == DXGI_ERROR_DEVICE_REMOVED || e.code() == DXGI_ERROR_DEVICE_RESET {
                    log::warn!("launch card: device lost ({e}), recreating");
                    recover_device(painter, surface)?;
                    surface.present(painter, &card, &mut motion, now, hover, 0)?;
                } else {
                    return Err(e);
                }
            }
            dirty = false;
            last_frame = now;
            if first_frame.is_none() {
                if painter.gfx.warp {
                    let waker = wake.clone();
                    gpu = Some(std::thread::spawn(move || {
                        let d = gfx::device_low_power();
                        waker.wake();
                        d
                    }));
                }
                // SAFETY: shows this thread's own window without activating it.
                let _ = unsafe { ShowWindow(surface.hwnd, SW_SHOWNOACTIVATE) };
                let elapsed = began.elapsed();
                first_frame = Some(elapsed);
                if let Some(tx) = first_frame_tx.take() {
                    let _ = tx.send(elapsed);
                }
                log::info!("launch card: first frame after {} ms", elapsed.as_millis());
            }
        }
        let next_due = if animating {
            (last_frame + 16 - now_ms()).clamp(1, 16)
        } else if !card.done() {
            (last_frame + period - now_ms()).clamp(1, period)
        } else {
            motion.exit_in_ms(now_ms()).map_or(200, |ms| ms.clamp(1, 200))
        };
        // SAFETY: sleeps at 0% CPU until input, WM_APP_WAKE, or the next animation/timer deadline.
        unsafe { MsgWaitForMultipleObjects(None, false, next_due as u32, QS_ALLINPUT) };
    }
}
