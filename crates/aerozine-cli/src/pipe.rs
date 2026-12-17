#[cfg(windows)]
mod win {
    use std::io::{self, Read, Write};
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::time::Duration;

    use md5::{Digest, Md5};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
    use windows::Win32::Foundation::{CloseHandle, HANDLE, HLOCAL, LocalFree};
    use windows::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows::Win32::Security::{GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser};
    use windows::Win32::System::Pipes::{GetNamedPipeServerProcessId, WaitNamedPipeW};
    use windows::Win32::System::Threading::{
        GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    };
    use windows::core::{HSTRING, PWSTR};

    const MAX_MSG: usize = 8192 + 16;
    const MAX_REPLY: u64 = 256;
    const CLIENT_TIMEOUT: Duration = Duration::from_millis(200);
    const BUSY_WAIT_MS: u32 = 200;
    const ERROR_FILE_NOT_FOUND: i32 = 2;
    const ERROR_PIPE_BUSY: i32 = 231;
    const SECURITY_SQOS_PRESENT: u32 = 0x0010_0000;
    const SECURITY_IDENTIFICATION: u32 = 0x0001_0000;
    const OK: &str = "ok";

    #[derive(Debug, PartialEq, Eq)]
    pub enum Sent {
        Delivered,
        NoServer,
        TimedOut,
        Refused(String),
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub enum Command {
        Launch(String),
        Quit,
        Ping,
    }

    pub fn pipe_name(data_dir: &Path, exe: &Path) -> String {
        let mut h = Md5::new();
        let user = std::env::var("USERNAME").unwrap_or_default().to_ascii_lowercase();
        for part in [
            user,
            data_dir.display().to_string().to_ascii_lowercase(),
            exe.display().to_string().to_ascii_lowercase(),
        ] {
            h.update(part.as_bytes());
            h.update([0]);
        }
        let digest = h.finalize();
        let mut hex = String::with_capacity(16);
        for b in &digest[..8] {
            use std::fmt::Write;
            let _ = write!(hex, "{b:02x}");
        }
        format!(r"\\.\pipe\aerozine-launch-{hex}")
    }

    pub fn send_command(name: &str, cmd: &Command, own_exe: &Path) -> Sent {
        let payload = match cmd {
            Command::Launch(uri) => {
                if aerozine::uri::classify(uri).is_none() {
                    return Sent::Refused("rejected invalid URI".into());
                }
                format!("L:{uri}")
            }
            Command::Quit => "Q".into(),
            Command::Ping => "P".into(),
        };
        send_raw(name, &payload, own_exe)
    }

    fn send_raw(name: &str, payload: &str, own_exe: &Path) -> Sent {
        let mut pipe = match connect(name) {
            Ok(p) => p,
            Err(e) if e.raw_os_error() == Some(ERROR_FILE_NOT_FOUND) => return Sent::NoServer,
            Err(e) => return Sent::Refused(e.to_string()),
        };
        if !served_by(&pipe, own_exe) {
            return Sent::Refused("launch pipe server binary mismatch".into());
        }
        let payload = payload.to_owned();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(exchange(&mut pipe, &payload));
        });
        match rx.recv_timeout(CLIENT_TIMEOUT) {
            Ok(Ok(reply)) if reply == OK => Sent::Delivered,
            Ok(Ok(reply)) => Sent::Refused(reply),
            Ok(Err(e)) => Sent::Refused(e.to_string()),
            Err(_) => Sent::TimedOut,
        }
    }

    fn connect(name: &str) -> io::Result<std::fs::File> {
        let open = || {
            std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .custom_flags(SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION)
                .open(name)
        };
        match open() {
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) => {
                // SAFETY: `name` HSTRING lives across WaitNamedPipeW.
                let _ = unsafe { WaitNamedPipeW(&HSTRING::from(name), BUSY_WAIT_MS) };
                open()
            }
            r => r,
        }
    }

    fn served_by(pipe: &std::fs::File, own_exe: &Path) -> bool {
        let mut pid = 0u32;
        // SAFETY: `pipe` is an open pipe client handle for this call.
        if unsafe { GetNamedPipeServerProcessId(HANDLE(pipe.as_raw_handle()), &mut pid) }.is_err() {
            return false;
        }
        exe_path(pid).is_some_and(|p| p.as_os_str().eq_ignore_ascii_case(own_exe.as_os_str()))
    }

    fn exe_path(pid: u32) -> Option<PathBuf> {
        // SAFETY: opens process with minimal query right and closes handle immediately.
        let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        // SAFETY: `h` is a valid process handle; `buf` holds `len` UTF-16 code units.
        let ok = unsafe { QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len) };
        // SAFETY: closes handle opened above.
        unsafe {
            let _ = CloseHandle(h);
        }
        ok.ok()?;
        Some(PathBuf::from(String::from_utf16_lossy(&buf[..len as usize])))
    }

    fn exchange(pipe: &mut std::fs::File, payload: &str) -> io::Result<String> {
        let mut msg = Vec::with_capacity(4 + payload.len());
        msg.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        msg.extend_from_slice(payload.as_bytes());
        pipe.write_all(&msg)?;
        let mut reply = Vec::new();
        match pipe.take(MAX_REPLY).read_to_end(&mut reply) {
            Err(e) if reply.is_empty() => Err(e),
            _ => Ok(String::from_utf8_lossy(&reply).into_owned()),
        }
    }

    pub fn listen(name: &str, first: bool) -> io::Result<NamedPipeServer> {
        let sid = user_sid().ok_or_else(|| io::Error::other("current user SID unreadable"))?;
        let sddl = HSTRING::from(format!("D:P(A;;GA;;;{sid})"));
        let mut sd = PSECURITY_DESCRIPTOR::default();
        // SAFETY: converts SDDL string into a security descriptor freed via LocalFree below.
        unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(&sddl, SDDL_REVISION_1, &mut sd, None) }
            .map_err(io::Error::other)?;
        let mut attrs = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.0,
            bInheritHandle: false.into(),
        };
        let mut opts = ServerOptions::new();
        opts.first_pipe_instance(first).reject_remote_clients(true);
        // SAFETY: `attrs` and `sd` outlive `create_with_security_attributes_raw`.
        let server = unsafe { opts.create_with_security_attributes_raw(name, (&raw mut attrs).cast()) };
        // SAFETY: frees security descriptor allocated by ConvertStringSecurityDescriptorToSecurityDescriptorW.
        unsafe {
            LocalFree(Some(HLOCAL(sd.0)));
        }
        server
    }

    fn user_sid() -> Option<String> {
        let mut token = HANDLE::default();
        // SAFETY: opens current process token for reading; closed below.
        unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) }.ok()?;
        let mut len = 0u32;
        // SAFETY: queries required buffer size into `len`.
        let _ = unsafe { GetTokenInformation(token, TokenUser, None, 0, &mut len) };
        let mut buf = vec![0u64; (len as usize).div_ceil(8)];
        // SAFETY: `buf` is 8-byte aligned and holds at least `len` bytes.
        let read = unsafe { GetTokenInformation(token, TokenUser, Some(buf.as_mut_ptr().cast()), len, &mut len) };
        // SAFETY: closes token handle.
        unsafe {
            let _ = CloseHandle(token);
        }
        read.ok()?;
        // SAFETY: `buf` contains a valid TOKEN_USER structure.
        let user = unsafe { &*buf.as_ptr().cast::<TOKEN_USER>() };
        let mut text = PWSTR::null();
        // SAFETY: converts SID to string allocated by OS, freed via LocalFree below.
        unsafe { ConvertSidToStringSidW(user.User.Sid, &mut text) }.ok()?;
        // SAFETY: `text` is a valid NUL-terminated UTF-16 string.
        let sid = unsafe { text.to_string() }.ok();
        // SAFETY: frees string allocated by ConvertSidToStringSidW.
        unsafe {
            LocalFree(Some(HLOCAL(text.0.cast())));
        }
        sid
    }

    pub async fn serve_loop<F>(name: String, first: NamedPipeServer, on_cmd: Arc<F>)
    where
        F: Fn(Command) + Send + Sync + 'static,
    {
        let mut server = first;
        loop {
            if let Err(e) = server.connect().await {
                log::warn!("pipe server stopped: {e}");
                return;
            }
            let next = match listen(&name, false) {
                Ok(n) => n,
                Err(e) => {
                    log::warn!("pipe listener failed: {e}");
                    return;
                }
            };
            let conn = std::mem::replace(&mut server, next);
            let handler = on_cmd.clone();
            tokio::spawn(async move {
                handle_conn(conn, handler).await;
            });
        }
    }

    async fn handle_conn<F>(mut conn: NamedPipeServer, on_cmd: Arc<F>)
    where
        F: Fn(Command) + Send + Sync + 'static,
    {
        let reply = match tokio::time::timeout(Duration::from_secs(2), read_cmd(&mut conn)).await {
            Ok(Ok(cmd)) => {
                on_cmd(cmd);
                OK.to_owned()
            }
            Ok(Err(why)) => why,
            Err(_) => "timed out".to_owned(),
        };
        let _ = conn.write_all(reply.as_bytes()).await;
        let _ = conn.flush().await;
    }

    async fn read_cmd(conn: &mut NamedPipeServer) -> Result<Command, String> {
        let len = conn.read_u32_le().await.map_err(|e| e.to_string())? as usize;
        if len == 0 || len > MAX_MSG {
            return Err("invalid message size".into());
        }
        let mut buf = vec![0u8; len];
        conn.read_exact(&mut buf).await.map_err(|e| e.to_string())?;
        let text = String::from_utf8(buf).map_err(|_| "non-utf8 message".to_owned())?;
        if text == "Q" {
            return Ok(Command::Quit);
        }
        if text == "P" {
            return Ok(Command::Ping);
        }
        if let Some(uri) = text.strip_prefix("L:") {
            aerozine::uri::classify(uri).ok_or_else(|| "invalid launch URI".to_owned())?;
            return Ok(Command::Launch(uri.to_owned()));
        }
        Err("unknown pipe command".into())
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::sync::Mutex;

        #[tokio::test]
        async fn e1_e3_e4_e5_pipe_security_and_timeout_contracts() {
            let exe = std::env::current_exe().unwrap();
            let dir = std::env::temp_dir().join(format!("aerozine-pipe-e2e-{}", std::process::id()));
            let name = pipe_name(&dir, &exe);
            let good = "roblox-player:1+launchmode:play+gameinfo:abc+browsertrackerid:7".to_owned();

            assert_eq!(send_command(&name, &Command::Launch(good.clone()), &exe), Sent::NoServer);

            let first = listen(&name, true).unwrap();
            assert!(listen(&name, true).is_err(), "E3: second first_pipe_instance must fail");

            let seen: Arc<Mutex<Vec<Command>>> = Arc::new(Mutex::new(Vec::new()));
            let seen_c = seen.clone();
            let server_task = tokio::spawn(serve_loop(
                name.clone(),
                first,
                Arc::new(move |cmd| {
                    seen_c.lock().unwrap().push(cmd);
                }),
            ));

            // E1: malicious URI rejected before sending
            assert!(matches!(
                send_command(&name, &Command::Launch("roblox-player:1+launchmode:play&calc".into()), &exe),
                Sent::Refused(_)
            ));

            // E4: mismatched executable path refused
            assert!(matches!(
                send_command(&name, &Command::Launch(good.clone()), Path::new(r"C:\other\fake.exe")),
                Sent::Refused(_)
            ));

            // Valid launch delivered cleanly
            let res = tokio::task::spawn_blocking({
                let name = name.clone();
                let good = good.clone();
                let exe = exe.clone();
                move || send_command(&name, &Command::Launch(good), &exe)
            })
            .await
            .unwrap();
            assert_eq!(res, Sent::Delivered);
            assert_eq!(seen.lock().unwrap().as_slice(), &[Command::Launch(good)]);
            server_task.abort();

            // E5: stalled pipe server times out cleanly at <= 200ms
            let stall_name = format!("{name}-stall");
            let stall_srv = listen(&stall_name, true).unwrap();
            let stall_task = tokio::spawn(async move {
                let _ = stall_srv.connect().await;
                tokio::time::sleep(Duration::from_secs(5)).await;
            });
            let t0 = std::time::Instant::now();
            let stalled = tokio::task::spawn_blocking({
                let stall_name = stall_name.clone();
                let exe = exe.clone();
                move || send_command(&stall_name, &Command::Ping, &exe)
            })
            .await
            .unwrap();
            assert_eq!(stalled, Sent::TimedOut);
            assert!(t0.elapsed() < Duration::from_millis(600), "stalled daemon took too long: {:?}", t0.elapsed());
            stall_task.abort();
        }
    }
}

#[cfg(windows)]
pub use win::*;
