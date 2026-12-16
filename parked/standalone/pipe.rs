use std::io::{Read, Write};
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use sha2::{Digest, Sha256};
use tauri::AppHandle;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::windows::named_pipe::NamedPipeServer;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Pipes::{GetNamedPipeServerProcessId, WaitNamedPipeW};
use windows::core::HSTRING;

use crate::vault::Secret;

const MAX_LINK: usize = 8192;
const MAX_REPLY: u64 = 512;
const REPLY_WAIT: Duration = Duration::from_secs(2);
const BUSY_WAIT_MS: u32 = 500;
const ERROR_FILE_NOT_FOUND: i32 = 2;
const ERROR_PIPE_BUSY: i32 = 231;
const OK: &str = "ok";

pub fn name(data_dir: &Path, exe: &Path) -> String {
    let mut h = Sha256::new();
    let user = std::env::var("USERNAME").unwrap_or_default();
    for part in [user, data_dir.display().to_string().to_lowercase(), exe.display().to_string().to_lowercase()] {
        h.update(part);
        h.update([0]);
    }
    format!(r"\\.\pipe\roalt-launch-{}", &hex::encode(h.finalize())[..16])
}

#[derive(Debug, PartialEq, Eq)]
pub enum Sent {
    Delivered,
    NoServer,
    MaybeDelivered,
    Refused(String),
}

pub fn send(name: &str, link: &str, own_exe: &Path) -> Sent {
    let mut pipe = match connect(name) {
        Ok(p) => p,
        Err(e) if e.raw_os_error() == Some(ERROR_FILE_NOT_FOUND) => return Sent::NoServer,
        Err(e) => return Sent::Refused(e.to_string()),
    };
    if !served_by(&pipe, own_exe) {
        return Sent::Refused("another program serves RoALT's launch pipe".into());
    }
    let link = link.to_owned();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || _ = tx.send(exchange(&mut pipe, &link)));
    match rx.recv_timeout(REPLY_WAIT) {
        Ok(Ok(reply)) if reply == OK => Sent::Delivered,
        Ok(Ok(reply)) => Sent::Refused(reply),
        Ok(Err(e)) => Sent::Refused(e.to_string()),
        Err(_) => Sent::MaybeDelivered,
    }
}

fn connect(name: &str) -> std::io::Result<std::fs::File> {
    let open = || std::fs::OpenOptions::new().read(true).write(true).open(name);
    match open() {
        Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) => {
            // SAFETY: `name` lives for the call.
            let _ = unsafe { WaitNamedPipeW(&HSTRING::from(name), BUSY_WAIT_MS) };
            open()
        }
        r => r,
    }
}

fn served_by(pipe: &std::fs::File, own_exe: &Path) -> bool {
    let mut pid = 0u32;
    // SAFETY: `pipe` is an open pipe client handle for the duration of the call.
    let read = unsafe { GetNamedPipeServerProcessId(HANDLE(pipe.as_raw_handle()), &mut pid) };
    read.is_ok() && crate::instances::process::exe_path(pid).is_some_and(|p| super::client::same_path(&p, own_exe))
}

fn exchange(pipe: &mut std::fs::File, link: &str) -> std::io::Result<String> {
    let mut msg = Vec::with_capacity(4 + link.len());
    msg.extend_from_slice(&(link.len() as u32).to_le_bytes());
    msg.extend_from_slice(link.as_bytes());
    pipe.write_all(&msg)?;
    let mut reply = Vec::new();
    match pipe.take(MAX_REPLY).read_to_end(&mut reply) {
        Err(e) if reply.is_empty() => Err(e),
        _ => Ok(String::from_utf8_lossy(&reply).into_owned()),
    }
}

struct Inbox {
    app: Option<AppHandle>,
    links: Vec<Secret>,
}

static INBOX: Mutex<Inbox> = Mutex::new(Inbox { app: None, links: Vec::new() });

pub fn serve(name: &str) -> std::io::Result<()> {
    let name = name.to_owned();
    let first = tauri::async_runtime::block_on(async { crate::mcp::listen(&name, true) })?;
    tauri::async_runtime::spawn(run(name, first));
    Ok(())
}

pub fn attach(app: &AppHandle) {
    let waiting = {
        let mut inbox = INBOX.lock().unwrap_or_else(|e| e.into_inner());
        inbox.app = Some(app.clone());
        std::mem::take(&mut inbox.links)
    };
    for link in waiting {
        open(app, &link);
    }
}

async fn run(name: String, mut server: NamedPipeServer) {
    loop {
        if let Err(e) = server.connect().await {
            return log::warn!("launch pipe stopped: {e}");
        }
        let next = match crate::mcp::listen(&name, false) {
            Ok(n) => n,
            Err(e) => return log::warn!("launch pipe stopped: {e}"),
        };
        tauri::async_runtime::spawn(answer(std::mem::replace(&mut server, next)));
    }
}

async fn answer(mut conn: NamedPipeServer) {
    let reply = match tokio::time::timeout(REPLY_WAIT, read_link(&mut conn)).await {
        Ok(Ok(link)) => {
            deliver(link);
            OK.to_owned()
        }
        Ok(Err(why)) => why,
        Err(_) => "timed out".to_owned(),
    };
    if let Err(e) = conn.write_all(reply.as_bytes()).await {
        log::debug!("launch pipe: reply not sent: {e}");
    }
    let _ = conn.flush().await;
}

async fn read_link(conn: &mut NamedPipeServer) -> Result<Secret, String> {
    let len = conn.read_u32_le().await.map_err(|e| e.to_string())? as usize;
    if len > MAX_LINK {
        return Err("link too long".into());
    }
    let mut buf = vec![0; len];
    conn.read_exact(&mut buf).await.map_err(|e| e.to_string())?;
    let link = String::from_utf8(buf).map_err(|_| "link isn't text".to_owned())?;
    super::links::launch_link(&link).ok_or("not a game launch link")?;
    Ok(Secret::new(link))
}

fn deliver(link: Secret) {
    let mut inbox = INBOX.lock().unwrap_or_else(|e| e.into_inner());
    match inbox.app.clone() {
        Some(app) => {
            drop(inbox);
            open(&app, &link);
        }
        None => inbox.links.push(link),
    }
}

fn open(app: &AppHandle, link: &Secret) {
    log::info!("launch pipe: a roblox-player: link came from a second start");
    if crate::commands::open_link(app, [link.expose().to_owned()]) {
        crate::tray::show_main(app);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_install_and_data_folder_gets_its_own_pipe() {
        let (a, b) = (Path::new(r"C:\Data"), Path::new(r"C:\Other"));
        let (x, y) = (Path::new(r"C:\RoALT\roalt.exe"), Path::new(r"C:\RoALT Indev\roalt.exe"));
        assert_eq!(name(a, x), name(Path::new(r"c:\data"), Path::new(r"C:\ROALT\ROALT.EXE")), "case doesn't matter");
        assert_ne!(name(a, x), name(b, x));
        assert_ne!(name(a, x), name(a, y));
        assert!(name(a, x).starts_with(r"\\.\pipe\roalt-launch-"));
    }

    #[test]
    fn a_link_reaches_the_first_start_and_only_one_serves() {
        let exe = std::env::current_exe().unwrap();
        let pipe = name(&std::env::temp_dir().join(uuid::Uuid::new_v4().to_string()), &exe);
        let link = "roblox-player:1+launchmode:play+gameinfo:abc+browsertrackerid:7";
        assert_eq!(send(&pipe, link, &exe), Sent::NoServer);
        serve(&pipe).unwrap();
        assert!(serve(&pipe).is_err(), "a second process can't serve the same pipe");
        assert_eq!(send(&pipe, link, &exe), Sent::Delivered);
        let waiting = INBOX.lock().unwrap().links.iter().any(|l| l.expose() == link);
        assert!(waiting, "kept until the app is ready");
        assert!(matches!(send(&pipe, "roblox-player:1+launchmode:play\"&calc", &exe), Sent::Refused(_)));
        assert!(matches!(send(&pipe, link, Path::new(r"C:\elsewhere\roalt.exe")), Sent::Refused(_)), "the server must be this exe");
    }
}
