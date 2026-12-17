#[cfg(windows)]
mod win {
    use std::path::{Path, PathBuf};

    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW,
    };
    use windows::core::{HSTRING, PCWSTR};

    const SCHEMES: [&str; 2] = ["roblox-player", "roblox"];
    const BEFORE: &str = "AerozineBefore";
    const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    const RUN_NAME: &str = "AerozineDaemon";

    pub fn register(exe: &Path) -> Result<(), String> {
        let cmd = format!("\"{}\" \"%1\"", exe.display());
        for scheme in SCHEMES {
            let key = format!(r"Software\Classes\{scheme}");
            let open = format!(r"{key}\shell\open\command");
            if let Some(before) = reg_string(HKEY_CURRENT_USER, &open, None)
                && !is_aerozine_command(&before)
            {
                reg_set(&key, Some(BEFORE), &before)?;
            }
            reg_set(&key, None, "URL: Roblox Protocol")?;
            reg_set(&key, Some("URL Protocol"), "")?;
            reg_set(&open, None, &cmd)?;
        }
        Ok(())
    }

    pub fn unregister() -> Result<(), String> {
        for scheme in SCHEMES {
            let key = format!(r"Software\Classes\{scheme}");
            let open = format!(r"{key}\shell\open\command");
            if let Some(before) = reg_string(HKEY_CURRENT_USER, &key, Some(BEFORE)) {
                reg_set(&open, None, &before)?;
                let _ = reg_delete_value(&key, BEFORE);
            } else if let Some(roblox) = aerozine::spawn::find_roblox_exe(None) {
                reg_set(&open, None, &format!("\"{}\" %1", roblox.display()))?;
            }
        }
        Ok(())
    }

    pub fn reclaim_if_stolen(exe: &Path, hold: bool) -> bool {
        if !hold {
            return false;
        }
        let open = r"Software\Classes\roblox-player\shell\open\command";
        let Some(cur) = reg_string(HKEY_CURRENT_USER, open, None) else {
            let _ = register(exe);
            return true;
        };
        if is_aerozine_command(&cur) {
            return true;
        }
        let lower = cur.to_ascii_lowercase();
        let is_roblox = lower.contains("robloxplayerbeta.exe")
            || lower.contains("robloxplayerlauncher.exe")
            || lower.contains("robloxplayerinstaller.exe");
        if is_roblox {
            let _ = register(exe);
            return true;
        }
        false
    }

    pub fn set_autostart(exe: &Path, enable: bool) -> Result<(), String> {
        if enable {
            let val = format!("\"{}\" --daemon", exe.display());
            reg_set(RUN_KEY, Some(RUN_NAME), &val)
        } else {
            let _ = reg_delete_value(RUN_KEY, RUN_NAME);
            Ok(())
        }
    }

    pub fn autostart_enabled() -> bool {
        reg_string(HKEY_CURRENT_USER, RUN_KEY, Some(RUN_NAME)).is_some()
    }

    fn is_aerozine_command(cmd: &str) -> bool {
        let trimmed = cmd.trim();
        let path_part = if let Some(rest) = trimmed.strip_prefix('"') {
            rest.split('"').next().unwrap_or_default()
        } else {
            trimmed.split_whitespace().next().unwrap_or_default()
        };
        PathBuf::from(path_part)
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case("aerozine.exe"))
    }

    fn reg_string(root: HKEY, key: &str, name: Option<&str>) -> Option<String> {
        let key_w = HSTRING::from(key);
        let name_w = name.map(HSTRING::from);
        let name_ptr = name_w.as_ref().map_or(PCWSTR::null(), |n| PCWSTR(n.as_ptr()));
        let mut size = 0u32;
        let flags = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ;
        // SAFETY: queries buffer length for REG_SZ/REG_EXPAND_SZ registry value.
        unsafe { RegGetValueW(root, &key_w, name_ptr, flags, None, None, Some(&mut size)) }.ok().ok()?;
        let mut buf = vec![0u16; (size as usize).div_ceil(2)];
        // SAFETY: reads string value into `buf` of `size` bytes.
        unsafe { RegGetValueW(root, &key_w, name_ptr, flags, None, Some(buf.as_mut_ptr().cast()), Some(&mut size)) }.ok().ok()?;
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..end]))
    }

    fn reg_set(key: &str, name: Option<&str>, value: &str) -> Result<(), String> {
        let key_w = HSTRING::from(key);
        let name_w = name.map(HSTRING::from);
        let name_ptr = name_w.as_ref().map_or(PCWSTR::null(), |n| PCWSTR(n.as_ptr()));
        let data: Vec<u16> = value.encode_utf16().chain([0]).collect();
        // SAFETY: writes live NUL-terminated UTF-16 REG_SZ value to HKCU.
        let r = unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, &key_w, name_ptr, REG_SZ.0, Some(data.as_ptr().cast()), (data.len() * 2) as u32) };
        r.ok().map_err(|e| format!("registry write {key}: {e}"))
    }

    fn reg_delete_value(key: &str, name: &str) -> Result<(), String> {
        let (key_w, name_w) = (HSTRING::from(key), HSTRING::from(name));
        // SAFETY: deletes value under HKCU.
        let r = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, &key_w, &name_w) };
        r.ok().map_err(|e| format!("registry delete {key}\\{name}: {e}"))
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use windows::Win32::System::Registry::{RegDeleteKeyW, RegDeleteTreeW};

        #[test]
        fn registry_backup_and_restore_roundtrip() {
            let root = format!(r"Software\Aerozine-test-{}", std::process::id());
            let open = format!(r"{root}\shell\open\command");
            reg_set(&open, None, r#""C:\Roblox\RobloxPlayerBeta.exe" %1"#).unwrap();
            let prev = reg_string(HKEY_CURRENT_USER, &open, None).unwrap();
            reg_set(&root, Some(BEFORE), &prev).unwrap();
            reg_set(&open, None, r#""C:\Aerozine\aerozine.exe" "%1""#).unwrap();
            assert!(is_aerozine_command(&reg_string(HKEY_CURRENT_USER, &open, None).unwrap()));

            let restored = reg_string(HKEY_CURRENT_USER, &root, Some(BEFORE)).unwrap();
            reg_set(&open, None, &restored).unwrap();
            assert_eq!(reg_string(HKEY_CURRENT_USER, &open, None).as_deref(), Some(r#""C:\Roblox\RobloxPlayerBeta.exe" %1"#));

            let root_w = HSTRING::from(root.as_str());
            // SAFETY: deletes only this test's temporary HKCU key tree.
            unsafe {
                let _ = RegDeleteTreeW(HKEY_CURRENT_USER, &root_w);
                let _ = RegDeleteKeyW(HKEY_CURRENT_USER, &root_w);
            }
        }
    }
}

#[cfg(windows)]
pub use win::*;
