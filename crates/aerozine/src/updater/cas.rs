use std::collections::HashSet;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use md5::{Digest, Md5};
use serde::{Deserialize, Serialize};

const MARKER: &str = ".aerozine-cas.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CasRecord {
    pub md5: String,
    pub files: Vec<(String, u64, String)>,
}

pub fn entry_dir(cas_dir: &Path, md5: &str) -> PathBuf {
    cas_dir.join(md5)
}

fn sanitize_rel_path(rel: &str) -> Option<PathBuf> {
    if rel.is_empty() || rel.contains(':') || rel.contains('\0') {
        return None;
    }
    let normalized = rel.replace('\\', "/");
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

fn file_md5_hex(path: &Path) -> std::io::Result<String> {
    let mut f = std::fs::File::open(path)?;
    let mut hasher = Md5::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

pub fn is_valid(cas_dir: &Path, md5: &str) -> Option<CasRecord> {
    if !super::manifest::is_md5(md5) {
        return None;
    }
    let dir = entry_dir(cas_dir, md5);
    if !dir.exists() {
        return None;
    }
    let Ok(raw) = std::fs::read(dir.join(MARKER)) else {
        evict(cas_dir, md5);
        return None;
    };
    let Ok(rec) = serde_json::from_slice::<CasRecord>(&raw) else {
        evict(cas_dir, md5);
        return None;
    };
    if rec.md5 != md5 {
        evict(cas_dir, md5);
        return None;
    }
    for (rel, expected_len, expected_md5) in &rec.files {
        let Some(safe) = sanitize_rel_path(rel) else {
            evict(cas_dir, md5);
            return None;
        };
        let p = dir.join(safe);
        let Ok(meta) = std::fs::metadata(&p) else {
            evict(cas_dir, md5);
            return None;
        };
        if !meta.is_file() || meta.len() != *expected_len {
            evict(cas_dir, md5);
            return None;
        }
        let Ok(actual_md5) = file_md5_hex(&p) else {
            evict(cas_dir, md5);
            return None;
        };
        if !actual_md5.eq_ignore_ascii_case(expected_md5) {
            evict(cas_dir, md5);
            return None;
        }
    }
    Some(rec)
}

pub fn evict(cas_dir: &Path, md5: &str) {
    if super::manifest::is_md5(md5) {
        let _ = std::fs::remove_dir_all(entry_dir(cas_dir, md5));
    }
}

pub fn commit_stage(
    cas_dir: &Path,
    md5: &str,
    stage_dir: &Path,
    files: Vec<(String, u64, String)>,
) -> std::io::Result<CasRecord> {
    if !super::manifest::is_md5(md5) {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid CAS md5"));
    }
    let rec = CasRecord { md5: md5.to_owned(), files };
    let json = serde_json::to_vec(&rec).map_err(std::io::Error::other)?;
    std::fs::write(stage_dir.join(MARKER), json)?;
    let final_dir = entry_dir(cas_dir, md5);
    if final_dir.exists() {
        if let Some(existing) = is_valid(cas_dir, md5) {
            let _ = std::fs::remove_dir_all(stage_dir);
            return Ok(existing);
        }
        let _ = std::fs::remove_dir_all(&final_dir);
    }
    if let Some(parent) = final_dir.parent() {
        std::fs::create_dir_all(parent)?;
    }
    match std::fs::rename(stage_dir, &final_dir) {
        Ok(()) => Ok(rec),
        Err(e) if final_dir.exists() => {
            if let Some(existing) = is_valid(cas_dir, md5) {
                let _ = std::fs::remove_dir_all(stage_dir);
                log::debug!("updater cas: concurrent commit won for {md5}: {e}");
                Ok(existing)
            } else {
                Err(e)
            }
        }
        Err(e) => Err(e),
    }
}

pub fn link_or_copy_file(src: &Path, dst: &Path) -> std::io::Result<()> {
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if dst.exists() {
        let _ = std::fs::remove_file(dst);
    }
    match hard_link_impl(src, dst) {
        Ok(()) => Ok(()),
        Err(_) => {
            std::fs::copy(src, dst)?;
            Ok(())
        }
    }
}

#[cfg(windows)]
fn hard_link_impl(src: &Path, dst: &Path) -> std::io::Result<()> {
    use windows::Win32::Storage::FileSystem::CreateHardLinkW;
    use windows::core::HSTRING;
    let dst_w = HSTRING::from(dst.as_os_str());
    let src_w = HSTRING::from(src.as_os_str());
    // SAFETY: both HSTRINGs are valid NUL-terminated UTF-16 paths alive across the Win32 call.
    unsafe { CreateHardLinkW(&dst_w, &src_w, None) }.map_err(|e| std::io::Error::from_raw_os_error(e.code().0))
}

#[cfg(not(windows))]
fn hard_link_impl(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::hard_link(src, dst)
}

pub fn materialize_entry(cas_dir: &Path, rec: &CasRecord, target_root: &Path, subdir: &str) -> std::io::Result<usize> {
    if !super::manifest::is_md5(&rec.md5) {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid CAS md5"));
    }
    let src_root = entry_dir(cas_dir, &rec.md5);
    let dest_base = if subdir.is_empty() {
        target_root.to_path_buf()
    } else {
        let safe_sub = sanitize_rel_path(subdir)
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, format!("unsafe subdir: {subdir}")))?;
        target_root.join(safe_sub)
    };
    std::fs::create_dir_all(&dest_base)?;
    let mut safe_files = Vec::with_capacity(rec.files.len());
    let mut dirs = HashSet::new();
    for (rel, _, _) in &rec.files {
        let safe_rel = sanitize_rel_path(rel)
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, format!("unsafe CAS rel path: {rel}")))?;
        let dst = dest_base.join(&safe_rel);
        if let Some(p) = dst.parent()
            && dirs.insert(p.to_path_buf())
        {
            std::fs::create_dir_all(p)?;
        }
        safe_files.push(safe_rel);
    }
    for safe_rel in &safe_files {
        let src = src_root.join(safe_rel);
        let dst = dest_base.join(safe_rel);
        if dst.exists() {
            let _ = std::fs::remove_file(&dst);
        }
        if hard_link_impl(&src, &dst).is_err() {
            std::fs::copy(&src, &dst)?;
        }
    }
    Ok(safe_files.len())
}

pub fn prune_old_versions(versions_dir: &Path, keep: &HashSet<String>) -> usize {
    let Ok(entries) = std::fs::read_dir(versions_dir) else {
        return 0;
    };
    let mut candidates: Vec<(std::time::SystemTime, String, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if !super::manifest::is_version(&name) || keep.contains(&name) {
            continue;
        }
        let mtime = entry.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
        candidates.push((mtime, name, path));
    }
    candidates.sort_unstable_by_key(|(t, _, _)| std::cmp::Reverse(*t));
    let mut removed = 0;
    for (_, name, path) in candidates.into_iter().skip(2) {
        let exe = path.join("RobloxPlayerBeta.exe");
        if exe.is_file() && is_file_in_use(&exe) {
            log::debug!("updater: keeping in-use version {name}");
            continue;
        }
        if std::fs::remove_dir_all(&path).is_ok() {
            removed += 1;
        }
    }
    removed
}

fn is_file_in_use(path: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new().read(true).write(true).share_mode(0).open(path).is_err()
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        false
    }
}

pub fn prune_cas(cas_dir: &Path, keep_md5s: &HashSet<String>) -> usize {
    let Ok(entries) = std::fs::read_dir(cas_dir) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if !super::manifest::is_md5(&name) || keep_md5s.contains(&name) {
            continue;
        }
        if path.is_dir() && std::fs::remove_dir_all(&path).is_ok() {
            removed += 1;
        }
    }
    removed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hardlinks_and_evicts_tampered_cas_entries() {
        let root = std::env::temp_dir().join(format!("aerozine-cas-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let cas = root.join("cas");
        let stage = cas.join(".stage-a");
        std::fs::create_dir_all(&stage).unwrap();
        let body = b"hello world";
        let body_md5 = format!("{:x}", Md5::digest(body));
        std::fs::write(stage.join("hello.txt"), body).unwrap();
        let md5 = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let rec = commit_stage(&cas, md5, &stage, vec![("hello.txt".into(), 11, body_md5.clone())]).unwrap();
        assert!(is_valid(&cas, md5).is_some());

        let dest = root.join("out");
        let count = materialize_entry(&cas, &rec, &dest, "content/sub").unwrap();
        assert_eq!(count, 1);
        assert_eq!(std::fs::read(dest.join("content/sub/hello.txt")).unwrap(), body);

        // Same-size in-place tamper must be detected and evicted (E8).
        std::fs::write(entry_dir(&cas, md5).join("hello.txt"), b"hello Xorld").unwrap();
        assert!(is_valid(&cas, md5).is_none(), "same-size tamper must evict CAS entry");
        assert!(!entry_dir(&cas, md5).exists());

        // Corrupt marker must be evicted and overwritten cleanly by commit_stage.
        std::fs::create_dir_all(entry_dir(&cas, md5)).unwrap();
        std::fs::write(entry_dir(&cas, md5).join(MARKER), b"{broken json").unwrap();
        assert!(is_valid(&cas, md5).is_none());
        assert!(!entry_dir(&cas, md5).exists());

        let stage2 = cas.join(".stage-b");
        std::fs::create_dir_all(&stage2).unwrap();
        std::fs::write(stage2.join("hello.txt"), body).unwrap();
        let _ = commit_stage(&cas, md5, &stage2, vec![("hello.txt".into(), 11, body_md5)]).unwrap();
        assert!(is_valid(&cas, md5).is_some());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn prune_skips_locked_old_version() {
        let root = std::env::temp_dir().join(format!("aerozine-prune-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let v_keep = root.join("version-0000000000000001");
        let v_prev1 = root.join("version-0000000000000002");
        let v_prev2 = root.join("version-0000000000000003");
        let v_locked = root.join("version-0000000000000004");
        let v_free = root.join("version-0000000000000005");
        for d in [&v_keep, &v_prev1, &v_prev2, &v_locked, &v_free] {
            std::fs::create_dir_all(d).unwrap();
            std::fs::write(d.join("RobloxPlayerBeta.exe"), b"MZ").unwrap();
        }
        #[cfg(windows)]
        let _lock = {
            use std::os::windows::fs::OpenOptionsExt;
            std::fs::OpenOptions::new().read(true).share_mode(1).open(v_locked.join("RobloxPlayerBeta.exe")).unwrap()
        };
        let keep = HashSet::from(["version-0000000000000001".to_owned()]);
        let _ = prune_old_versions(&root, &keep);
        assert!(v_keep.exists());
        #[cfg(windows)]
        assert!(v_locked.exists(), "locked running version must not be deleted");
        #[cfg(windows)]
        drop(_lock);
        let _ = std::fs::remove_dir_all(&root);
    }
}
