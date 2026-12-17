#[cfg(windows)]
pub fn add_exclusions_with_uac(data_dir: &std::path::Path) -> Result<(), String> {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
    use windows::core::{HSTRING, w};

    let roblox_versions = std::env::var_os("LOCALAPPDATA")
        .map(|d| std::path::PathBuf::from(d).join("Roblox").join("Versions"))
        .ok_or_else(|| "LOCALAPPDATA unset".to_owned())?;
    let p1 = sanitize_exclusion_path(&roblox_versions)?;
    let p2 = sanitize_exclusion_path(data_dir)?;
    let script = format!("Add-MpPreference -ExclusionPath '{p1}','{p2}'");
    let encoded = encode_utf16le_base64(&script);
    let args = format!("-NoProfile -NonInteractive -WindowStyle Hidden -EncodedCommand {encoded}");
    let args_w = HSTRING::from(args);
    // SAFETY: triggers a standard interactive UAC elevation prompt to add two validated folder exclusions.
    let res = unsafe { ShellExecuteW(None, w!("runas"), w!("powershell.exe"), &args_w, None, SW_HIDE) };
    if (res.0 as isize) <= 32 {
        return Err(format!("ShellExecuteW runas returned {}", res.0 as isize));
    }
    Ok(())
}

#[cfg(any(windows, test))]
fn sanitize_exclusion_path(path: &std::path::Path) -> Result<String, String> {
    use std::path::Component;

    if path.components().any(|c| matches!(c, Component::ParentDir | Component::CurDir)) {
        return Err("exclusion path must not contain relative segments".to_owned());
    }
    let resolved = if path.exists() {
        if !path.is_dir() {
            return Err("exclusion target must be a directory".to_owned());
        }
        std::fs::canonicalize(path).map_err(|e| format!("canonicalize exclusion path: {e}"))?
    } else {
        let mut tail = Vec::new();
        let mut cur = path;
        while !cur.exists() {
            let name = cur.file_name().ok_or_else(|| "exclusion path has no existing ancestor".to_owned())?;
            tail.push(name.to_os_string());
            cur = cur.parent().ok_or_else(|| "exclusion path has no existing ancestor".to_owned())?;
        }
        if !cur.is_dir() {
            return Err("exclusion ancestor must be a directory".to_owned());
        }
        let mut base = std::fs::canonicalize(cur).map_err(|e| format!("canonicalize exclusion ancestor: {e}"))?;
        for seg in tail.into_iter().rev() {
            base.push(seg);
        }
        base
    };

    let raw = resolved.to_str().ok_or_else(|| "exclusion path must be valid UTF-8".to_owned())?;
    let clean = raw.strip_prefix(r"\\?\").unwrap_or(raw);
    let p = std::path::Path::new(clean);
    let mut normal_count = 0usize;
    for c in p.components() {
        match c {
            Component::Prefix(_) | Component::RootDir => {}
            Component::Normal(_) => normal_count += 1,
            Component::ParentDir | Component::CurDir => {
                return Err("exclusion path must not contain relative segments".to_owned());
            }
        }
    }
    if normal_count < 2 {
        return Err("refusing to exclude drive root or top-level folder".to_owned());
    }
    if !clean.bytes().all(|b| {
        b.is_ascii_alphanumeric() || matches!(b, b' ' | b':' | b'\\' | b'/' | b'-' | b'_' | b'.' | b'(' | b')')
    }) {
        return Err("exclusion path contains disallowed characters".to_owned());
    }
    Ok(clean.to_owned())
}

#[cfg(any(windows, test))]
fn encode_utf16le_base64(s: &str) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut bytes = Vec::with_capacity(s.len() * 2);
    for u in s.encode_utf16() {
        bytes.extend_from_slice(&u.to_le_bytes());
    }
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 { TABLE[((n >> 6) & 0x3f) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { TABLE[(n & 0x3f) as usize] as char } else { '=' });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_roots_and_injection_paths() {
        assert!(sanitize_exclusion_path(std::path::Path::new(r"C:\")).is_err());
        assert!(sanitize_exclusion_path(std::path::Path::new(r"C:\Users\x’;calc.exe;#")).is_err());
        assert!(sanitize_exclusion_path(std::path::Path::new(r"C:\Users\x'y\z")).is_err());
        assert!(sanitize_exclusion_path(std::path::Path::new(r"C:\Users\a\..\b")).is_err());
        assert_eq!(encode_utf16le_base64("hi"), "aABpAA==");
    }
}
