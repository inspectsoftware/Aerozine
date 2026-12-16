use std::path::Path;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use tauri::{AppHandle, Manager};
#[cfg(windows)]
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RegSetKeyValueW};
#[cfg(windows)]
use windows::core::HSTRING;

use super::{client, client_settings, update};
use crate::App;
use crate::error::{AppError, Result};
use crate::model::{LaunchInfo, LaunchTarget, LauncherKind, RobloxLauncher};
use crate::vault::Secret;

const SCHEMES: [&str; 2] = ["roblox-player", "roblox"];
#[cfg(windows)]
const BEFORE: &str = "RoALTBefore";
const HOLD: &str = "roblox_links";

fn kind_of(exe: &Path) -> LauncherKind {
    if client::is_roalt(exe) {
        LauncherKind::Roalt
    } else if client::is_roblox(exe) {
        LauncherKind::Roblox
    } else {
        LauncherKind::Bootstrapper
    }
}

pub fn list() -> Vec<RobloxLauncher> {
    let handler = client::handler();
    let mut found: Vec<(LauncherKind, std::path::PathBuf)> = Vec::new();
    found.extend(client::roblox_own().map(|p| (LauncherKind::Roblox, p)));
    found.extend(client::bootstrappers().into_iter().map(|p| (LauncherKind::Bootstrapper, p)));
    if let Some(h) = handler.as_ref().filter(|h| kind_of(h) == LauncherKind::Bootstrapper && !found.iter().any(|(_, p)| client::same_path(p, h))) {
        found.push((LauncherKind::Bootstrapper, h.clone()));
    }
    found.extend(std::env::current_exe().ok().map(|p| (LauncherKind::Roalt, p)));
    found
        .into_iter()
        .map(|(kind, path)| RobloxLauncher {
            kind,
            name: match kind {
                LauncherKind::Roblox => "Roblox".into(),
                LauncherKind::Roalt => "RoALT".into(),
                LauncherKind::Bootstrapper => path.file_stem().map_or_else(String::new, |s| s.to_string_lossy().into_owned()),
            },
            // Roblox's own may be registered from another version folder.
            current: handler.as_ref().is_some_and(|h| kind_of(h) == kind && (kind == LauncherKind::Roblox || client::same_path(h, &path))),
            path: path.display().to_string(),
        })
        .collect()
}

pub fn set(s: &App, path: &str) -> Result<LauncherKind> {
    let pick = list()
        .into_iter()
        .find(|l| client::same_path(Path::new(&l.path), Path::new(path)))
        .ok_or_else(|| AppError::Invalid(tr!("That launcher isn't installed anymore. Pick another one.")))?;
    if !pick.current {
        write(pick.kind, Path::new(&pick.path))?;
    }
    s.db.set_setting_value(HOLD, (pick.kind == LauncherKind::Roalt).then_some("1"))?;
    log::info!("default Roblox launcher: {} ({})", pick.name, pick.path);
    Ok(pick.kind)
}

#[cfg(windows)]
fn command(kind: LauncherKind, exe: &Path) -> String {
    let exe = exe.display();
    match kind {
        LauncherKind::Roblox => format!("\"{exe}\" %1"),
        LauncherKind::Bootstrapper => format!("\"{exe}\" -player \"%1\""),
        LauncherKind::Roalt => format!("\"{exe}\" \"%1\""),
    }
}

#[cfg(windows)]
fn write(kind: LauncherKind, exe: &Path) -> Result<()> {
    let command = command(kind, exe);
    for scheme in SCHEMES {
        let key = format!(r"Software\Classes\{scheme}");
        let open = format!(r"{key}\shell\open\command");
        if kind == LauncherKind::Roalt
            && let Some(before) = client::reg_string(HKEY_CURRENT_USER, &open, None)
            && !client::split_command(&before).is_some_and(|(e, _)| client::is_roalt(&e))
        {
            reg_set(&key, Some(BEFORE), &before)?;
        }
        reg_set(&key, None, "URL: Roblox Protocol")?;
        reg_set(&key, Some("URL Protocol"), "")?;
        reg_set(&open, None, &command)?;
    }
    Ok(())
}

#[cfg(windows)]
fn reg_set(key: &str, name: Option<&str>, value: &str) -> Result<()> {
    let (key, name) = (HSTRING::from(key), name.map(HSTRING::from));
    let data: Vec<u16> = value.encode_utf16().chain([0]).collect();
    // SAFETY: `key`, `name` and `data` are live NUL-terminated wide strings; `data` is
    // `data.len() * 2` bytes.
    let r = unsafe {
        RegSetKeyValueW(HKEY_CURRENT_USER, &key, name.as_ref().map_or(windows::core::PCWSTR::null(), |n| windows::core::PCWSTR(n.as_ptr())), REG_SZ.0, Some(data.as_ptr().cast()), (data.len() * 2) as u32)
    };
    r.ok().map_err(|e| AppError::Internal(tr!("Could not change which program opens Roblox links: {why}", why = e)))
}

#[cfg(target_os = "macos")]
fn write(kind: LauncherKind, exe: &Path) -> Result<()> {
    use objc2_core_foundation::CFString;
    #[link(name = "CoreServices", kind = "framework")]
    unsafe extern "C" {
        fn LSSetDefaultHandlerForURLScheme(in_url_scheme: &CFString, in_handler_bundle_id: &CFString) -> i32;
    }
    let bundle_id = match kind {
        LauncherKind::Roalt => "com.inspectsoftware.roalt".to_owned(),
        LauncherKind::Roblox => "com.roblox.RobloxPlayer".to_owned(),
        LauncherKind::Bootstrapper => bundle_id_of(exe).unwrap_or_else(|| "com.roblox.RobloxPlayer".to_owned()),
    };
    let cf_bundle = CFString::from_str(&bundle_id);
    for scheme in SCHEMES {
        let cf_scheme = CFString::from_str(scheme);
        // SAFETY: valid CFString references passed to CoreServices LaunchServices.
        let status = unsafe { LSSetDefaultHandlerForURLScheme(&cf_scheme, &cf_bundle) };
        if status != 0 {
            return Err(AppError::Internal(tr!(
                "Could not change which program opens Roblox links: {why}",
                why = format!("OSStatus {status}")
            )));
        }
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn bundle_id_of(exe: &Path) -> Option<String> {
    let app = if exe.extension().is_some_and(|e| e.eq_ignore_ascii_case("app")) {
        exe.to_path_buf()
    } else {
        client::app_bundle_of(exe)?
    };
    let val = plist::Value::from_file(app.join("Contents/Info.plist")).ok()?;
    val.as_dictionary()?.get("CFBundleIdentifier")?.as_string().map(str::to_owned)
}

#[cfg(target_os = "linux")]
fn write(kind: LauncherKind, exe: &Path) -> Result<()> {
    use std::path::PathBuf;
    use std::process::Command;
    let desktop_id = match kind {
        LauncherKind::Roalt => {
            let apps_dir = std::env::var_os("XDG_DATA_HOME")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .or_else(|| crate::platform::home_dir().map(|h| h.join(".local/share")))
                .ok_or_else(|| AppError::Internal("Could not determine XDG_DATA_HOME.".into()))?
                .join("applications");
            std::fs::create_dir_all(&apps_dir)?;
            let exec = exe.display();
            let desktop = format!(
                "[Desktop Entry]\nType=Application\nName=RoALT\nExec=\"{exec}\" %u\nIcon=roalt\nTerminal=false\nCategories=Game;Utility;\nMimeType=x-scheme-handler/roalt;x-scheme-handler/roblox-player;x-scheme-handler/roblox;\n"
            );
            std::fs::write(apps_dir.join("roalt.desktop"), desktop)?;
            let _ = Command::new("update-desktop-database").arg(&apps_dir).status();
            "roalt.desktop".to_owned()
        }
        LauncherKind::Roblox | LauncherKind::Bootstrapper => {
            let s = exe.to_string_lossy().to_ascii_lowercase();
            if s.contains("cordial") {
                "io.github.luohoa97.Cordial.desktop".to_owned()
            } else {
                "org.vinegarhq.Sober.desktop".to_owned()
            }
        }
    };
    for scheme in SCHEMES {
        let status = Command::new("xdg-mime")
            .args(["default", &desktop_id, &format!("x-scheme-handler/{scheme}")])
            .status()
            .map_err(|e| AppError::Internal(tr!("Could not change which program opens Roblox links: {why}", why = e)))?;
        if !status.success() {
            return Err(AppError::Internal(tr!(
                "Could not change which program opens Roblox links: {why}",
                why = format!("xdg-mime exited with {:?}", status.code())
            )));
        }
    }
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
enum Reclaim {
    Nothing,
    Take,
    LetGo,
}

fn reclaim_choice(hold: bool, holder: Option<LauncherKind>) -> Reclaim {
    match (hold, holder) {
        (false, _) | (true, Some(LauncherKind::Roalt)) => Reclaim::Nothing,
        (true, Some(LauncherKind::Bootstrapper)) => Reclaim::LetGo,
        (true, Some(LauncherKind::Roblox) | None) => Reclaim::Take,
    }
}

// Roblox's installer takes the links back on every update.
pub fn reclaim(s: &App) {
    let hold = s.db.setting_value(HOLD).ok().flatten().is_some();
    let holder = client::handler();
    match reclaim_choice(hold, holder.as_deref().map(kind_of)) {
        Reclaim::Nothing => {}
        Reclaim::Take => match std::env::current_exe().map_err(AppError::from).and_then(|me| write(LauncherKind::Roalt, &me)) {
            Ok(()) => log::info!("Roblox links taken back from {holder:?}"),
            Err(e) => log::warn!("could not take Roblox links back: {e}"),
        },
        Reclaim::LetGo => {
            log::info!("Roblox links: {holder:?} holds them now; RoALT no longer takes them back");
            if let Err(e) = s.db.set_setting_value(HOLD, None) {
                log::warn!("could not save that RoALT lets go of Roblox links: {e}");
            }
        }
    }
}

const LAUNCH_PREFIX: &str = "roblox-player:1+launchmode:";

pub(crate) fn launch_link(arg: &str) -> Option<&str> {
    let ok = arg.len() <= 8192
        && arg.get(..LAUNCH_PREFIX.len()).is_some_and(|p| p.eq_ignore_ascii_case(LAUNCH_PREFIX))
        && arg.bytes().all(|b| b.is_ascii_graphic() && !b"\"'^&|<>".contains(&b));
    ok.then_some(arg)
}

static STARTING: AtomicBool = AtomicBool::new(false);
static FOLLOWING: AtomicUsize = AtomicUsize::new(0);
const LEAVE_AFTER: Duration = Duration::from_secs(5);
pub static BOOT: LazyLock<Instant> = LazyLock::new(Instant::now);

pub fn timing(step: &str) {
    log::info!("launch timing: {step} at {} ms", BOOT.elapsed().as_millis());
}

pub fn open(app: &AppHandle, arg: &str) {
    let Some(link) = launch_link(arg).map(Secret::new) else {
        log::warn!("ignored a roblox-player: link that isn't a game launch");
        return;
    };
    STARTING.store(true, Ordering::Release);
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if let Err(e) = start(&app, &link).await {
            crate::commands::notice(&app, true, e.message());
        }
        STARTING.store(false, Ordering::Release);
    });
}

// WebView2 starting alongside nearly doubles the client's start-up (measured).
pub async fn started() {
    let until = Instant::now() + Duration::from_secs(30);
    while STARTING.load(Ordering::Acquire) && Instant::now() < until {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn start(app: &AppHandle, link: &Secret) -> Result<()> {
    use crate::launchcard::{model::Failure, model::LaunchEvent, session};
    let card = session::show(session::look_now(app));
    let _ = card.send(LaunchEvent::Clicked(crate::commands::now_ms()));
    session::fill(app, &card, super::uri::target_of_player_uri(link.expose()).as_ref());
    let started = spawn(app, link, &card).await;
    if let Err(e) = &started {
        let s = app.state::<App>();
        let failure = if crate::qa::locked(&s.db) {
            Failure::QaBlocked
        } else if client::find().is_err() {
            Failure::NotInstalled
        } else {
            Failure::Blocked(e.to_string())
        };
        let _ = card.send(LaunchEvent::Failed(failure));
    }
    started
}

async fn spawn(app: &AppHandle, link: &Secret, card: &crate::launchcard::session::Events) -> Result<()> {
    timing("link start");
    let s = app.state::<App>();
    crate::qa::guard(&s.db)?;
    if s.update.installing() {
        return Err(AppError::Invalid(tr!("Roblox is being installed. Launch again once it is done.")));
    }
    s.bulk.check_user_launch()?;
    let _held = client_settings::LOCK.lock().await;
    let (exe, _, self_updates) = update::launch_client(&s, true).await?;
    timing("client chosen");
    let (exe, skipped) = tokio::task::block_in_place(|| crate::mods::runtime::prepare(&s, exe, self_updates, s.db.settings().map(|v| v.gpu).unwrap_or_default()));
    if let Some(why) = skipped {
        log::info!("Modpacks not applied to a link from the browser: {why}");
    }
    let (since, started_at) = (std::time::SystemTime::now(), crate::commands::now_ms());
    let (pid, pid_start) = client::start(&exe, link, &[])?;
    timing("client spawned");
    after_spawn(app, link, &exe, (pid, pid_start), since, started_at, card.clone()).await;
    Ok(())
}

pub fn adopt(app: &AppHandle, st: super::fastpath::Started) {
    log::info!("launch timing: client spawned at {} ms (fast path)", st.spawned_ms);
    STARTING.store(true, Ordering::Release);
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let card = st.card.clone().unwrap_or_else(|| crate::launchcard::session::show(crate::launchcard::session::look_now(&app)));
        crate::launchcard::session::fill(&app, &card, super::uri::target_of_player_uri(st.link.expose()).as_ref());
        after_spawn(&app, &st.link, &st.exe, (st.pid, st.pid_start), st.since, st.started_at, card).await;
        drop(st.held);
        STARTING.store(false, Ordering::Release);
    });
}

async fn after_spawn(
    app: &AppHandle,
    link: &Secret,
    exe: &client::ClientExe,
    (pid, pid_start): (u32, u64),
    since: std::time::SystemTime,
    started_at: i64,
    card: crate::launchcard::session::Events,
) {
    let _ = card.send(crate::launchcard::model::LaunchEvent::Spawned { at_ms: started_at, pid });
    log::info!("started a roblox-player: link from the browser (pid {pid}, bootstrapper: {})", exe.bootstrapper);
    FOLLOWING.fetch_add(1, Ordering::AcqRel);
    let Some(id) = tracker_id(link.expose()) else {
        FOLLOWING.fetch_sub(1, Ordering::AcqRel);
        return leave_if_unwanted(app);
    };
    let info = LaunchInfo {
        account_id: 0,
        pid,
        browser_tracker_id: id,
        place_id: None,
        started_at,
        via_bootstrapper: exe.bootstrapper,
        warning: None,
        fps_cap: None,
        fps_in_force: None,
        fps_source: Default::default(),
        pid_start: Some(pid_start),
        universe_id: None,
        gpu: crate::mods::lanes::of(&exe.path),
    };
    let target = super::uri::target_of_player_uri(link.expose());
    let app = app.clone();
    std::thread::spawn(move || {
        follow(&app, info, target, since, &card, true);
        FOLLOWING.fetch_sub(1, Ordering::AcqRel);
        leave_if_unwanted(&app);
    });
    // A bootstrapper exits by design; only the log tells.
    client_settings::wait_until_read(id, since, (!exe.bootstrapper).then_some((pid, pid_start))).await;
}

fn leave_if_unwanted(app: &AppHandle) {
    if !crate::headless(app) {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(LEAVE_AFTER).await;
        while crate::launchcard::session::showing() {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        let idle = crate::headless(&app) && !STARTING.load(Ordering::Acquire) && FOLLOWING.load(Ordering::Acquire) == 0;
        let s = app.state::<App>();
        if idle && !s.tracker.any_running() && !s.bulk.any_busy() && s.db.settings().is_ok_and(|v| !v.stay_in_tray_after_link) {
            log::info!("leaving after the browser's launch: staying in the tray is off");
            app.exit(0);
        }
    });
}

const FOLLOW_FOR: Duration = Duration::from_secs(5 * 60);
const FOLLOW_FAST_FOR: Duration = Duration::from_secs(60);
const FOLLOW_FAST: Duration = Duration::from_millis(100);
const GIVE_UP: Duration = Duration::from_millis(crate::launchcard::model::GIVE_UP_AFTER_MS as u64);

pub fn app_card(app: &AppHandle, target: &LaunchTarget) -> crate::launchcard::session::Events {
    use crate::launchcard::{model::LaunchEvent, session};
    let card = session::show(session::look_now(app));
    let _ = card.send(LaunchEvent::Clicked(crate::commands::now_ms()));
    session::fill(app, &card, Some(target));
    card
}

pub fn follow_app_launch(app: &AppHandle, card: crate::launchcard::session::Events, launched: Option<&LaunchInfo>, target: LaunchTarget, since: std::time::SystemTime) {
    use crate::launchcard::model::LaunchEvent;
    let Some(info) = launched.cloned() else {
        let _ = card.send(LaunchEvent::Dismiss);
        return;
    };
    let _ = card.send(LaunchEvent::Spawned { at_ms: info.started_at, pid: info.pid });
    let app = app.clone();
    std::thread::spawn(move || follow(&app, info, Some(target), since, &card, false));
}

fn follow(app: &AppHandle, mut info: LaunchInfo, target: Option<LaunchTarget>, since: std::time::SystemTime, card: &crate::launchcard::session::Events, browser: bool) {
    use crate::instances::{logwatch, process};
    use crate::launchcard::model::{Failure, LaunchEvent};
    let Some(dir) = logwatch::logs_dir() else {
        let _ = card.send(LaunchEvent::Dismiss);
        return;
    };
    let begun = Instant::now();
    let mut gave_up = false;
    let (mut file, mut offset, mut facts, mut sent) = (None, 0, logwatch::LogFacts::default(), logwatch::LogFacts::default());
    let (mut user_known, mut place_asked) = (false, target.as_ref().and_then(crate::launchcard::session::place_of).is_some());
    loop {
        std::thread::sleep(if begun.elapsed() < FOLLOW_FAST_FOR { FOLLOW_FAST } else { Duration::from_secs(1) });
        // A bootstrapper exits by design.
        let exited = info.pid_start.is_some_and(|t| t != process::UNREAD_START && process::start_time(info.pid) != Some(t));
        let gone = !info.via_bootstrapper && exited;
        if gone || begun.elapsed() > FOLLOW_FOR {
            if let Some(last) = last_word(gone, file.is_some(), &facts) {
                let _ = card.send(last);
            }
            if browser && !user_known {
                let why = if gone { "ended before joining a game" } else { "didn't join a game in time" };
                log::info!("the client started from the browser (pid {}) {why}: not shown in Overview", info.pid);
            }
            return;
        }
        if file.is_none() {
            file = logwatch::find_log(&dir, info.browser_tracker_id, since);
        }
        if !gave_up && file.is_none() && begun.elapsed() >= GIVE_UP && (!info.via_bootstrapper || exited) {
            gave_up = true;
            let _ = card.send(LaunchEvent::Failed(Failure::GaveUp));
        }
        let Some(path) = &file else { continue };
        match logwatch::read_new(path, offset, &mut facts, |_, _| {}) {
            Ok(o) => offset = o,
            Err(e) => log::debug!("the browser's client log couldn't be read yet: {e}"),
        }
        if facts != sent {
            sent.clone_from(&facts);
            let _ = card.send(LaunchEvent::Log(Box::new(facts.clone())));
        }
        if !place_asked && let Some(place) = facts.place_id {
            place_asked = true;
            crate::launchcard::session::game(app, place, card.clone());
        }
        if !user_known && let Some(user) = facts.user_id {
            user_known = true;
            crate::launchcard::session::account(app, user, card);
            if browser {
                track_browser_client(app, &mut info, target.clone(), &facts, user);
            }
        }
        if user_known && joined_or_failed(&facts) {
            return;
        }
    }
}

fn last_word(gone: bool, log_found: bool, facts: &crate::instances::logwatch::LogFacts) -> Option<crate::launchcard::model::LaunchEvent> {
    use crate::launchcard::model::{Failure, LaunchEvent};
    if joined_or_failed(facts) {
        None
    } else if gone {
        Some(LaunchEvent::Failed(if log_found { Failure::Disconnected(None) } else { Failure::StartFailed }))
    } else {
        Some(LaunchEvent::Dismiss)
    }
}

fn joined_or_failed(f: &crate::instances::logwatch::LogFacts) -> bool {
    f.in_game || f.marks.connected_at.is_some() || f.disconnected || f.auth_failed
}

fn track_browser_client(app: &AppHandle, info: &mut LaunchInfo, target: Option<LaunchTarget>, facts: &crate::instances::logwatch::LogFacts, user: i64) {
    let s = app.state::<App>();
    let Some(account) = s.db.accounts().ok().and_then(|all| all.into_iter().find(|a| a.user_id == user)) else {
        return log::info!("the client started from the browser (pid {}) plays a Roblox user RoALT doesn't have: not shown in Overview", info.pid);
    };
    let Some(target) = target.or_else(|| facts.place_id.map(|place_id| LaunchTarget::Place { place_id, launch_data: None })) else { return };
    (info.account_id, info.place_id) = (account.id, facts.place_id);
    let inst = crate::commands::track(&s, info, target, true);
    crate::commands::instances_changed(app);
    log::info!("the client started from the browser (pid {}) is account {}'s: followed as instance {}", info.pid, account.id, inst.id);
}

fn tracker_id(link: &str) -> Option<i64> {
    link.split('+').find_map(|p| p.strip_prefix("browsertrackerid:"))?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_follow_that_ends_always_closes_the_card() {
        use crate::instances::logwatch::LogFacts;
        use crate::launchcard::model::{Failure, LaunchEvent};
        let waiting = LogFacts::default();
        assert_eq!(last_word(false, true, &waiting), Some(LaunchEvent::Dismiss), "timed out, or a bootstrapper's client closed before joining");
        assert_eq!(last_word(true, true, &waiting), Some(LaunchEvent::Failed(Failure::Disconnected(None))));
        assert_eq!(last_word(true, false, &waiting), Some(LaunchEvent::Failed(Failure::StartFailed)));
        let mut joined = LogFacts::default();
        joined.in_game = true;
        assert_eq!(last_word(true, true, &joined), None, "the card already has its last state");
    }

    #[cfg(windows)]
    #[test]
    fn commands_for_each_launcher() {
        let exe = Path::new(r"C:\X\a.exe");
        assert_eq!(command(LauncherKind::Roblox, exe), r#""C:\X\a.exe" %1"#);
        assert_eq!(command(LauncherKind::Bootstrapper, exe), r#""C:\X\a.exe" -player "%1""#);
        assert_eq!(command(LauncherKind::Roalt, exe), r#""C:\X\a.exe" "%1""#);
        assert_eq!(kind_of(Path::new(r"C:\P\RoALT\RoALT.exe")), LauncherKind::Roalt);
        assert_eq!(kind_of(Path::new(r"C:\R\Versions\v\RobloxPlayerBeta.exe")), LauncherKind::Roblox);
        assert_eq!(kind_of(Path::new(r"C:\B\Bloxstrap.exe")), LauncherKind::Bootstrapper);
    }

    #[test]
    fn takes_the_links_back_only_from_roblox() {
        use LauncherKind::*;
        assert_eq!(reclaim_choice(false, Some(Roblox)), Reclaim::Nothing);
        assert_eq!(reclaim_choice(true, Some(Roalt)), Reclaim::Nothing);
        assert_eq!(reclaim_choice(true, Some(Roblox)), Reclaim::Take);
        assert_eq!(reclaim_choice(true, None), Reclaim::Take);
        assert_eq!(reclaim_choice(true, Some(Bootstrapper)), Reclaim::LetGo);
    }

    #[test]
    fn only_a_launch_link_goes_to_the_client() {
        let good = "roblox-player:1+launchmode:play+gameinfo:abc_DEF-123+launchtime:1792839000000+placelauncherurl:https%3A%2F%2Fwww.roblox.com%2FGame%2FPlaceLauncher.ashx%3Frequest%3DRequestGame%26placeId%3D1818+browsertrackerid:1+robloxLocale:en_us+gameLocale:en_us+LaunchExp:InApp";
        assert_eq!(launch_link(good), Some(good));
        assert_eq!(tracker_id(good), Some(1));
        assert_eq!(tracker_id("roblox-player:1+launchmode:play+browsertrackerid:x"), None);
        assert_eq!(tracker_id("roblox-player:1+launchmode:play"), None);
        for bad in [
            "roblox-player:1+launchmode:play+gameinfo:x --other",
            "roblox-player:1+launchmode:play\"+-flag",
            "roblox-player:1+launchmode:play&calc",
            "roblox-player:1+launchmode:play\n",
            "roblox-player:1+gameinfo:x",
            "roblox://experiences/start?placeId=1818",
            "",
        ] {
            assert_eq!(launch_link(bad), None, "{bad:?}");
        }
        assert_eq!(launch_link(&format!("{LAUNCH_PREFIX}{}", "a".repeat(8192))), None, "too long");
    }

    #[cfg(windows)]
    #[test]
    fn writes_a_value_in_a_new_key() {
        use windows::Win32::System::Registry::{RegDeleteKeyW, RegDeleteTreeW};
        let root = format!(r"Software\RoALT-test-{}", uuid::Uuid::new_v4());
        let key = format!(r"{root}\shell\open\command");
        reg_set(&key, None, r#""C:\X\a.exe" "%1""#).unwrap();
        reg_set(&key, Some(BEFORE), "old").unwrap();
        let (default, before) = (client::reg_string(HKEY_CURRENT_USER, &key, None), client::reg_string(HKEY_CURRENT_USER, &key, Some(BEFORE)));
        let root = HSTRING::from(root.as_str());
        // SAFETY: a live NUL-terminated string naming only this test's key (its tree, then itself).
        let _ = unsafe { (RegDeleteTreeW(HKEY_CURRENT_USER, &root), RegDeleteKeyW(HKEY_CURRENT_USER, &root)) };
        assert_eq!(default.as_deref(), Some(r#""C:\X\a.exe" "%1""#));
        assert_eq!(before.as_deref(), Some("old"));
    }
}
