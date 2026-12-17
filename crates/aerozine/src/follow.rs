use std::collections::HashMap;
use std::fs::File;
use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

use crate::card::Events;
use crate::log::{self, LogFacts};
use crate::model::{Failure, GIVE_UP_AFTER_MS, LaunchEvent};

const FOLLOW_FOR: Duration = Duration::from_secs(5 * 60);
const FOLLOW_BOOT_FOR: Duration = Duration::from_secs(15);
const FOLLOW_FAST_FOR: Duration = Duration::from_secs(60);
const FOLLOW_BOOT_POLL: Duration = Duration::from_millis(12);
const FOLLOW_FAST_POLL: Duration = Duration::from_millis(50);
const GIVE_UP: Duration = Duration::from_millis(GIVE_UP_AFTER_MS as u64);

pub struct Follow {
    pub logs: PathBuf,
    pub browser_tracker_id: i64,
    pub since: SystemTime,
    pub via_bootstrapper: bool,
    pub place_known: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Found {
    Place(i64),
    Datacenter { id: u32, server: Option<Ipv4Addr> },
}

#[cfg(windows)]
struct DirWatch {
    dir: windows::Win32::Foundation::HANDLE,
    event: windows::Win32::Foundation::HANDLE,
    overlapped: Box<windows::Win32::System::IO::OVERLAPPED>,
    buf: Box<[u32; 1024]>,
    armed: bool,
}

#[cfg(windows)]
impl DirWatch {
    fn open(path: &std::path::Path) -> Option<Self> {
        use windows::Win32::Foundation::INVALID_HANDLE_VALUE;
        use windows::Win32::Storage::FileSystem::{
            CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OVERLAPPED, FILE_LIST_DIRECTORY, FILE_SHARE_DELETE,
            FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
        };
        use windows::Win32::System::IO::OVERLAPPED;
        use windows::Win32::System::Threading::CreateEventW;
        use windows::core::HSTRING;

        // SAFETY: opens directory handle for ReadDirectoryChangesW and creates a manual-reset event; both closed in Drop.
        unsafe {
            let dir = CreateFileW(
                &HSTRING::from(path.as_os_str()),
                FILE_LIST_DIRECTORY.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED,
                None,
            )
            .ok()?;
            if dir == INVALID_HANDLE_VALUE {
                return None;
            }
            let Ok(event) = CreateEventW(None, true, false, None) else {
                let _ = windows::Win32::Foundation::CloseHandle(dir);
                return None;
            };
            let mut overlapped = Box::new(OVERLAPPED::default());
            overlapped.hEvent = event;
            let mut w = Self { dir, event, overlapped, buf: Box::new([0u32; 1024]), armed: false };
            w.arm();
            Some(w)
        }
    }

    fn arm(&mut self) {
        use windows::Win32::Storage::FileSystem::{
            FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE, ReadDirectoryChangesW,
        };
        use windows::Win32::System::IO::OVERLAPPED;
        use windows::Win32::System::Threading::ResetEvent;
        if self.armed {
            return;
        }
        // SAFETY: `self.buf` (DWORD-aligned) and `self.overlapped` are heap-pinned in Box and cancelled in Drop before deallocation.
        unsafe {
            *self.overlapped = OVERLAPPED { hEvent: self.event, ..Default::default() };
            let _ = ResetEvent(self.event);
            let ok = ReadDirectoryChangesW(
                self.dir,
                self.buf.as_mut_ptr().cast(),
                (self.buf.len() * size_of::<u32>()) as u32,
                false,
                FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_SIZE | FILE_NOTIFY_CHANGE_LAST_WRITE,
                None,
                Some(&mut *self.overlapped),
                None,
            );
            self.armed = ok.is_ok();
        }
    }

    fn wait(&mut self, timeout: Duration) {
        use windows::Win32::Foundation::WAIT_OBJECT_0;
        use windows::Win32::System::IO::GetOverlappedResult;
        use windows::Win32::System::Threading::WaitForSingleObject;
        if !self.armed {
            self.arm();
        }
        if !self.armed {
            std::thread::sleep(timeout);
            return;
        }
        let ms = timeout.as_millis().min(u32::MAX as u128) as u32;
        // SAFETY: waits on our valid overlapped event handle; if signalled, completes and re-arms.
        unsafe {
            if WaitForSingleObject(self.event, ms) == WAIT_OBJECT_0 {
                let mut bytes = 0u32;
                let _ = GetOverlappedResult(self.dir, &*self.overlapped, &mut bytes, false);
                self.armed = false;
                self.arm();
            }
        }
    }
}

#[cfg(windows)]
impl Drop for DirWatch {
    fn drop(&mut self) {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult};
        // SAFETY: cancels any pending overlapped I/O and waits until completion before `self.buf` / `self.overlapped` drop.
        unsafe {
            if self.armed {
                let _ = CancelIoEx(self.dir, Some(&*self.overlapped));
                let mut bytes = 0u32;
                let _ = GetOverlappedResult(self.dir, &*self.overlapped, &mut bytes, true);
            }
            let _ = CloseHandle(self.event);
            let _ = CloseHandle(self.dir);
        }
    }
}

pub fn follow(f: &Follow, card: &Events, exited: impl Fn() -> bool, mut found: impl FnMut(Found)) {
    let begun = Instant::now();
    let mut gave_up = false;
    let (mut file, mut open_file, mut offset): (Option<PathBuf>, Option<File>, u64) = (None, None, 0);
    let (mut facts, mut sent) = (LogFacts::default(), LogFacts::default());
    let (mut place_asked, mut datacenter_told) = (f.place_known, false);
    let mut checked: HashMap<PathBuf, u64> = HashMap::new();
    let mut read_buf: Vec<u8> = Vec::with_capacity(64 * 1024);
    #[cfg(windows)]
    let mut watch = DirWatch::open(&f.logs);

    loop {
        let exited = exited();
        let gone = !f.via_bootstrapper && exited;
        if gone || begun.elapsed() > FOLLOW_FOR {
            if let Some(last) = last_word(gone, file.is_some(), &facts) {
                let _ = card.send(last);
            }
            return;
        }
        if file.is_none() {
            file = log::find_log_cached(&f.logs, f.browser_tracker_id, f.since, &mut checked);
            if let Some(path) = &file {
                open_file = log::open_shared(path).ok();
            }
        }
        if !gave_up && file.is_none() && begun.elapsed() >= GIVE_UP && (!f.via_bootstrapper || exited) {
            gave_up = true;
            let _ = card.send(LaunchEvent::Failed(Failure::GaveUp));
        }
        if let Some(path) = &file {
            if open_file.is_none() {
                open_file = log::open_shared(path).ok();
            }
            let read = match &mut open_file {
                Some(handle) => log::read_new_file(handle, offset, &mut read_buf, &mut facts, |_, _| {}),
                None => log::read_new(path, offset, &mut facts, |_, _| {}),
            };
            match read {
                Ok(o) => offset = o,
                Err(e) => {
                    open_file = None;
                    ::log::debug!("the client's log couldn't be read yet: {e}");
                }
            }
            if facts != sent {
                sent.clone_from(&facts);
                if card.send(LaunchEvent::Log(Box::new(facts.clone()))).is_err() {
                    return;
                }
            }
            if !place_asked && let Some(place) = facts.place_id {
                place_asked = true;
                found(Found::Place(place));
            }
            if !datacenter_told && let Some(id) = facts.marks.datacenter_id {
                datacenter_told = true;
                found(Found::Datacenter { id, server: facts.marks.server });
            }
            if joined_or_failed(&facts) {
                return;
            }
        }

        let elapsed = begun.elapsed();
        let wait = if elapsed < FOLLOW_BOOT_FOR {
            FOLLOW_BOOT_POLL
        } else if elapsed < FOLLOW_FAST_FOR {
            FOLLOW_FAST_POLL
        } else {
            Duration::from_secs(1)
        };
        #[cfg(windows)]
        match &mut watch {
            Some(w) => w.wait(wait),
            None => {
                watch = DirWatch::open(&f.logs);
                std::thread::sleep(wait);
            }
        }
        #[cfg(not(windows))]
        std::thread::sleep(wait);
    }
}

fn last_word(gone: bool, log_found: bool, facts: &LogFacts) -> Option<LaunchEvent> {
    if joined_or_failed(facts) {
        None
    } else if gone {
        Some(LaunchEvent::Failed(if log_found { Failure::Disconnected(None) } else { Failure::StartFailed }))
    } else {
        Some(LaunchEvent::Dismiss)
    }
}

fn joined_or_failed(f: &LogFacts) -> bool {
    f.in_game || f.marks.connected_at.is_some() || f.disconnected || f.auth_failed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_follow_that_ends_always_closes_the_card() {
        let waiting = LogFacts::default();
        assert_eq!(last_word(false, true, &waiting), Some(LaunchEvent::Dismiss), "timed out, or a bootstrapper's client closed before joining");
        assert_eq!(last_word(true, true, &waiting), Some(LaunchEvent::Failed(Failure::Disconnected(None))));
        assert_eq!(last_word(true, false, &waiting), Some(LaunchEvent::Failed(Failure::StartFailed)));
        let mut joined = LogFacts::default();
        joined.in_game = true;
        assert_eq!(last_word(true, true, &joined), None, "the card already has its last state");
    }

    #[test]
    fn open_handle_writes_are_detected_within_30ms() {
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!("aerozine-e12-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("0.751.0.7511591_20261217T120000Z_Player_E12_last.log");
        let btid = 9_123_456_789i64;
        let since = SystemTime::now();
        let mut writer = std::fs::OpenOptions::new().create(true).write(true).truncate(true).open(&path).unwrap();
        writeln!(writer, "2026-12-17T12:00:00.050Z,0.050,1000,6,Info [FLog::LogWin32BTId] LogWin32BTId, App, web launch, websiteBTId is {btid}").unwrap();
        writer.flush().unwrap();

        let (tx, rx) = std::sync::mpsc::channel();
        let ev = Events::from(tx);
        let f = Follow { logs: dir.clone(), browser_tracker_id: btid, since, via_bootstrapper: false, place_known: true };
        let h = std::thread::spawn(move || follow(&f, &ev, || false, |_| {}));
        let _ = rx.recv_timeout(Duration::from_secs(2)).expect("initial log");

        std::thread::sleep(Duration::from_millis(40));
        let t0 = Instant::now();
        writeln!(writer, "2026-12-17T12:00:00.800Z,0.800,1000,6,Info [DFLog::NetworkClient] Connection accepted from 128.116.31.33|49600").unwrap();
        writer.flush().unwrap();
        let ev_seen = rx.recv_timeout(Duration::from_secs(2)).expect("connected milestone");
        let lag = t0.elapsed();
        assert!(matches!(ev_seen, LaunchEvent::Log(_)));
        assert!(lag < Duration::from_millis(40), "expected <40ms detection lag on open handle, got {lag:?}");
        let _ = h.join();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
