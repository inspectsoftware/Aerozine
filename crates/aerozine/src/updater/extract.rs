use std::collections::HashSet;
use std::io::{Cursor, Read};
use std::path::{Component, Path, PathBuf};

use md5::{Digest, Md5};
use zip::ZipArchive;

pub const ROBLOX_SIGNER: &str = "Roblox Corporation";
pub const APP_SETTINGS_XML: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\r\n<Settings>\r\n\t<ContentFolder>content</ContentFolder>\r\n\t<BaseUrl>http://www.roblox.com</BaseUrl>\r\n</Settings>\r\n";

fn sanitize_entry(name: &str) -> Option<PathBuf> {
    let normalized = name.replace('\\', "/");
    let mut out = PathBuf::new();
    for comp in Path::new(&normalized).components() {
        match comp {
            Component::Normal(p) => out.push(p),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    (!out.as_os_str().is_empty()).then_some(out)
}

pub type ExtractedFile = (String, u64, String);

pub fn extract_zip_parallel(bytes: &[u8], dest: &Path) -> Result<Vec<ExtractedFile>, String> {
    std::fs::create_dir_all(dest).map_err(|e| format!("create dir {}: {e}", dest.display()))?;
    let mut archive = ZipArchive::new(Cursor::new(bytes)).map_err(|e| format!("zip open: {e}"))?;
    let mut jobs: Vec<(usize, PathBuf, String, u64)> = Vec::with_capacity(archive.len());
    let mut dirs: HashSet<PathBuf> = HashSet::new();

    for i in 0..archive.len() {
        let entry = archive.by_index_raw(i).map_err(|e| format!("zip entry {i}: {e}"))?;
        let raw_name = entry.name().map_err(|e| format!("zip entry {i} name: {e}"))?.into_owned();
        if entry.is_dir() || raw_name.ends_with('/') || raw_name.ends_with('\\') {
            let Some(rel) = sanitize_entry(&raw_name) else {
                return Err(format!("unsafe zip dir path: {raw_name}"));
            };
            dirs.insert(dest.join(rel));
            continue;
        }
        let Some(rel) = sanitize_entry(&raw_name) else {
            return Err(format!("unsafe zip path: {raw_name}"));
        };
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        if let Some(parent) = dest.join(&rel).parent() {
            dirs.insert(parent.to_path_buf());
        }
        jobs.push((i, rel, rel_str, entry.size()));
    }
    drop(archive);

    for d in dirs {
        std::fs::create_dir_all(&d).map_err(|e| format!("mkdir {}: {e}", d.display()))?;
    }

    if jobs.is_empty() {
        return Ok(Vec::new());
    }

    jobs.sort_unstable_by_key(|&(_, _, _, sz)| std::cmp::Reverse(sz));
    let workers = std::thread::available_parallelism()
        .map(std::num::NonZeroUsize::get)
        .unwrap_or(4)
        .clamp(1, 8)
        .min(jobs.len());

    let mut buckets: Vec<Vec<(usize, PathBuf, String, u64)>> = (0..workers).map(|_| Vec::new()).collect();
    let mut loads = vec![0u64; workers];
    for job in jobs {
        let idx = loads.iter().enumerate().min_by_key(|&(_, l)| *l).map_or(0, |(i, _)| i);
        loads[idx] = loads[idx].saturating_add(job.3.max(4096));
        buckets[idx].push(job);
    }

    let results: Result<Vec<Vec<ExtractedFile>>, String> = std::thread::scope(|scope| {
        let handles: Vec<_> = buckets
            .into_iter()
            .filter(|b| !b.is_empty())
            .map(|bucket| {
                scope.spawn(move || -> Result<Vec<ExtractedFile>, String> {
                    let mut arch = ZipArchive::new(Cursor::new(bytes)).map_err(|e| format!("worker zip open: {e}"))?;
                    let mut out = Vec::with_capacity(bucket.len());
                    let mut copy_buf = vec![0u8; 256 * 1024];
                    for (idx, rel, rel_str, _) in bucket {
                        let mut entry = arch.by_index(idx).map_err(|e| format!("inflate {rel_str}: {e}"))?;
                        let target = dest.join(&rel);
                        let mut file = std::fs::File::create(&target).map_err(|e| format!("create {}: {e}", target.display()))?;
                        let mut written = 0u64;
                        let mut hasher = Md5::new();
                        loop {
                            let n = entry.read(&mut copy_buf).map_err(|e| format!("read {rel_str}: {e}"))?;
                            if n == 0 {
                                break;
                            }
                            use std::io::Write;
                            file.write_all(&copy_buf[..n]).map_err(|e| format!("write {}: {e}", target.display()))?;
                            hasher.update(&copy_buf[..n]);
                            written += n as u64;
                        }
                        let md5_hex = format!("{:x}", hasher.finalize());
                        out.push((rel_str, written, md5_hex));
                    }
                    Ok(out)
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().unwrap_or_else(|_| Err("extract worker panicked".into())))
            .collect()
    });

    let mut files = Vec::new();
    for part in results? {
        files.extend(part);
    }
    Ok(files)
}

pub fn write_app_settings(version_dir: &Path) -> std::io::Result<()> {
    std::fs::write(version_dir.join("AppSettings.xml"), APP_SETTINGS_XML)
}

#[cfg(windows)]
pub fn verify_authenticode(path: &Path, expected_signer: &str) -> Result<(), String> {
    use windows::Win32::Foundation::{HWND, INVALID_HANDLE_VALUE};
    use windows::Win32::Security::WinTrust::{
        WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA, WINTRUST_DATA_0, WINTRUST_FILE_INFO, WTD_CHOICE_FILE,
        WTD_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT, WTD_REVOKE_WHOLECHAIN, WTD_STATEACTION_CLOSE, WTD_STATEACTION_VERIFY,
        WTD_UI_NONE, WTHelperGetProvCertFromChain, WTHelperGetProvSignerFromChain, WTHelperProvDataFromStateData,
        WinVerifyTrust,
    };
    use windows::core::{HSTRING, PCWSTR};

    let wide = HSTRING::from(path.as_os_str());
    let mut file = WINTRUST_FILE_INFO {
        cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: PCWSTR(wide.as_ptr()),
        ..Default::default()
    };
    let mut data = WINTRUST_DATA {
        cbStruct: size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_WHOLECHAIN,
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 { pFile: &mut file },
        dwStateAction: WTD_STATEACTION_VERIFY,
        dwProvFlags: WTD_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT,
        ..Default::default()
    };
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    let hwnd = HWND(INVALID_HANDLE_VALUE.0);
    // SAFETY: `data` points at `file`, whose path is the live NUL-terminated `wide`; all outlive both WinVerifyTrust calls.
    let (status, signer) = unsafe {
        let status = WinVerifyTrust(hwnd, &mut action, (&raw mut data).cast());
        let signer = if status == 0 {
            let prov = WTHelperProvDataFromStateData(data.hWVTStateData);
            let sgnr = if prov.is_null() { std::ptr::null_mut() } else { WTHelperGetProvSignerFromChain(prov, 0, false, 0) };
            let cert = if sgnr.is_null() { std::ptr::null_mut() } else { WTHelperGetProvCertFromChain(sgnr, 0) };
            if cert.is_null() || (*cert).pCert.is_null() {
                None
            } else {
                cert_name((*cert).pCert)
            }
        } else {
            None
        };
        data.dwStateAction = WTD_STATEACTION_CLOSE;
        WinVerifyTrust(hwnd, &mut action, (&raw mut data).cast());
        (status, signer)
    };
    if status != 0 {
        return Err(format!("authenticode verification failed (0x{:08X})", status as u32));
    }
    match signer {
        Some(name) if name.eq_ignore_ascii_case(expected_signer) => Ok(()),
        Some(name) => Err(format!("unexpected signer \"{name}\", expected \"{expected_signer}\"")),
        None => Err("signer name unreadable".into()),
    }
}

#[cfg(windows)]
unsafe fn cert_name(cert: *const windows::Win32::Security::Cryptography::CERT_CONTEXT) -> Option<String> {
    use windows::Win32::Security::Cryptography::{CERT_NAME_SIMPLE_DISPLAY_TYPE, CertGetNameStringW};
    // SAFETY: queries simple display name length then writes into `name` buffer.
    let name = unsafe {
        let n = CertGetNameStringW(cert, CERT_NAME_SIMPLE_DISPLAY_TYPE, 0, None, None);
        let mut buf = vec![0u16; n.max(1) as usize];
        let written = CertGetNameStringW(cert, CERT_NAME_SIMPLE_DISPLAY_TYPE, 0, None, Some(&mut buf));
        buf.truncate(written.saturating_sub(1) as usize);
        buf
    };
    let s = String::from_utf16_lossy(&name);
    (!s.is_empty()).then_some(s)
}

#[cfg(not(windows))]
pub fn verify_authenticode(_path: &Path, _expected_signer: &str) -> Result<(), String> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    #[test]
    fn extracts_zip_in_parallel_and_rejects_traversal() {
        let mut buf = Cursor::new(Vec::new());
        {
            let mut zw = zip::ZipWriter::new(&mut buf);
            let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
            for i in 0..24 {
                zw.start_file(format!("dir{}/file{i}.bin", i % 4), opts).unwrap();
                let payload = vec![(i as u8).wrapping_mul(31); 32 * 1024];
                zw.write_all(&payload).unwrap();
            }
            zw.finish().unwrap();
        }
        let dir = std::env::temp_dir().join(format!("aerozine-extract-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let files = extract_zip_parallel(buf.get_ref(), &dir).unwrap();
        assert_eq!(files.len(), 24);
        assert_eq!(std::fs::read(dir.join("dir1/file1.bin")).unwrap().len(), 32 * 1024);
        let _ = std::fs::remove_dir_all(&dir);

        assert!(sanitize_entry("../evil.exe").is_none());
        assert!(sanitize_entry("/abs/evil.exe").is_none());
        assert_eq!(sanitize_entry("a\\b\\c.txt"), Some(PathBuf::from("a/b/c.txt")));
    }

    #[cfg(windows)]
    #[test]
    fn rejects_unsigned_binary() {
        let p = std::env::temp_dir().join(format!("aerozine-unsigned-{}.exe", std::process::id()));
        std::fs::write(&p, b"MZ fake binary").unwrap();
        assert!(verify_authenticode(&p, ROBLOX_SIGNER).is_err());
        let _ = std::fs::remove_file(&p);
    }
}
