use std::sync::Mutex;
use std::time::SystemTime;

use super::client::ClientExe;
use crate::vault::Secret;

pub struct Started {
    pub exe: ClientExe,
    pub link: Secret,
    pub pid: u32,
    pub pid_start: u64,
    pub since: SystemTime,
    pub started_at: i64,
    pub spawned_ms: u128,
    pub held: Option<tokio::sync::MutexGuard<'static, ()>>,
    pub card: Option<crate::launchcard::session::Events>,
}

pub enum Flow {
    Exit,
    Continue,
}

static OUTCOME: Mutex<Option<Result<Started, &'static str>>> = Mutex::new(None);

pub fn take() -> Option<Result<Started, &'static str>> {
    OUTCOME.lock().unwrap_or_else(|e| e.into_inner()).take()
}

fn launch_link_arg(args: &[String]) -> Option<&str> {
    match args {
        [one] => super::links::launch_link(one),
        _ => None,
    }
}

#[cfg(not(windows))]
pub fn run(_: &std::path::Path) -> Flow {
    Flow::Continue
}

#[cfg(windows)]
pub fn run(data_dir: &std::path::Path) -> Flow {
    use super::pipe::{self, Sent};
    let Ok(exe) = std::env::current_exe() else { return Flow::Continue };
    let name = pipe::name(data_dir, &exe);
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(link) = launch_link_arg(&args) else {
        let _ = pipe::serve(&name);
        return Flow::Continue;
    };
    for _ in 0..2 {
        match pipe::send(&name, link, &exe) {
            Sent::Delivered | Sent::MaybeDelivered => return Flow::Exit,
            Sent::Refused(_) => return Flow::Continue,
            Sent::NoServer => {}
        }
        if another_roalt() {
            return Flow::Continue;
        }
        if pipe::serve(&name).is_ok() {
            *OUTCOME.lock().unwrap_or_else(|e| e.into_inner()) = Some(start(data_dir, link));
            return Flow::Continue;
        }
    }
    Flow::Continue
}

#[cfg(windows)]
const INSTANCE_MUTEX: &str = "com.inspectsoftware.roalt-sim";

#[cfg(windows)]
fn another_roalt() -> bool {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenMutexW, SYNCHRONIZATION_SYNCHRONIZE};
    // SAFETY: a live wide string; the handle is closed at once.
    match unsafe { OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, &windows::core::HSTRING::from(INSTANCE_MUTEX)) } {
        Ok(h) => {
            // SAFETY: `h` was just opened above.
            let _ = unsafe { CloseHandle(h) };
            true
        }
        Err(_) => false,
    }
}

#[cfg(windows)]
fn start(data_dir: &std::path::Path, link: &str) -> Result<Started, &'static str> {
    use super::{client, client_settings, flags, profile, update};
    let profile = profile::read(data_dir).ok_or("no launch profile yet")?;
    crate::i18n::set(&profile.look.language);
    let now = crate::commands::now_secs();
    if !profile.allows_fast_launch(crate::qa::BUILD, now) {
        return Err("a setting needs the database");
    }
    let exe = client::find().map_err(|_| "Roblox isn't found")?;
    let managed = client::managed_by_bootstrapper(&exe);
    if !managed && !update::cached_will_do(profile.live_at, now, !crate::instances::process::roblox_processes().is_empty()) {
        return Err("Roblox's live version needs checking first");
    }
    let (exe, _) = update::launch_choice(exe, managed, profile.live.as_deref(), client::installed_build);
    flags::restore_for(&exe.path);
    let held = client_settings::LOCK.try_lock().ok();
    let (since, started_at, link) = (SystemTime::now(), crate::commands::now_ms(), Secret::new(link));
    let card = crate::launchcard::session::show(profile.look.clone());
    let (pid, pid_start) = client::start(&exe, &link, &[]).map_err(|_| "Roblox didn't start")?;
    early_card(&card, data_dir, &link, started_at, pid);
    Ok(Started { exe, link, pid, pid_start, since, started_at, spawned_ms: super::links::BOOT.elapsed().as_millis(), held, card: Some(card) })
}

fn early_card(card: &crate::launchcard::session::Events, data_dir: &std::path::Path, link: &Secret, started_at: i64, pid: u32) {
    use crate::launchcard::{game, model::LaunchEvent, model::Server, session};
    let _ = card.send(LaunchEvent::Spawned { at_ms: started_at, pid });
    let Some(target) = super::uri::target_of_player_uri(link.expose()) else { return };
    let _ = card.send(LaunchEvent::Server(Server::of(&target)));
    if let Some((g, _)) = session::place_of(&target).and_then(|place| game::cached(data_dir, place, started_at)) {
        let _ = card.send(LaunchEvent::Game(g));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_lone_launch_link_takes_the_fast_path() {
        let link = "roblox-player:1+launchmode:play+gameinfo:abc+browsertrackerid:7".to_owned();
        assert_eq!(launch_link_arg(std::slice::from_ref(&link)), Some(link.as_str()));
        assert_eq!(launch_link_arg(&[]), None);
        assert_eq!(launch_link_arg(&[link.clone(), "--background".into()]), None);
        assert_eq!(launch_link_arg(&["roblox://experiences/start?placeId=1".into()]), None);
        assert_eq!(launch_link_arg(&["roblox-player:1+launchmode:play&calc".into()]), None);
    }

    #[cfg(windows)]
    #[test]
    fn the_instance_mutex_matches_the_app_identifier() {
        let conf: serde_json::Value = serde_json::from_str(include_str!("../../tauri.conf.json")).unwrap();
        assert_eq!(format!("{}-sim", conf["identifier"].as_str().unwrap()), INSTANCE_MUTEX);
    }
}
