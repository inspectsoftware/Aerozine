#[cfg(windows)]
mod win {
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};

    use aerozine::turbo::{AerozineConfig, TurboConfig, load_config, save_config};
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Shell::{
        NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW,
    };
    use windows::Win32::UI::WindowsAndMessaging::*;
    use windows::core::{HSTRING, w};

    const WM_TRAY: u32 = WM_APP + 10;
    const WM_QUIT_DAEMON: u32 = WM_APP + 11;
    const ID_TURBO: usize = 1001;
    const ID_SAFE: usize = 1002;
    const ID_AUTOSTART: usize = 1003;
    const ID_UPDATE: usize = 1004;
    const ID_REGISTER: usize = 1005;
    const ID_UNREGISTER: usize = 1006;
    const ID_DEFENDER: usize = 1007;
    const ID_QUIT: usize = 1008;

    pub struct TrayState {
        pub data_dir: PathBuf,
        pub exe: PathBuf,
        pub cfg: Arc<Mutex<AerozineConfig>>,
        pub on_update_now: Arc<dyn Fn() + Send + Sync>,
    }

    pub struct TrayHandle(isize);

    impl TrayHandle {
        pub fn quit(&self) {
            if self.0 != 0 {
                // SAFETY: posts quit command to our own daemon tray message window.
                let _ = unsafe { PostMessageW(Some(HWND(self.0 as *mut _)), WM_QUIT_DAEMON, WPARAM(0), LPARAM(0)) };
            }
        }
    }

    pub fn run_tray(state: TrayState, on_ready: impl FnOnce(TrayHandle)) {
        let boxed = Box::into_raw(Box::new(state));
        // SAFETY: creates a hidden message window and tray icon owned by this thread; `boxed` is freed after WM_DESTROY.
        unsafe {
            let Ok(instance) = GetModuleHandleW(None) else {
                drop(Box::from_raw(boxed));
                return;
            };
            let class = w!("AerozineDaemonTray");
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(wndproc),
                hInstance: instance.into(),
                lpszClassName: class,
                ..Default::default()
            };
            RegisterClassExW(&wc);
            let Ok(hwnd) = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class,
                w!("Aerozine"),
                WS_OVERLAPPED,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(instance.into()),
                Some(boxed.cast()),
            ) else {
                drop(Box::from_raw(boxed));
                return;
            };

            let mut nid = NOTIFYICONDATAW {
                cbSize: size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: hwnd,
                uID: 1,
                uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
                uCallbackMessage: WM_TRAY,
                hIcon: LoadIconW(None, IDI_APPLICATION).unwrap_or_default(),
                ..Default::default()
            };
            let tip = "Aerozine · Turbo Roblox Launcher";
            for (dst, src) in nid.szTip.iter_mut().zip(tip.encode_utf16()) {
                *dst = src;
            }
            let _ = Shell_NotifyIconW(NIM_ADD, &nid);
            on_ready(TrayHandle(hwnd.0 as isize));

            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            let _ = DestroyWindow(hwnd);
            drop(Box::from_raw(boxed));
        }
    }

    unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        match msg {
            WM_NCCREATE => {
                // SAFETY: lp points to CREATESTRUCTW containing our boxed TrayState pointer.
                let cs = unsafe { &*(lp.0 as *const CREATESTRUCTW) };
                // SAFETY: stores user data pointer on our own window.
                unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize) };
                LRESULT(1)
            }
            WM_QUIT_DAEMON => {
                // SAFETY: posts WM_QUIT to exit this thread's GetMessageW loop.
                unsafe { PostQuitMessage(0) };
                LRESULT(0)
            }
            WM_TRAY => {
                let ev = (lp.0 as u32) & 0xFFFF;
                if ev == WM_RBUTTONUP || ev == WM_CONTEXTMENU || ev == WM_LBUTTONUP {
                    show_menu(hwnd);
                }
                LRESULT(0)
            }
            WM_COMMAND => {
                let id = wp.0 & 0xFFFF;
                handle_menu_command(hwnd, id);
                LRESULT(0)
            }
            // SAFETY: default window procedure.
            _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
        }
    }

    fn show_menu(hwnd: HWND) {
        // SAFETY: reads user pointer previously attached in WM_NCCREATE and displays Win32 popup menu.
        unsafe {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const TrayState;
            if ptr.is_null() {
                return;
            }
            let st = &*ptr;
            let fresh = load_config(&st.data_dir);
            let turbo_on = {
                let mut guard = st.cfg.lock().unwrap_or_else(|e| e.into_inner());
                *guard = fresh;
                guard.turbo.enabled
            };
            let autostart = crate::protocol::autostart_enabled();
            let Ok(menu) = CreatePopupMenu() else { return };
            let flag = |checked: bool| if checked { MF_STRING | MF_CHECKED } else { MF_STRING };
            let _ = AppendMenuW(menu, flag(turbo_on), ID_TURBO, &HSTRING::from("Turbo Mode (Default)"));
            let _ = AppendMenuW(menu, flag(!turbo_on), ID_SAFE, &HSTRING::from("Safe / Strict ToU Mode"));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
            let _ = AppendMenuW(menu, flag(autostart), ID_AUTOSTART, &HSTRING::from("Start Daemon with Windows"));
            let _ = AppendMenuW(menu, MF_STRING, ID_UPDATE, &HSTRING::from("Update Roblox Now"));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
            let _ = AppendMenuW(menu, MF_STRING, ID_REGISTER, &HSTRING::from("Set Aerozine as Default Launcher"));
            let _ = AppendMenuW(menu, MF_STRING, ID_UNREGISTER, &HSTRING::from("Restore Previous Launcher"));
            let _ = AppendMenuW(menu, MF_STRING, ID_DEFENDER, &HSTRING::from("Add Defender Exclusion (Admin)..."));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
            let _ = AppendMenuW(menu, MF_STRING, ID_QUIT, &HSTRING::from("Quit Aerozine"));

            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let _ = SetForegroundWindow(hwnd);
            let _ = TrackPopupMenu(menu, TPM_RIGHTBUTTON | TPM_BOTTOMALIGN, pt.x, pt.y, Some(0), hwnd, None);
            let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
            let _ = DestroyMenu(menu);
        }
    }

    fn handle_menu_command(hwnd: HWND, id: usize) {
        // SAFETY: reads user pointer attached in WM_NCCREATE.
        let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const TrayState };
        if ptr.is_null() {
            return;
        }
        // SAFETY: `ptr` lives until after the message loop exits.
        let st = unsafe { &*ptr };
        match id {
            ID_TURBO => {
                let mut cfg = st.cfg.lock().unwrap_or_else(|e| e.into_inner());
                cfg.turbo = TurboConfig::turbo();
                let _ = save_config(&st.data_dir, &cfg);
            }
            ID_SAFE => {
                let mut cfg = st.cfg.lock().unwrap_or_else(|e| e.into_inner());
                cfg.turbo = TurboConfig::safe();
                let _ = save_config(&st.data_dir, &cfg);
            }
            ID_AUTOSTART => {
                let next = !crate::protocol::autostart_enabled();
                let _ = crate::protocol::set_autostart(&st.exe, next);
            }
            ID_UPDATE => (st.on_update_now)(),
            ID_REGISTER => {
                if crate::protocol::register(&st.exe).is_ok() {
                    let mut cfg = st.cfg.lock().unwrap_or_else(|e| e.into_inner());
                    cfg.protocol_hold = true;
                    let _ = save_config(&st.data_dir, &cfg);
                }
            }
            ID_UNREGISTER => {
                if crate::protocol::unregister().is_ok() {
                    let mut cfg = st.cfg.lock().unwrap_or_else(|e| e.into_inner());
                    cfg.protocol_hold = false;
                    let _ = save_config(&st.data_dir, &cfg);
                }
            }
            ID_DEFENDER => {
                let _ = crate::defender::add_exclusions_with_uac(&st.data_dir);
            }
            ID_QUIT => {
                // SAFETY: exits this daemon's tray message loop.
                unsafe { PostQuitMessage(0) };
            }
            _ => {}
        }
    }
}

#[cfg(windows)]
pub use win::*;
