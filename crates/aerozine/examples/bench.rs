use std::io::Write;
#[cfg(windows)]
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use aerozine::model::LaunchEvent;
#[cfg(windows)]
use aerozine::Brand;
use aerozine::{Follow, Found, Look};

fn median_us(mut xs: Vec<u128>) -> u128 {
    xs.sort_unstable();
    if xs.is_empty() { 0 } else { xs[(xs.len() - 1) / 2] }
}

fn bench_follow() -> (u128, u128) {
    let dir = std::env::temp_dir().join(format!("aerozine-bench-follow-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let log_path = dir.join("0.751.0.7511591_20261217T120000Z_Player_BENCH_last.log");
    let btid = 7_351_204_999i64;
    let since = SystemTime::now();
    let mut writer = std::fs::OpenOptions::new().create(true).write(true).truncate(true).open(&log_path).unwrap();
    writeln!(writer, "2026-12-17T12:00:00.050Z,0.050,1000,6,Info [FLog::LogWin32BTId] LogWin32BTId, App, web launch, websiteBTId is {btid}").unwrap();
    writer.flush().unwrap();

    let (tx, rx) = std::sync::mpsc::channel::<LaunchEvent>();
    let ev = aerozine::Events::from(tx);
    let f = Follow { logs: dir.clone(), browser_tracker_id: btid, since, via_bootstrapper: false, place_known: true };
    let t_start = Instant::now();
    let handle = std::thread::spawn(move || {
        aerozine::follow(&f, &ev, || false, |_| {});
    });

    let mut lags = Vec::new();
    let lines = [
        "2026-12-17T12:00:00.200Z,0.200,1000,6,Warning [FLog::RobloxStarter] All PreDM modules completed",
        "2026-12-17T12:00:00.400Z,0.400,1000,6,Warning [FLog::DataModelStarterModule] Launching experience at 2753915549",
        "2026-12-17T12:00:00.600Z,0.600,1000,6 [FLog::Output] ! Joining game 'd7a91757-7556-41ca-b524-8de15a60548e' place 2753915549 at 10.34.8.10",
        "2026-12-17T12:00:00.610Z,0.610,1000,6,Info [DFLog::NetworkClient] Transport selection: DatacenterId=25960",
        "2026-12-17T12:00:00.800Z,0.800,1000,6,Info [DFLog::NetworkClient] Connection accepted from 128.116.31.33|49600",
    ];
    let _ = rx.recv_timeout(Duration::from_secs(2));
    for line in lines {
        std::thread::sleep(Duration::from_millis(60));
        let written = Instant::now();
        writeln!(writer, "{line}").unwrap();
        writer.flush().unwrap();
        if rx.recv_timeout(Duration::from_secs(2)).is_ok() {
            lags.push(written.elapsed().as_micros());
        }
    }
    let _ = handle.join();
    let total_ms = t_start.elapsed().as_millis();
    let _ = std::fs::remove_dir_all(&dir);
    (median_us(lags), total_ms)
}

fn bench_caches() -> (u128, u128) {
    let dir = std::env::temp_dir().join(format!("aerozine-bench-cache-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("splash-cache")).unwrap();
    let geo = serde_json::json!({
        "table": {
            "version": "1",
            "entries": [
                { "ids": [25960, 25502], "city": "London", "region": "Europe", "country": "GB" },
                { "ids": [388, 437], "city": "Ashburn", "region": "North America", "country": "US" }
            ]
        },
        "fetchedAt": aerozine::now_ms(),
        "reported": []
    });
    std::fs::write(dir.join("geo.json"), serde_json::to_vec(&geo).unwrap()).unwrap();
    let game = serde_json::json!({
        "fetchedAt": aerozine::now_ms(),
        "placeId": 2753915549i64,
        "name": "Blox Fruits",
        "creator": "Gamer Robot Inc",
        "verified": true,
        "playing": 450000,
        "ratingPct": 93
    });
    std::fs::write(dir.join("splash-cache").join("2753915549.json"), serde_json::to_vec(&game).unwrap()).unwrap();

    let now = aerozine::now_ms();
    let t0 = Instant::now();
    for _ in 0..500 {
        let g = aerozine::game::cached(&dir, 2753915549, now);
        std::hint::black_box(g);
    }
    let game_us = t0.elapsed().as_micros() / 500;

    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let t1 = Instant::now();
    rt.block_on(async {
        for _ in 0..500 {
            let r = aerozine::region::name(&dir, 25960, None, now).await;
            std::hint::black_box(r);
        }
    });
    let region_us = t1.elapsed().as_micros() / 500;
    let _ = std::fs::remove_dir_all(&dir);
    (game_us, region_us)
}

#[cfg(windows)]
fn process_cpu_ms() -> u64 {
    #[repr(C)]
    #[derive(Default)]
    struct FileTime {
        lo: u32,
        hi: u32,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> isize;
        fn GetProcessTimes(h: isize, c: *mut FileTime, e: *mut FileTime, k: *mut FileTime, u: *mut FileTime) -> i32;
    }
    let (mut c, mut e, mut k, mut u) = (FileTime::default(), FileTime::default(), FileTime::default(), FileTime::default());
    // SAFETY: reads current process CPU times into local FileTime structs.
    let ok = unsafe { GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u) != 0 };
    if !ok {
        return 0;
    }
    let to_100ns = |f: FileTime| (u64::from(f.hi) << 32) | u64::from(f.lo);
    (to_100ns(k) + to_100ns(u)) / 10_000
}

#[cfg(windows)]
fn bench_card_demo() -> (u128, u64) {
    let data_dir = std::env::var_os("LOCALAPPDATA").map_or_else(std::env::temp_dir, PathBuf::from).join("Aerozine");
    let cpu_before = process_cpu_ms();
    let t0 = Instant::now();
    let args: Vec<String> = ["demo", "2753915549"].map(String::from).to_vec();
    let _ = aerozine::card::demo::run(&args, &data_dir, &Brand::aerozine());
    let wall = t0.elapsed().as_millis();
    let cpu = process_cpu_ms().saturating_sub(cpu_before);
    (wall, cpu)
}

#[cfg(windows)]
fn diff_dirs(a: &Path, b: &Path) -> i32 {
    let mut worst_pct = 0.0f64;
    let mut count = 0usize;
    let Ok(entries) = std::fs::read_dir(a) else {
        eprintln!("cannot read {}", a.display());
        return 2;
    };
    for e in entries.flatten() {
        let p = e.path();
        if p.extension().and_then(|s| s.to_str()) != Some("png") {
            continue;
        }
        let name = e.file_name();
        let other = b.join(&name);
        let Ok(ia) = image::open(&p).map(|i| i.to_rgba8()) else { continue };
        let Ok(ib) = image::open(&other).map(|i| i.to_rgba8()) else {
            eprintln!("missing or unreadable {}", other.display());
            return 1;
        };
        if ia.dimensions() != ib.dimensions() {
            eprintln!("{}: dimension mismatch {:?} vs {:?}", name.to_string_lossy(), ia.dimensions(), ib.dimensions());
            return 1;
        }
        let total = (ia.width() as usize) * (ia.height() as usize);
        let mut off = 0usize;
        for (pa, pb) in ia.pixels().zip(ib.pixels()) {
            let d = pa.0.iter().zip(pb.0).map(|(x, y)| x.abs_diff(y)).max().unwrap_or(0);
            if d > 2 {
                off += 1;
            }
        }
        let pct = (off as f64) * 100.0 / (total.max(1) as f64);
        worst_pct = worst_pct.max(pct);
        count += 1;
        println!("{}: {:.3}% pixels off (>2/255)", name.to_string_lossy(), pct);
    }
    println!("checked {count} frames, worst={worst_pct:.3}%");
    if count > 0 && worst_pct <= 1.0 { 0 } else { 1 }
}

#[cfg(windows)]
fn bench_warm_resident() -> (Vec<u128>, u64) {
    aerozine::warm();
    std::thread::sleep(Duration::from_millis(350));
    let mut times = Vec::new();
    for _ in 0..5 {
        let (ftx, frx) = std::sync::mpsc::channel();
        let ev = aerozine::card::show_timed(Look::default(), Brand::aerozine(), Some(ftx));
        let _ = ev.send(LaunchEvent::Spawned { at_ms: aerozine::now_ms(), pid: u32::MAX });
        if let Ok(d) = frx.recv_timeout(Duration::from_secs(2)) {
            times.push(d.as_micros());
        }
        let _ = ev.send(LaunchEvent::Dismiss);
        std::thread::sleep(Duration::from_millis(280));
    }
    let cpu_before = process_cpu_ms();
    let base = aerozine::now_ms();
    let ev = aerozine::show(Look::default(), Brand::aerozine());
    let _ = ev.send(LaunchEvent::Spawned { at_ms: base, pid: u32::MAX });
    let _ = ev.send(LaunchEvent::Server(aerozine::model::Server::Public));
    std::thread::sleep(Duration::from_millis(450));
    let mut facts = aerozine::log::LogFacts::default();
    facts.marks.booted_at = Some(base + 450);
    let _ = ev.send(LaunchEvent::Log(Box::new(facts.clone())));
    std::thread::sleep(Duration::from_millis(280));
    facts.marks.finding_at = Some(base + 730);
    let _ = ev.send(LaunchEvent::Log(Box::new(facts.clone())));
    std::thread::sleep(Duration::from_millis(2000));
    facts.marks.joining_at = Some(base + 2730);
    let _ = ev.send(LaunchEvent::Log(Box::new(facts.clone())));
    let _ = ev.send(LaunchEvent::Region(Some("London, GB".into())));
    std::thread::sleep(Duration::from_millis(200));
    facts.marks.connected_at = Some(base + 2930);
    let _ = ev.send(LaunchEvent::Log(Box::new(facts)));
    std::thread::sleep(Duration::from_millis(1650));
    let warm_demo_cpu_ms = process_cpu_ms().saturating_sub(cpu_before);
    (times, warm_demo_cpu_ms)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    #[cfg(windows)]
    if args.first().map(String::as_str) == Some("--diff") && args.len() == 3 {
        std::process::exit(diff_dirs(Path::new(&args[1]), Path::new(&args[2])));
    }
    #[cfg(windows)]
    let skip_gui = args.iter().any(|a| a == "--offline" || a == "--headless");
    let (follow_lag_us, follow_total_ms) = bench_follow();
    let (game_cache_us, region_cache_us) = bench_caches();
    #[cfg(windows)]
    let (demo_wall_ms, demo_cpu_ms, warm_first_frame_p50_us, warm_demo_cpu_ms) = if skip_gui {
        (0, 0, 0, 0)
    } else {
        let (w, c) = bench_card_demo();
        let (warm, warm_cpu) = bench_warm_resident();
        (w, c, median_us(warm), warm_cpu)
    };
    #[cfg(not(windows))]
    let (demo_wall_ms, demo_cpu_ms, warm_first_frame_p50_us, warm_demo_cpu_ms) = (0u128, 0u64, 0u128, 0u64);
    let _ = (Found::Place(0), Look::default(), Arc::new(Mutex::new(())));
    let out = serde_json::json!({
        "followLagP50Us": follow_lag_us,
        "followLagP50Ms": (follow_lag_us as f64) / 1000.0,
        "followTotalMs": follow_total_ms,
        "gameCacheLookupUs": game_cache_us,
        "regionCacheLookupUs": region_cache_us,
        "cardDemoWallMs": demo_wall_ms,
        "cardDemoCpuMs": demo_cpu_ms,
        "warmFirstFrameP50Us": warm_first_frame_p50_us,
        "warmFirstFrameP50Ms": (warm_first_frame_p50_us as f64) / 1000.0,
        "warmDemoCpuMs": warm_demo_cpu_ms,
    });
    println!("{}", serde_json::to_string_pretty(&out).unwrap());
}
