use std::path::Path;

pub const FORBIDDEN_GRAPHICS_DLLS: [&str; 6] = [
    "d3d11.dll",
    "d2d1.dll",
    "dwrite.dll",
    "dcomp.dll",
    "dxgi.dll",
    "windowscodecs.dll",
];

pub fn imported_dlls(path: &Path) -> Result<Vec<String>, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    parse_pe_imports(&bytes)
}

pub fn parse_pe_imports(b: &[u8]) -> Result<Vec<String>, String> {
    let u16_at = |off: usize| -> Result<u16, String> {
        let s = b.get(off..off + 2).ok_or_else(|| "truncated PE u16".to_owned())?;
        Ok(u16::from_le_bytes([s[0], s[1]]))
    };
    let u32_at = |off: usize| -> Result<u32, String> {
        let s = b.get(off..off + 4).ok_or_else(|| "truncated PE u32".to_owned())?;
        Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    };
    if b.get(0..2) != Some(b"MZ") {
        return Err("not a PE file".into());
    }
    let pe_off = u32_at(0x3C)? as usize;
    if b.get(pe_off..pe_off + 4) != Some(b"PE\0\0") {
        return Err("missing PE signature".into());
    }
    let num_sections = u16_at(pe_off + 6)? as usize;
    let opt_size = u16_at(pe_off + 20)? as usize;
    let opt_off = pe_off + 24;
    let magic = u16_at(opt_off)?;
    let import_dir_off = match magic {
        0x20B => opt_off + 112 + 8, // PE32+ DataDirectory[1]
        0x10B => opt_off + 96 + 8,  // PE32 DataDirectory[1]
        _ => return Err(format!("unknown PE magic 0x{magic:x}")),
    };
    let import_rva = u32_at(import_dir_off)?;
    if import_rva == 0 {
        return Ok(Vec::new());
    }
    let sec_off = opt_off + opt_size;
    let mut sections = Vec::with_capacity(num_sections);
    for i in 0..num_sections {
        let s = sec_off + i * 40;
        let vsize = u32_at(s + 8)?;
        let vaddr = u32_at(s + 12)?;
        let raw_size = u32_at(s + 16)?;
        let raw_ptr = u32_at(s + 20)?;
        sections.push((vaddr, vsize.max(raw_size), raw_ptr));
    }
    let rva_to_off = |rva: u32| -> Option<usize> {
        for &(vaddr, span, raw_ptr) in &sections {
            if rva >= vaddr && rva < vaddr.saturating_add(span) {
                return Some((raw_ptr + (rva - vaddr)) as usize);
            }
        }
        None
    };

    let mut cur = rva_to_off(import_rva).ok_or_else(|| "import RVA out of sections".to_owned())?;
    let mut dlls = Vec::new();
    loop {
        let name_rva = u32_at(cur + 12)?;
        let first_thunk = u32_at(cur + 16)?;
        if name_rva == 0 && first_thunk == 0 {
            break;
        }
        if let Some(off) = rva_to_off(name_rva)
            && let Some(tail) = b.get(off..)
        {
            let end = tail.iter().position(|&c| c == 0).unwrap_or(0);
            let name = String::from_utf8_lossy(&tail[..end]).to_ascii_lowercase();
            if !name.is_empty() {
                dlls.push(name);
            }
        }
        cur += 20;
    }
    Ok(dlls)
}

pub fn forbidden_graphics_imports(path: &Path) -> Result<Vec<String>, String> {
    let all = imported_dlls(path)?;
    Ok(all
        .into_iter()
        .filter(|d| FORBIDDEN_GRAPHICS_DLLS.iter().any(|f| d.eq_ignore_ascii_case(f)))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn current_test_binary_has_zero_static_graphics_dll_imports() {
        let exe = std::env::current_exe().unwrap();
        let bad = forbidden_graphics_imports(&exe).unwrap();
        assert!(bad.is_empty(), "graphics DLLs must stay dynamically loaded via loader.rs, found: {bad:?}");
    }
}
