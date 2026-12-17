pub mod cas;
pub mod download;
pub mod extract;
pub mod manifest;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::Instant;

use tokio::sync::Semaphore;

use self::manifest::{ClientVersionResponse, DEFAULT_SETUP_BASE, DEFAULT_VERSION_URL, Package};

#[derive(Debug, Clone)]
pub struct UpdateOptions {
    pub versions_dir: PathBuf,
    pub cas_dir: PathBuf,
    pub version_url: String,
    pub setup_base: String,
    pub turbo_skips: bool,
    pub verify_signature: bool,
    pub webview2_override: Option<bool>,
}

impl UpdateOptions {
    pub fn default_for(data_dir: &Path) -> Self {
        let versions_dir = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| data_dir.to_path_buf())
            .join("Roblox")
            .join("Versions");
        Self {
            versions_dir,
            cas_dir: data_dir.join("cas"),
            version_url: DEFAULT_VERSION_URL.to_owned(),
            setup_base: DEFAULT_SETUP_BASE.to_owned(),
            turbo_skips: true,
            verify_signature: true,
            webview2_override: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateStage {
    Checking,
    Downloading,
    Verifying,
    Done,
}

#[derive(Debug, Clone)]
pub struct UpdateProgress {
    pub stage: UpdateStage,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub packages_done: usize,
    pub packages_total: usize,
    pub cas_hits: usize,
}

#[derive(Debug, Clone)]
pub struct InstalledVersion {
    pub version: String,
    pub dir: PathBuf,
    pub exe: PathBuf,
    pub already_installed: bool,
    pub cas_hits: usize,
    pub downloaded_bytes: u64,
    pub elapsed_ms: u128,
}

#[cfg(windows)]
pub fn webview2_installed() -> bool {
    use windows::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
    use windows::core::HSTRING;

    const KEYS: [(HKEY, &str); 3] = [
        (HKEY_LOCAL_MACHINE, r"SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-E264-4394-89F3-8501958A8A48}"),
        (HKEY_LOCAL_MACHINE, r"SOFTWARE\Microsoft\EdgeUpdate\Clients\{F3017226-E264-4394-89F3-8501958A8A48}"),
        (HKEY_CURRENT_USER, r"Software\Microsoft\EdgeUpdate\Clients\{F3017226-E264-4394-89F3-8501958A8A48}"),
    ];
    for (root, sub) in KEYS {
        let mut size = 0u32;
        let sub_w = HSTRING::from(sub);
        let name_w = HSTRING::from("pv");
        // SAFETY: queries presence & size of the WebView2 `pv` REG_SZ value.
        let ok = unsafe { RegGetValueW(root, &sub_w, &name_w, RRF_RT_REG_SZ, None, None, Some(&mut size)) };
        if ok.is_ok() && size > 2 {
            let mut buf = vec![0u16; (size as usize).div_ceil(2)];
            // SAFETY: reads WebView2 `pv` string into `buf` of `size` bytes.
            if unsafe { RegGetValueW(root, &sub_w, &name_w, RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr().cast()), Some(&mut size)) }.is_ok() {
                let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                let ver = String::from_utf16_lossy(&buf[..end]);
                if !ver.is_empty() && ver != "0.0.0.0" {
                    return true;
                }
            }
        }
    }
    false
}

#[cfg(not(windows))]
pub fn webview2_installed() -> bool {
    true
}

fn shared_http_client() -> Result<reqwest::Client, String> {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    if let Some(c) = CLIENT.get() {
        return Ok(c.clone());
    }
    let c = download::build_http_client()?;
    Ok(CLIENT.get_or_init(|| c).clone())
}

fn next_temp_seq() -> u64 {
    static SEQ: AtomicU64 = AtomicU64::new(1);
    SEQ.fetch_add(1, Ordering::Relaxed)
}

fn install_lock() -> &'static tokio::sync::Mutex<()> {
    static LOCK: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
}

pub async fn fetch_live_version(version_url: &str) -> Result<String, String> {
    let client = shared_http_client()?;
    let resp = client.get(version_url).send().await.map_err(|e| format!("version fetch: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("version fetch HTTP {}", resp.status().as_u16()));
    }
    let parsed: ClientVersionResponse = resp.json().await.map_err(|e| format!("version parse: {e}"))?;
    if !manifest::is_version(&parsed.client_version_upload) {
        return Err(format!("unexpected version upload: {}", parsed.client_version_upload));
    }
    Ok(parsed.client_version_upload)
}

pub async fn ensure_latest(
    opts: &UpdateOptions,
    on_progress: impl Fn(UpdateProgress) + Send + Sync + 'static,
) -> Result<InstalledVersion, String> {
    on_progress(UpdateProgress {
        stage: UpdateStage::Checking,
        downloaded_bytes: 0,
        total_bytes: 0,
        packages_done: 0,
        packages_total: 0,
        cas_hits: 0,
    });
    let version = fetch_live_version(&opts.version_url).await?;
    install_version(opts, &version, on_progress).await
}

pub async fn install_version(
    opts: &UpdateOptions,
    version: &str,
    on_progress: impl Fn(UpdateProgress) + Send + Sync + 'static,
) -> Result<InstalledVersion, String> {
    let started = Instant::now();
    if !manifest::is_version(version) {
        return Err(format!("invalid version: {version}"));
    }
    let _install_guard = install_lock().lock().await;
    let final_dir = opts.versions_dir.join(version);
    let final_exe = final_dir.join("RobloxPlayerBeta.exe");
    if final_exe.is_file() {
        return Ok(InstalledVersion {
            version: version.to_owned(),
            dir: final_dir,
            exe: final_exe,
            already_installed: true,
            cas_hits: 0,
            downloaded_bytes: 0,
            elapsed_ms: started.elapsed().as_millis(),
        });
    }

    let client = shared_http_client()?;
    let base = if opts.setup_base.ends_with('/') {
        opts.setup_base.clone()
    } else {
        format!("{}/", opts.setup_base)
    };
    let manifest_url = format!("{base}{version}-rbxPkgManifest.txt");
    let manifest_text = client
        .get(&manifest_url)
        .send()
        .await
        .map_err(|e| format!("manifest fetch: {e}"))?
        .error_for_status()
        .map_err(|e| format!("manifest HTTP: {e}"))?
        .text()
        .await
        .map_err(|e| format!("manifest read: {e}"))?;

    let all_pkgs = manifest::parse_manifest(&manifest_text)?;
    let wv2 = opts.webview2_override.unwrap_or_else(webview2_installed);
    let pkgs: Vec<Package> = all_pkgs
        .into_iter()
        .filter(|p| !manifest::should_skip(&p.name, opts.turbo_skips, wv2))
        .collect();
    if pkgs.is_empty() {
        return Err("no packages selected for install".into());
    }

    std::fs::create_dir_all(&opts.versions_dir).map_err(|e| format!("create versions dir: {e}"))?;
    std::fs::create_dir_all(&opts.cas_dir).map_err(|e| format!("create cas dir: {e}"))?;

    let stage_dir = opts.versions_dir.join(format!(".staging-{version}-{}-{}", std::process::id(), next_temp_seq()));
    let _ = std::fs::remove_dir_all(&stage_dir);
    std::fs::create_dir_all(&stage_dir).map_err(|e| format!("create staging dir: {e}"))?;

    struct CleanOnDrop(PathBuf, bool);
    impl Drop for CleanOnDrop {
        fn drop(&mut self) {
            if self.1 {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
    }
    let mut guard = CleanOnDrop(stage_dir.clone(), true);

    let total_bytes: u64 = pkgs.iter().map(|p| p.packed_size).sum();
    let packages_total = pkgs.len();
    let downloaded = Arc::new(AtomicU64::new(0));
    let done = Arc::new(AtomicUsize::new(0));
    let cas_hits = Arc::new(AtomicUsize::new(0));
    let cb = Arc::new(on_progress);
    let sem = Arc::new(Semaphore::new(6));

    let mut handles = Vec::with_capacity(pkgs.len());
    let keep_md5s: HashSet<String> = pkgs.iter().map(|p| p.md5.clone()).collect();

    for pkg in pkgs {
        let is_zip = pkg.name.ends_with(".zip");
        let subdir = if is_zip {
            match manifest::dynamic_subdir(&pkg.name) {
                Some(s) => s,
                None => {
                    log::warn!("updater: unknown package {}, skipping", pkg.name);
                    continue;
                }
            }
        } else {
            String::new()
        };
        let permit_sem = sem.clone();
        let client = client.clone();
        let url = format!("{base}{version}-{}", pkg.name);
        let cas_dir = opts.cas_dir.clone();
        let stage = stage_dir.clone();
        let downloaded = downloaded.clone();
        let done = done.clone();
        let cas_hits = cas_hits.clone();
        let cb = cb.clone();

        handles.push(tokio::spawn(async move {
            let _permit = permit_sem.acquire_owned().await.map_err(|e| e.to_string())?;
            let existing = tokio::task::spawn_blocking({
                let cas_dir = cas_dir.clone();
                let md5 = pkg.md5.clone();
                move || cas::is_valid(&cas_dir, &md5)
            })
            .await
            .map_err(|e| e.to_string())?;

            let rec = match existing {
                Some(rec) => {
                    cas_hits.fetch_add(1, Ordering::Relaxed);
                    downloaded.fetch_add(pkg.packed_size, Ordering::Relaxed);
                    rec
                }
                None => {
                    let bytes = download::download_verified(&client, &url, &pkg.md5, pkg.packed_size, downloaded.clone()).await?;
                    let cas_dir2 = cas_dir.clone();
                    let md5 = pkg.md5.clone();
                    let name = pkg.name.clone();
                    tokio::task::spawn_blocking(move || -> Result<cas::CasRecord, String> {
                        let tmp = cas_dir2.join(format!(".tmp-{md5}-{}-{}", std::process::id(), next_temp_seq()));
                        let _ = std::fs::remove_dir_all(&tmp);
                        let files = if is_zip {
                            extract::extract_zip_parallel(&bytes, &tmp).map_err(|e| format!("extract {name}: {e}"))?
                        } else {
                            use md5::{Digest, Md5};
                            std::fs::create_dir_all(&tmp).map_err(|e| format!("mkdir {name}: {e}"))?;
                            std::fs::write(tmp.join(&name), &bytes).map_err(|e| format!("write {name}: {e}"))?;
                            let digest = format!("{:x}", Md5::digest(&bytes));
                            vec![(name.clone(), bytes.len() as u64, digest)]
                        };
                        cas::commit_stage(&cas_dir2, &md5, &tmp, files).map_err(|e| format!("cas commit {name}: {e}"))
                    })
                    .await
                    .map_err(|e| e.to_string())??
                }
            };

            let cas_dir3 = cas_dir.clone();
            let stage2 = stage.clone();
            let sub = subdir.clone();
            tokio::task::spawn_blocking(move || cas::materialize_entry(&cas_dir3, &rec, &stage2, &sub))
                .await
                .map_err(|e| e.to_string())?
                .map_err(|e| format!("materialize {}: {e}", pkg.name))?;

            let d = done.fetch_add(1, Ordering::Relaxed) + 1;
            cb(UpdateProgress {
                stage: UpdateStage::Downloading,
                downloaded_bytes: downloaded.load(Ordering::Relaxed).min(total_bytes),
                total_bytes,
                packages_done: d,
                packages_total,
                cas_hits: cas_hits.load(Ordering::Relaxed),
            });
            Ok::<(), String>(())
        }));
    }

    let mut iter = handles.into_iter();
    while let Some(h) = iter.next() {
        let res = h.await.map_err(|e| format!("package task panicked: {e}"));
        match res {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                for rest in iter {
                    rest.abort();
                }
                return Err(e);
            }
            Err(e) => {
                for rest in iter {
                    rest.abort();
                }
                return Err(e);
            }
        }
    }

    extract::write_app_settings(&stage_dir).map_err(|e| format!("AppSettings.xml: {e}"))?;
    let staged_exe = stage_dir.join("RobloxPlayerBeta.exe");
    if !staged_exe.is_file() {
        return Err("staged install is missing RobloxPlayerBeta.exe".into());
    }

    cb(UpdateProgress {
        stage: UpdateStage::Verifying,
        downloaded_bytes: total_bytes,
        total_bytes,
        packages_done: packages_total,
        packages_total,
        cas_hits: cas_hits.load(Ordering::Relaxed),
    });
    if opts.verify_signature {
        let check_exe = staged_exe.clone();
        tokio::task::spawn_blocking(move || extract::verify_authenticode(&check_exe, extract::ROBLOX_SIGNER))
            .await
            .map_err(|e| e.to_string())??;
    }

    match std::fs::rename(&stage_dir, &final_dir) {
        Ok(()) => guard.1 = false,
        Err(e) if final_exe.is_file() => {
            log::debug!("updater: concurrent install already placed {version}: {e}");
        }
        Err(e) => return Err(format!("atomic swap to {}: {e}", final_dir.display())),
    }

    let keep_vers = HashSet::from([version.to_owned()]);
    let versions_dir_prune = opts.versions_dir.clone();
    let cas_dir_prune = opts.cas_dir.clone();
    let _ = tokio::task::spawn_blocking(move || {
        let _ = cas::prune_old_versions(&versions_dir_prune, &keep_vers);
        let _ = cas::prune_cas(&cas_dir_prune, &keep_md5s);
    })
    .await;

    cb(UpdateProgress {
        stage: UpdateStage::Done,
        downloaded_bytes: total_bytes,
        total_bytes,
        packages_done: packages_total,
        packages_total,
        cas_hits: cas_hits.load(Ordering::Relaxed),
    });

    Ok(InstalledVersion {
        version: version.to_owned(),
        dir: final_dir,
        exe: final_exe,
        already_installed: false,
        cas_hits: cas_hits.load(Ordering::Relaxed),
        downloaded_bytes: downloaded.load(Ordering::Relaxed),
        elapsed_ms: started.elapsed().as_millis(),
    })
}

#[cfg(windows)]
pub fn update_roblox_env_registry(version: &str, exe: &Path) {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RegSetKeyValueW};
    use windows::core::HSTRING;

    const KEY: &str = r"Software\ROBLOX Corporation\Environments\roblox-player";
    let set = |name: &str, val: &str| {
        let key = HSTRING::from(KEY);
        let name = HSTRING::from(name);
        let data: Vec<u16> = val.encode_utf16().chain([0]).collect();
        // SAFETY: writes REG_SZ into HKCU with live NUL-terminated UTF-16 buffers.
        let _ = unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, &key, &name, REG_SZ.0, Some(data.as_ptr().cast()), (data.len() * 2) as u32) };
    };
    set("version", version);
    set("clientExe", &exe.display().to_string());
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::io::{Cursor, Write};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use zip::write::SimpleFileOptions;

    fn make_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut cur = Cursor::new(Vec::new());
        {
            let mut zw = zip::ZipWriter::new(&mut cur);
            let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
            for (name, data) in entries {
                zw.start_file(*name, opts).unwrap();
                zw.write_all(data).unwrap();
            }
            zw.finish().unwrap();
        }
        cur.into_inner()
    }

    async fn spawn_mock_cdn(
        routes: HashMap<String, Vec<u8>>,
        supports_range: bool,
        fail_429_once: bool,
    ) -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let routes = Arc::new(routes);
        let did_429 = Arc::new(AtomicUsize::new(0));
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else { break };
                let routes = routes.clone();
                let did_429 = did_429.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    let Ok(n) = sock.read(&mut buf).await else { return };
                    if n == 0 {
                        return;
                    }
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let mut lines = req.lines();
                    let first = lines.next().unwrap_or_default();
                    let parts: Vec<&str> = first.split_whitespace().collect();
                    if parts.len() < 2 {
                        return;
                    }
                    let (method, path) = (parts[0], parts[1]);
                    let range = lines.find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        k.eq_ignore_ascii_case("range").then(|| v.trim().to_owned())
                    });
                    if fail_429_once && method == "GET" && path.ends_with(".zip") && did_429.fetch_add(1, Ordering::Relaxed) == 0 {
                        let _ = sock.write_all(b"HTTP/1.1 429 Too Many Requests\r\nRetry-After: 1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
                        return;
                    }
                    let Some(body) = routes.get(path) else {
                        let _ = sock.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
                        return;
                    };
                    let ar = if supports_range { "Accept-Ranges: bytes\r\n" } else { "" };
                    if method == "HEAD" {
                        let hdr = format!("HTTP/1.1 200 OK\r\n{ar}Content-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                        let _ = sock.write_all(hdr.as_bytes()).await;
                        return;
                    }
                    if supports_range
                        && let Some(r) = range.and_then(|r| r.strip_prefix("bytes=").map(str::to_owned))
                        && let Some((s, e)) = r.split_once('-')
                        && let (Ok(s), Ok(e)) = (s.parse::<usize>(), e.parse::<usize>())
                        && e < body.len()
                        && s <= e
                    {
                        let slice = &body[s..=e];
                        let hdr = format!(
                            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {s}-{e}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len(),
                            slice.len()
                        );
                        let _ = sock.write_all(hdr.as_bytes()).await;
                        let _ = sock.write_all(slice).await;
                        return;
                    }
                    let hdr = format!("HTTP/1.1 200 OK\r\n{ar}Content-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                    let _ = sock.write_all(hdr.as_bytes()).await;
                    let _ = sock.write_all(body).await;
                });
            }
        });
        (format!("http://{addr}/"), handle)
    }

    #[tokio::test]
    async fn e6_e8_e9_end_to_end_install_cas_reuse_and_corrupt_abort() {
        let app_zip = make_zip(&[("RobloxPlayerBeta.exe", b"MZ-test-binary"), ("RobloxPlayerBeta.dll", b"dll-data")]);
        let shaders_zip = make_zip(&[("shaders_d3d11.pack", b"shader-pack-data")]);
        let wv2_zip = make_zip(&[("MicrosoftEdgeWebview2Setup.exe", b"wv2-setup")]);

        let ver1 = "version-1111111111111111";
        let ver2 = "version-2222222222222222";
        let m1 = format!(
            "v0\nRobloxApp.zip\n{}\n{}\n100\nshaders.zip\n{}\n{}\n100\nWebView2RuntimeInstaller.zip\n{}\n{}\n100\nRobloxPlayerInstaller.exe\n{}\n10\n10\n",
            download::md5_hex(&app_zip),
            app_zip.len(),
            download::md5_hex(&shaders_zip),
            shaders_zip.len(),
            download::md5_hex(&wv2_zip),
            wv2_zip.len(),
            "00000000000000000000000000000000"
        );
        let app_zip2 = make_zip(&[("RobloxPlayerBeta.exe", b"MZ-test-binary-v2")]);
        let m2 = format!(
            "v0\nRobloxApp.zip\n{}\n{}\n100\nshaders.zip\n{}\n{}\n100\n",
            download::md5_hex(&app_zip2),
            app_zip2.len(),
            download::md5_hex(&shaders_zip),
            shaders_zip.len()
        );

        let mut routes = HashMap::new();
        routes.insert(format!("/{ver1}-rbxPkgManifest.txt"), m1.into_bytes());
        routes.insert(format!("/{ver1}-RobloxApp.zip"), app_zip);
        routes.insert(format!("/{ver1}-shaders.zip"), shaders_zip.clone());
        routes.insert(format!("/{ver1}-WebView2RuntimeInstaller.zip"), wv2_zip);
        routes.insert(format!("/{ver2}-rbxPkgManifest.txt"), m2.into_bytes());
        routes.insert(format!("/{ver2}-RobloxApp.zip"), app_zip2);
        routes.insert(format!("/{ver2}-shaders.zip"), shaders_zip);

        let (base, server) = spawn_mock_cdn(routes, true, true).await;
        let root = std::env::temp_dir().join(format!("aerozine-updater-e2e-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);

        let mut opts = UpdateOptions {
            versions_dir: root.join("Versions"),
            cas_dir: root.join("cas"),
            version_url: String::new(),
            setup_base: base.clone(),
            turbo_skips: true,
            verify_signature: false,
            webview2_override: Some(true),
        };
        let r1 = install_version(&opts, ver1, |_| {}).await.unwrap();
        assert!(r1.exe.is_file());
        assert!(r1.dir.join("AppSettings.xml").is_file());
        assert!(r1.dir.join("shaders/shaders_d3d11.pack").is_file());
        assert!(!r1.dir.join("WebView2RuntimeInstaller").exists(), "E9: skipped when WebView2 present");

        let r2 = install_version(&opts, ver2, |_| {}).await.unwrap();
        assert_eq!(r2.cas_hits, 1, "shaders.zip must hit CAS hardlink cache on version-2");
        assert!(r2.dir.join("shaders/shaders_d3d11.pack").is_file());

        opts.webview2_override = Some(false);
        let ver3 = "version-3333333333333333";
        let _ = std::fs::remove_dir_all(&r1.dir);
        let r1_wv2 = install_version(&opts, ver1, |_| {}).await.unwrap();
        assert!(r1_wv2.dir.join("WebView2RuntimeInstaller/MicrosoftEdgeWebview2Setup.exe").is_file(), "E9: installed when WebView2 absent");

        let corrupt_routes = HashMap::from([
            (format!("/{ver3}-rbxPkgManifest.txt"), b"v0\nRobloxApp.zip\nffffffffffffffffffffffffffffffff\n10\n10\n".to_vec()),
            (format!("/{ver3}-RobloxApp.zip"), b"corrupt-bytes".to_vec()),
        ]);
        let (bad_base, bad_server) = spawn_mock_cdn(corrupt_routes, false, false).await;
        opts.setup_base = bad_base;
        assert!(install_version(&opts, ver3, |_| {}).await.is_err());
        assert!(!opts.versions_dir.join(ver3).exists(), "failed install must not leave partial dir");
        assert!(r2.exe.is_file(), "existing working install remains intact");

        server.abort();
        bad_server.abort();
        let _ = std::fs::remove_dir_all(&root);
    }
}
