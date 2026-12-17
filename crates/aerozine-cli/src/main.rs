#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod defender;
mod pe;
mod pipe;
mod protocol;
mod tray;

#[cfg(windows)]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

use std::path::{Path, PathBuf};
use std::process::ExitCode;
#[cfg(windows)]
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};
#[cfg(windows)]
use std::time::Instant;

use aerozine::model::{Failure, LaunchEvent};
use aerozine::turbo::{AerozineConfig, TurboConfig, default_data_dir, load_config, save_config};
use aerozine::updater::UpdateOptions;
use aerozine::uri::LaunchUri;
use aerozine::{Brand, Follow, Found};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let data_dir = default_data_dir();

    if args.is_empty() {
        return run_daemon(&data_dir);
    }

    let first = args[0].as_str();
    match first {
        "--daemon" => run_daemon(&data_dir),
        "--register" => run_register(&data_dir),
        "--unregister" => run_unregister(&data_dir),
        "--turbo-mode" => set_turbo_mode(&data_dir, true),
        "--safe-mode" => set_turbo_mode(&data_dir, false),
        "--update" => run_update(&data_dir),
        "--quit" => run_quit(&data_dir),
        "--add-defender-exclusion" => run_defender(&data_dir),
        "--bench" => run_bench(&data_dir, &args[1..]),
        "--cold" => match args.get(1) {
            Some(uri) => handle_uri(&data_dir, uri, true),
            None => ExitCode::from(2),
        },
        other => handle_uri(&data_dir, other, false),
    }
}

fn handle_uri(data_dir: &Path, raw: &str, force_cold: bool) -> ExitCode {
    let Some(classified) = aerozine::uri::classify(raw) else {
        return ExitCode::from(2);
    };
    let uri = match classified {
        LaunchUri::Player(u) | LaunchUri::DeepLink(u) => u,
    };

    #[cfg(not(windows))]
    let _ = force_cold;
    #[cfg(windows)]
    if !force_cold
        && let Ok(exe) = std::env::current_exe()
    {
        let pname = pipe::pipe_name(data_dir, &exe);
        if pipe::send_command(&pname, &pipe::Command::Launch(uri.to_owned()), &exe) == pipe::Sent::Delivered {
            return ExitCode::SUCCESS;
        }
    }

    let cfg = load_config(data_dir);
    launch_cold(data_dir, &cfg, uri)
}

fn launch_cold(data_dir: &Path, cfg: &AerozineConfig, uri: &str) -> ExitCode {
    let clicked = aerozine::now_ms();
    let since = SystemTime::now();
    let Some(roblox_exe) = aerozine::spawn::find_roblox_exe(cfg.live_version.as_deref()) else {
        let card = aerozine::show(cfg.look.clone(), Brand::aerozine());
        let _ = card.send(LaunchEvent::Clicked(clicked));
        let _ = card.send(LaunchEvent::Failed(Failure::NotInstalled));
        std::thread::sleep(Duration::from_secs(11));
        return ExitCode::from(1);
    };

    let spawned = match aerozine::spawn::launch(&roblox_exe, uri, &[], &cfg.turbo, false) {
        Ok(s) => s,
        Err(why) => {
            let card = aerozine::show(cfg.look.clone(), Brand::aerozine());
            let _ = card.send(LaunchEvent::Clicked(clicked));
            let _ = card.send(LaunchEvent::Failed(Failure::Blocked(why)));
            std::thread::sleep(Duration::from_secs(11));
            return ExitCode::from(1);
        }
    };

    show_and_follow_blocking(data_dir, cfg, uri, spawned.pid, spawned.start_time, clicked, since);
    ExitCode::SUCCESS
}

fn show_and_follow_blocking(
    data_dir: &Path,
    cfg: &AerozineConfig,
    uri: &str,
    pid: u32,
    start_time: u64,
    clicked: i64,
    since: SystemTime,
) {
    let card = aerozine::show(cfg.look.clone(), Brand::aerozine());
    let _ = card.send(LaunchEvent::Clicked(clicked));
    let (place_id, server) = aerozine::uri::place_and_server(uri);
    let _ = card.send(LaunchEvent::Server(server));
    let _ = card.send(LaunchEvent::Spawned { at_ms: aerozine::now_ms(), pid });

    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().ok();
    if let (Some(place), Some(rt)) = (place_id, &rt) {
        let dir = data_dir.to_path_buf();
        let tx = card.clone();
        rt.spawn(async move {
            fetch_game_into(&dir, place, tx).await;
        });
    }

    let Some(logs) = logs_dir() else {
        let _ = card.send(LaunchEvent::Dismiss);
        return;
    };
    let Some(btid) = aerozine::uri::browser_tracker_id(uri) else {
        std::thread::sleep(Duration::from_secs(4));
        let _ = card.send(LaunchEvent::Dismiss);
        return;
    };

    let f = Follow { logs, browser_tracker_id: btid, since, via_bootstrapper: false, place_known: place_id.is_some() };
    let dir_cb = data_dir.to_path_buf();
    let rt_handle = rt.as_ref().map(tokio::runtime::Runtime::handle).cloned();
    let card_cb = card.clone();
    aerozine::follow(&f, &card, move || process_exited(pid, start_time), move |found| {
        let Some(handle) = &rt_handle else { return };
        let dir = dir_cb.clone();
        let tx = card_cb.clone();
        match found {
            Found::Place(place) => {
                handle.spawn(async move {
                    fetch_game_into(&dir, place, tx).await;
                });
            }
            Found::Datacenter { id, server } => {
                handle.spawn(async move {
                    let r = aerozine::region::name(&dir, id, server, aerozine::now_ms()).await;
                    let _ = tx.send(LaunchEvent::Region(r));
                });
            }
        }
    });
    std::thread::sleep(Duration::from_millis(1800));
}

async fn fetch_game_into(data_dir: &Path, place_id: i64, tx: aerozine::Events) {
    let cached = aerozine::game::cached(data_dir, place_id, aerozine::now_ms());
    let (had, fresh) = (cached.is_some(), cached.as_ref().is_some_and(|(_, f)| *f));
    if let Some((g, _)) = cached {
        let _ = tx.send(LaunchEvent::Game(g));
    }
    if fresh {
        return;
    }
    match aerozine::game::fetch(data_dir, place_id).await {
        Some(g) => {
            let _ = tx.send(LaunchEvent::Game(g));
        }
        None if !had => {
            let _ = tx.send(LaunchEvent::GameFailed(place_id));
        }
        None => {}
    }
}

#[cfg(windows)]
fn run_daemon(data_dir: &Path) -> ExitCode {
    let Ok(exe) = std::env::current_exe() else { return ExitCode::from(1) };
    let pname = pipe::pipe_name(data_dir, &exe);
    let rt = match tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build() {
        Ok(rt) => rt,
        Err(_) => return ExitCode::from(1),
    };
    let first = match rt.block_on(async { pipe::listen(&pname, true) }) {
        Ok(srv) => srv,
        Err(_) => return ExitCode::SUCCESS,
    };

    aerozine::warm();
    let cfg = Arc::new(Mutex::new(load_config(data_dir)));
    let tray_handle_slot: Arc<Mutex<Option<tray::TrayHandle>>> = Arc::new(Mutex::new(None));

    let rt_handle = rt.handle().clone();
    let data_dir_pipe = data_dir.to_path_buf();
    let cfg_pipe = cfg.clone();
    let tray_quit = tray_handle_slot.clone();

    rt.spawn(pipe::serve_loop(
        pname,
        first,
        Arc::new(move |cmd| match cmd {
            pipe::Command::Ping => {}
            pipe::Command::Quit => {
                if let Some(h) = tray_quit.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
                    h.quit();
                }
            }
            pipe::Command::Launch(uri) => {
                let dir = data_dir_pipe.clone();
                let cfg_snap = {
                    let fresh = load_config(&dir);
                    let mut guard = cfg_pipe.lock().unwrap_or_else(|e| e.into_inner());
                    *guard = fresh.clone();
                    fresh
                };
                let handle = rt_handle.clone();
                std::thread::spawn(move || {
                    launch_from_daemon(&dir, &cfg_snap, &uri, &handle);
                });
            }
        }),
    ));

    let data_bg = data_dir.to_path_buf();
    let exe_bg = exe.clone();
    let cfg_bg = cfg.clone();
    rt.spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(15 * 60));
        loop {
            interval.tick().await;
            let snap = {
                let fresh = load_config(&data_bg);
                let mut guard = cfg_bg.lock().unwrap_or_else(|e| e.into_inner());
                *guard = fresh.clone();
                fresh
            };
            if snap.protocol_hold {
                let _ = protocol::reclaim_if_stolen(&exe_bg, true);
            }
            if snap.turbo.effective_turbo_updater() {
                let opts = UpdateOptions::default_for(&data_bg);
                if let Ok(res) = aerozine::updater::ensure_latest(&opts, |_| {}).await {
                    aerozine::updater::update_roblox_env_registry(&res.version, &res.exe);
                    let mut guard = cfg_bg.lock().unwrap_or_else(|e| e.into_inner());
                    guard.live_version = Some(res.version);
                    guard.live_checked_at = Some((aerozine::now_ms() / 1000) as u64);
                    let _ = save_config(&data_bg, &guard);
                }
            }
        }
    });

    let update_dir = data_dir.to_path_buf();
    let update_cfg = cfg.clone();
    let update_rt = rt.handle().clone();
    let on_update_now = Arc::new(move || {
        let dir = update_dir.clone();
        let cfg = update_cfg.clone();
        update_rt.spawn(async move {
            let turbo_skips = cfg.lock().unwrap_or_else(|e| e.into_inner()).turbo.effective_turbo_updater();
            let mut opts = UpdateOptions::default_for(&dir);
            opts.turbo_skips = turbo_skips;
            if let Ok(res) = aerozine::updater::ensure_latest(&opts, |_| {}).await {
                aerozine::updater::update_roblox_env_registry(&res.version, &res.exe);
                let mut guard = cfg.lock().unwrap_or_else(|e| e.into_inner());
                guard.live_version = Some(res.version);
                guard.live_checked_at = Some((aerozine::now_ms() / 1000) as u64);
                let _ = save_config(&dir, &guard);
            }
        });
    });

    tray::run_tray(
        tray::TrayState { data_dir: data_dir.to_path_buf(), exe, cfg, on_update_now },
        |handle| {
            *tray_handle_slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(handle);
        },
    );
    rt.shutdown_background();
    ExitCode::SUCCESS
}

#[cfg(not(windows))]
fn run_daemon(_data_dir: &Path) -> ExitCode {
    ExitCode::SUCCESS
}

#[cfg(windows)]
fn launch_from_daemon(data_dir: &Path, cfg: &AerozineConfig, uri: &str, rt: &tokio::runtime::Handle) {
    let clicked = aerozine::now_ms();
    let since = SystemTime::now();
    let card = aerozine::show(cfg.look.clone(), Brand::aerozine());
    let _ = card.send(LaunchEvent::Clicked(clicked));
    let (place_id, server) = aerozine::uri::place_and_server(uri);
    let _ = card.send(LaunchEvent::Server(server));

    let Some(roblox_exe) = aerozine::spawn::find_roblox_exe(cfg.live_version.as_deref()) else {
        let _ = card.send(LaunchEvent::Failed(Failure::NotInstalled));
        return;
    };

    let spawned = match aerozine::spawn::launch(&roblox_exe, uri, &[], &cfg.turbo, false) {
        Ok(s) => s,
        Err(why) => {
            let _ = card.send(LaunchEvent::Failed(Failure::Blocked(why)));
            return;
        }
    };
    let _ = card.send(LaunchEvent::Spawned { at_ms: aerozine::now_ms(), pid: spawned.pid });

    if let Some(place) = place_id {
        let dir = data_dir.to_path_buf();
        let tx = card.clone();
        rt.spawn(async move {
            fetch_game_into(&dir, place, tx).await;
        });
    }

    let Some(logs) = logs_dir() else {
        let _ = card.send(LaunchEvent::Dismiss);
        return;
    };
    let Some(btid) = aerozine::uri::browser_tracker_id(uri) else {
        let deadline = Instant::now() + Duration::from_secs(4);
        while Instant::now() < deadline && !process_exited(spawned.pid, spawned.start_time) {
            std::thread::sleep(Duration::from_millis(100));
        }
        return;
    };
    let f = Follow { logs, browser_tracker_id: btid, since, via_bootstrapper: false, place_known: place_id.is_some() };
    let dir_cb = data_dir.to_path_buf();
    let rt_cb = rt.clone();
    let card_cb = card.clone();
    aerozine::follow(&f, &card, move || process_exited(spawned.pid, spawned.start_time), move |found| {
        let dir = dir_cb.clone();
        let tx = card_cb.clone();
        match found {
            Found::Place(place) => {
                rt_cb.spawn(async move {
                    fetch_game_into(&dir, place, tx).await;
                });
            }
            Found::Datacenter { id, server } => {
                rt_cb.spawn(async move {
                    let r = aerozine::region::name(&dir, id, server, aerozine::now_ms()).await;
                    let _ = tx.send(LaunchEvent::Region(r));
                });
            }
        }
    });
}

fn run_register(data_dir: &Path) -> ExitCode {
    #[cfg(windows)]
    {
        let Ok(exe) = std::env::current_exe() else { return ExitCode::from(1) };
        if protocol::register(&exe).is_err() {
            return ExitCode::from(1);
        }
        let mut cfg = load_config(data_dir);
        cfg.protocol_hold = true;
        let _ = save_config(data_dir, &cfg);
    }
    let _ = data_dir;
    ExitCode::SUCCESS
}

fn run_unregister(data_dir: &Path) -> ExitCode {
    #[cfg(windows)]
    {
        if protocol::unregister().is_err() {
            return ExitCode::from(1);
        }
        let mut cfg = load_config(data_dir);
        cfg.protocol_hold = false;
        let _ = save_config(data_dir, &cfg);
    }
    let _ = data_dir;
    ExitCode::SUCCESS
}

fn set_turbo_mode(data_dir: &Path, turbo: bool) -> ExitCode {
    let mut cfg = load_config(data_dir);
    cfg.turbo = if turbo { TurboConfig::turbo() } else { TurboConfig::safe() };
    if save_config(data_dir, &cfg).is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

fn run_update(data_dir: &Path) -> ExitCode {
    let cfg = load_config(data_dir);
    let Ok(rt) = tokio::runtime::Builder::new_multi_thread().worker_threads(4).enable_all().build() else {
        return ExitCode::from(1);
    };
    let mut opts = UpdateOptions::default_for(data_dir);
    opts.turbo_skips = cfg.turbo.effective_turbo_updater();
    match rt.block_on(aerozine::updater::ensure_latest(&opts, |_| {})) {
        Ok(res) => {
            #[cfg(windows)]
            aerozine::updater::update_roblox_env_registry(&res.version, &res.exe);
            let mut next = cfg;
            next.live_version = Some(res.version);
            next.live_checked_at = Some((aerozine::now_ms() / 1000) as u64);
            let _ = save_config(data_dir, &next);
            ExitCode::SUCCESS
        }
        Err(_) => ExitCode::from(1),
    }
}

fn run_quit(data_dir: &Path) -> ExitCode {
    #[cfg(windows)]
    if let Ok(exe) = std::env::current_exe() {
        let pname = pipe::pipe_name(data_dir, &exe);
        let _ = pipe::send_command(&pname, &pipe::Command::Quit, &exe);
    }
    let _ = data_dir;
    ExitCode::SUCCESS
}

fn run_defender(data_dir: &Path) -> ExitCode {
    #[cfg(windows)]
    if defender::add_exclusions_with_uac(data_dir).is_err() {
        return ExitCode::from(1);
    }
    let _ = data_dir;
    ExitCode::SUCCESS
}

fn run_bench(_data_dir: &Path, args: &[String]) -> ExitCode {
    let offline = args.iter().any(|a| a == "--offline");
    let exe = std::env::current_exe().ok();
    let graphics_imports = exe
        .as_deref()
        .and_then(|p| pe::forbidden_graphics_imports(p).ok())
        .unwrap_or_default();

    #[cfg(windows)]
    let (pipe_p50_us, cold_spawn_p50_us) = {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let own = exe.clone().unwrap_or_default();
        let pname = format!(r"\\.\pipe\aerozine-bench-{}", std::process::id());
        let first = rt.block_on(async { pipe::listen(&pname, true) }).unwrap();
        let srv = rt.spawn(pipe::serve_loop(pname.clone(), first, Arc::new(|_| {})));
        let mut rtts = Vec::new();
        for _ in 0..20 {
            let t0 = Instant::now();
            let _ = pipe::send_command(&pname, &pipe::Command::Ping, &own);
            rtts.push(t0.elapsed().as_micros());
        }
        srv.abort();
        rtts.sort_unstable();
        let pipe_p50 = rtts[rtts.len() / 2];

        let stub = std::env::var("SystemRoot")
            .map(|r| PathBuf::from(r).join(r"System32\cmd.exe"))
            .unwrap_or_else(|_| PathBuf::from(r"C:\Windows\System32\cmd.exe"));
        let mut spawns = Vec::new();
        let safe = TurboConfig::safe();
        for _ in 0..7 {
            let t0 = Instant::now();
            if aerozine::spawn::launch(&stub, "", &["/C".into(), "exit".into(), "0".into()], &safe, false).is_ok() {
                spawns.push(t0.elapsed().as_micros());
            }
        }
        spawns.sort_unstable();
        let spawn_p50 = if spawns.is_empty() { 0 } else { spawns[spawns.len() / 2] };
        (pipe_p50, spawn_p50)
    };
    #[cfg(not(windows))]
    let (pipe_p50_us, cold_spawn_p50_us) = (0u128, 0u128);

    let out = serde_json::json!({
        "offline": offline,
        "graphicsDllImports": graphics_imports,
        "zeroGraphicsImports": graphics_imports.is_empty(),
        "pipeRttP50Us": pipe_p50_us,
        "pipeRttP50Ms": (pipe_p50_us as f64) / 1000.0,
        "directCreateProcessP50Us": cold_spawn_p50_us,
        "directCreateProcessP50Ms": (cold_spawn_p50_us as f64) / 1000.0,
    });
    println!("{}", serde_json::to_string_pretty(&out).unwrap());
    ExitCode::SUCCESS
}

fn logs_dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Roblox").join("logs"))
}

#[cfg(windows)]
fn process_exited(pid: u32, start_time: u64) -> bool {
    use windows::Win32::Foundation::{CloseHandle, FILETIME};
    use windows::Win32::System::Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    if start_time == 0 {
        return false;
    }
    // SAFETY: brief handle open to verify process creation time matches, closed immediately.
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return true;
        };
        let (mut c, mut e, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
        let ok = GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u).is_ok();
        let _ = CloseHandle(h);
        if !ok {
            return true;
        }
        let exited = e.dwLowDateTime != 0 || e.dwHighDateTime != 0;
        let actual = (u64::from(c.dwHighDateTime) << 32) | u64::from(c.dwLowDateTime);
        exited || actual != start_time
    }
}

#[cfg(not(windows))]
fn process_exited(_pid: u32, _start_time: u64) -> bool {
    false
}
