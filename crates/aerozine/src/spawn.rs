use std::path::{Path, PathBuf};

use crate::turbo::TurboConfig;

#[derive(Debug, Clone)]
pub struct Spawned {
    pub pid: u32,
    pub start_time: u64,
    pub exe: PathBuf,
}

const DNS_HOSTS: [&str; 5] = [
    "clientsettingscdn.roblox.com:443",
    "apis.roblox.com:443",
    "gamejoin.roblox.com:443",
    "assetdelivery.roblox.com:443",
    "auth.roblox.com:443",
];

pub fn warm_dns() {
    for host in DNS_HOSTS {
        let _ = std::thread::Builder::new().name("aerozine-dns".into()).spawn(move || {
            use std::net::ToSocketAddrs;
            let _ = host.to_socket_addrs();
        });
    }
}

#[cfg(windows)]
pub fn find_roblox_exe(preferred_version: Option<&str>) -> Option<PathBuf> {
    use windows::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
    use windows::core::HSTRING;

    const PLAYER: &str = "RobloxPlayerBeta.exe";
    let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    if let (Some(ver), Some(local)) = (preferred_version, &local) {
        let p = local.join("Roblox").join("Versions").join(ver).join(PLAYER);
        if p.is_file() {
            return Some(p);
        }
    }

    let read_reg = |root: HKEY, key: &str, name: &str| -> Option<String> {
        let (key_w, name_w) = (HSTRING::from(key), HSTRING::from(name));
        let mut size = 0u32;
        // SAFETY: queries buffer size of REG_SZ value.
        unsafe { RegGetValueW(root, &key_w, &name_w, RRF_RT_REG_SZ, None, None, Some(&mut size)) }.ok().ok()?;
        let mut buf = vec![0u16; (size as usize).div_ceil(2)];
        // SAFETY: reads REG_SZ value into `buf` of `size` bytes.
        unsafe { RegGetValueW(root, &key_w, &name_w, RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr().cast()), Some(&mut size)) }.ok().ok()?;
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..end]))
    };

    const ENVS: [(HKEY, &str); 3] = [
        (HKEY_CURRENT_USER, r"Software\ROBLOX Corporation\Environments\roblox-player"),
        (HKEY_LOCAL_MACHINE, r"SOFTWARE\ROBLOX Corporation\Environments\roblox-player"),
        (HKEY_LOCAL_MACHINE, r"SOFTWARE\WOW6432Node\ROBLOX Corporation\Environments\roblox-player"),
    ];
    for (root, key) in ENVS {
        if let Some(raw) = read_reg(root, key, "clientExe") {
            let p = PathBuf::from(raw.trim().trim_matches('"'));
            if p.is_file() && !in_windows_apps(&p) {
                return Some(p);
            }
        }
    }

    let mut dirs = Vec::new();
    if let Some(local) = local {
        dirs.push(local.join("Roblox").join("Versions"));
    }
    for env in ["ProgramFiles(x86)", "ProgramFiles"] {
        if let Some(base) = std::env::var_os(env) {
            dirs.push(PathBuf::from(base).join("Roblox").join("Versions"));
        }
    }

    let mut newest: Option<(std::time::SystemTime, PathBuf)> = None;
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else { continue };
        for e in entries.flatten() {
            let exe = e.path().join(PLAYER);
            if !exe.is_file() || in_windows_apps(&exe) {
                continue;
            }
            let mtime = std::fs::metadata(&exe).and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
            if newest.as_ref().is_none_or(|(t, _)| mtime > *t) {
                newest = Some((mtime, exe));
            }
        }
    }
    newest.map(|(_, p)| p)
}

#[cfg(not(windows))]
pub fn find_roblox_exe(_preferred_version: Option<&str>) -> Option<PathBuf> {
    None
}

#[cfg(windows)]
fn in_windows_apps(path: &Path) -> bool {
    path.components().any(|c| c.as_os_str().eq_ignore_ascii_case("WindowsApps"))
}

pub fn merge_gpu_preference(existing: Option<&str>, enable_high_perf: bool) -> Option<String> {
    let mut tokens: Vec<&str> = existing
        .unwrap_or_default()
        .split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.starts_with("GpuPreference="))
        .collect();
    if enable_high_perf {
        tokens.insert(0, "GpuPreference=2");
    }
    if tokens.is_empty() {
        None
    } else {
        let mut s = tokens.join(";");
        s.push(';');
        Some(s)
    }
}

#[cfg(windows)]
pub fn sync_gpu_preference(exe: &Path, enable_high_perf: bool) {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW};
    use windows::core::HSTRING;

    const KEY: &str = r"Software\Microsoft\DirectX\UserGpuPreferences";
    let key_w = HSTRING::from(KEY);
    let val_name = exe.display().to_string();
    let name_w = HSTRING::from(val_name.as_str());

    let mut size = 0u32;
    let existing = {
        // SAFETY: queries optional REG_SZ value size in UserGpuPreferences.
        let ok = unsafe { RegGetValueW(HKEY_CURRENT_USER, &key_w, &name_w, RRF_RT_REG_SZ, None, None, Some(&mut size)) };
        if ok.is_ok() && size > 0 {
            let mut buf = vec![0u16; (size as usize).div_ceil(2)];
            // SAFETY: reads existing REG_SZ value into `buf`.
            if unsafe { RegGetValueW(HKEY_CURRENT_USER, &key_w, &name_w, RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr().cast()), Some(&mut size)) }.is_ok() {
                let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                Some(String::from_utf16_lossy(&buf[..end]))
            } else {
                None
            }
        } else {
            None
        }
    };

    match merge_gpu_preference(existing.as_deref(), enable_high_perf) {
        Some(next) if existing.as_deref() != Some(next.as_str()) => {
            let data: Vec<u16> = next.encode_utf16().chain([0]).collect();
            // SAFETY: writes REG_SZ with live NUL-terminated UTF-16 buffer into HKCU.
            let _ = unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, &key_w, &name_w, REG_SZ.0, Some(data.as_ptr().cast()), (data.len() * 2) as u32) };
        }
        None if existing.is_some() => {
            // SAFETY: removes empty UserGpuPreferences value from HKCU.
            let _ = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, &key_w, &name_w) };
        }
        _ => {}
    }
}

#[cfg(not(windows))]
pub fn sync_gpu_preference(_exe: &Path, _enable_high_perf: bool) {}

#[cfg(windows)]
pub fn prefetch_binaries(exe: &Path) {
    use std::ffi::c_void;
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    use windows::Win32::System::Memory::{CreateFileMappingW, FILE_MAP_READ, MapViewOfFile, PAGE_READONLY, UnmapViewOfFile};
    use windows::Win32::System::Threading::GetCurrentProcess;
    use windows::core::{s, w};

    #[repr(C)]
    struct Win32MemoryRangeEntry {
        virtual_address: *mut c_void,
        number_of_bytes: usize,
    }
    type FnPrefetchVirtualMemory = unsafe extern "system" fn(HANDLE, usize, *const Win32MemoryRangeEntry, u32) -> i32;

    // SAFETY: resolves PrefetchVirtualMemory from already-loaded kernel32.dll.
    let prefetch_fn: Option<FnPrefetchVirtualMemory> = unsafe {
        GetModuleHandleW(w!("kernel32.dll"))
            .ok()
            .and_then(|h| GetProcAddress(h, s!("PrefetchVirtualMemory")))
            .map(|p| std::mem::transmute(p))
    };
    let Some(prefetch) = prefetch_fn else { return };

    let mut targets = vec![exe.to_path_buf()];
    if let Some(dir) = exe.parent() {
        let dll = dir.join("RobloxPlayerBeta.dll");
        if dll.is_file() {
            targets.push(dll);
        }
    }
    const MAX_PREFETCH: usize = 64 * 1024 * 1024;
    for path in targets {
        let Ok(file) = std::fs::File::open(&path) else { continue };
        let Ok(len) = file.metadata().map(|m| m.len() as usize) else { continue };
        if len == 0 {
            continue;
        }
        let span = len.min(MAX_PREFETCH);
        // SAFETY: read-only mapping inside our own process, unmapped and closed immediately before CreateProcessW.
        unsafe {
            let Ok(mapping) = CreateFileMappingW(HANDLE(file.as_raw_handle()), None, PAGE_READONLY, 0, 0, None) else {
                continue;
            };
            let view = MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, span);
            if !view.Value.is_null() {
                let entry = Win32MemoryRangeEntry { virtual_address: view.Value, number_of_bytes: span };
                let _ = prefetch(GetCurrentProcess(), 1, &entry, 0);
                let _ = UnmapViewOfFile(view);
            }
            let _ = CloseHandle(mapping);
        }
    }
}

#[cfg(not(windows))]
pub fn prefetch_binaries(_exe: &Path) {}

#[cfg(windows)]
pub fn prewake_dgpu() {
    let _ = std::thread::Builder::new().name("aerozine-dgpu-wake".into()).spawn(|| {
        use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
        use windows::Win32::Graphics::Direct3D11::{D3D11_CREATE_DEVICE_SINGLETHREADED, D3D11_SDK_VERSION};
        use windows::Win32::Graphics::Dxgi::{
            DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE, DXGI_GPU_PREFERENCE_MINIMUM_POWER, IDXGIAdapter,
            IDXGIAdapter1, IDXGIFactory6,
        };
        use windows::core::Interface;

        let Ok(factory) = crate::card::loader::create_dxgi_factory1() else { return };
        let Ok(f6) = factory.cast::<IDXGIFactory6>() else { return };
        // SAFETY: queries high-performance and minimum-power adapters to detect hybrid Optimus/switchable laptops.
        let (hi, lo): (Option<IDXGIAdapter1>, Option<IDXGIAdapter1>) = unsafe {
            (
                f6.EnumAdapterByGpuPreference(0, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE).ok(),
                f6.EnumAdapterByGpuPreference(0, DXGI_GPU_PREFERENCE_MINIMUM_POWER).ok(),
            )
        };
        let Some(hi) = hi else { return };
        // SAFETY: reads adapter descriptors.
        let Ok(hi_desc) = (unsafe { hi.GetDesc1() }) else { return };
        if (hi_desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 {
            return;
        }
        let same_as_lo = lo
            .and_then(|a| unsafe { a.GetDesc1().ok() })
            .is_some_and(|d| d.AdapterLuid.LowPart == hi_desc.AdapterLuid.LowPart && d.AdapterLuid.HighPart == hi_desc.AdapterLuid.HighPart);
        if same_as_lo {
            return;
        }
        if let Ok(base) = hi.cast::<IDXGIAdapter>()
            && let Ok(dev) = crate::card::loader::d3d11_create_device(Some(&base), D3D_DRIVER_TYPE_UNKNOWN, D3D11_CREATE_DEVICE_SINGLETHREADED, D3D11_SDK_VERSION)
        {
            std::thread::sleep(std::time::Duration::from_millis(450));
            drop(dev);
        }
    });
}

#[cfg(not(windows))]
pub fn prewake_dgpu() {}

#[cfg(windows)]
pub fn launch(exe: &Path, uri: &str, extra_args: &[String], turbo: &TurboConfig, eco_alt: bool) -> Result<Spawned, String> {
    use windows::Win32::Foundation::{CloseHandle, FILETIME};
    use windows::Win32::System::Threading::{
        CREATE_DEFAULT_ERROR_MODE, CreateProcessW, GetProcessTimes, PROCESS_INFORMATION, PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_STATE, ProcessPowerThrottling, STARTUPINFOW,
        SetProcessInformation,
    };
    use windows::core::{HSTRING, PWSTR};

    if turbo.effective_dns_prewarm() {
        warm_dns();
    }
    if turbo.effective_gpu_preference_high() {
        sync_gpu_preference(exe, true);
    }
    if turbo.effective_dgpu_prewake() {
        prewake_dgpu();
    }
    if turbo.effective_prefetch_vm() {
        prefetch_binaries(exe);
    }

    let mut cmd = String::with_capacity(exe.as_os_str().len() + uri.len() + 64);
    cmd.push('"');
    cmd.push_str(&exe.display().to_string());
    cmd.push('"');
    for arg in extra_args {
        cmd.push(' ');
        push_windows_arg(&mut cmd, arg);
    }
    if !uri.is_empty() {
        cmd.push(' ');
        push_windows_arg(&mut cmd, uri);
    }
    let mut cmd_w: Vec<u16> = cmd.encode_utf16().chain([0]).collect();
    let app_w = HSTRING::from(exe.as_os_str());
    let cwd_w = exe.parent().map(|p| HSTRING::from(p.as_os_str()));

    let si = STARTUPINFOW { cb: size_of::<STARTUPINFOW>() as u32, ..Default::default() };
    let mut pi = PROCESS_INFORMATION::default();
    // SAFETY: direct Win32 CreateProcessW with non-inherited handles; hThread and hProcess are closed immediately below.
    let created = unsafe {
        CreateProcessW(
            &app_w,
            Some(PWSTR(cmd_w.as_mut_ptr())),
            None,
            None,
            false,
            CREATE_DEFAULT_ERROR_MODE,
            None,
            cwd_w.as_ref().map_or(windows::core::PCWSTR::null(), |c| windows::core::PCWSTR(c.as_ptr())),
            &si,
            &mut pi,
        )
    };
    if let Err(e) = created {
        return Err(format!("CreateProcessW failed for {}: {e}", exe.display()));
    }

    let pid = pi.dwProcessId;
    let mut c = FILETIME::default();
    let mut e = FILETIME::default();
    let mut k = FILETIME::default();
    let mut u = FILETIME::default();
    // SAFETY: reads creation time from newly created process handle before closing it.
    let start_time = unsafe {
        if GetProcessTimes(pi.hProcess, &mut c, &mut e, &mut k, &mut u).is_ok() {
            (u64::from(c.dwHighDateTime) << 32) | u64::from(c.dwLowDateTime)
        } else {
            0
        }
    };

    if turbo.effective_eco_qos_opt_out() && !eco_alt {
        let state = PROCESS_POWER_THROTTLING_STATE {
            Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
            ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
            StateMask: 0,
        };
        // SAFETY: disables Windows 11 EcoQoS throttling on the child before closing hProcess immediately.
        let _ = unsafe {
            SetProcessInformation(
                pi.hProcess,
                ProcessPowerThrottling,
                (&raw const state).cast(),
                size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
            )
        };
    }

    // SAFETY: closes both process and thread handles immediately (< 1 ms post-spawn).
    unsafe {
        let _ = CloseHandle(pi.hThread);
        let _ = CloseHandle(pi.hProcess);
    }

    Ok(Spawned { pid, start_time, exe: exe.to_path_buf() })
}

#[cfg(not(windows))]
pub fn launch(exe: &Path, uri: &str, extra_args: &[String], _turbo: &TurboConfig, _eco_alt: bool) -> Result<Spawned, String> {
    let mut cmd = std::process::Command::new(exe);
    cmd.args(extra_args);
    if !uri.is_empty() {
        cmd.arg(uri);
    }
    let child = cmd.spawn().map_err(|e| e.to_string())?;
    Ok(Spawned { pid: child.id(), start_time: 0, exe: exe.to_path_buf() })
}

#[cfg(any(windows, test))]
fn push_windows_arg(out: &mut String, arg: &str) {
    let needs_quotes = arg.is_empty() || arg.bytes().any(|b| matches!(b, b' ' | b'\t' | b'"'));
    if !needs_quotes {
        out.push_str(arg);
        return;
    }
    out.push('"');
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        match ch {
            '\\' => backslashes += 1,
            '"' => {
                for _ in 0..(backslashes * 2 + 1) {
                    out.push('\\');
                }
                out.push('"');
                backslashes = 0;
            }
            c => {
                for _ in 0..backslashes {
                    out.push('\\');
                }
                backslashes = 0;
                out.push(c);
            }
        }
    }
    for _ in 0..(backslashes * 2) {
        out.push('\\');
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpu_preference_preserves_other_tokens() {
        assert_eq!(merge_gpu_preference(None, true).as_deref(), Some("GpuPreference=2;"));
        assert_eq!(merge_gpu_preference(Some("AutoHDREnable=1;"), true).as_deref(), Some("GpuPreference=2;AutoHDREnable=1;"));
        assert_eq!(merge_gpu_preference(Some("GpuPreference=1;AutoHDREnable=1;"), true).as_deref(), Some("GpuPreference=2;AutoHDREnable=1;"));
        assert_eq!(merge_gpu_preference(Some("GpuPreference=2;AutoHDREnable=1;"), false).as_deref(), Some("AutoHDREnable=1;"));
        assert_eq!(merge_gpu_preference(Some("GpuPreference=2;"), false), None);
    }

    #[test]
    fn windows_arg_quoting_handles_spaces_and_quotes() {
        let mut s = String::new();
        push_windows_arg(&mut s, "roblox-player:1+launchmode:play");
        assert_eq!(s, "roblox-player:1+launchmode:play");
        s.clear();
        push_windows_arg(&mut s, "a b");
        assert_eq!(s, "\"a b\"");
    }
}
