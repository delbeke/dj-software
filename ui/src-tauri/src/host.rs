//! Starting and stopping `dj-host.exe`, which is beside this program.

use std::fs::File;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// The host's own port, as in `crates/host/src/screen.rs`.
const HOST: SocketAddr = SocketAddr::new(std::net::IpAddr::V4(Ipv4Addr::LOCALHOST), 47321);
/// Held for as long as the window is open. Nobody listens to what it says.
const WINDOW: (Ipv4Addr, u16) = (Ipv4Addr::LOCALHOST, 47323);

pub fn only_window() -> Option<TcpListener> {
    TcpListener::bind(WINDOW).ok()
}

fn running() -> bool {
    TcpStream::connect_timeout(&HOST, Duration::from_millis(300)).is_ok()
}

/// The page says so when the host does not answer, and names the log.
pub fn start() {
    if running() {
        return;
    }
    let Some(folder) = std::env::current_exe().ok().and_then(|exe| Some(exe.parent()?.to_path_buf()))
    else {
        return;
    };
    let mut command = Command::new(folder.join("dj-host.exe"));
    command.args(["screen", "--app"]).current_dir(&folder).stdin(Stdio::null());
    match log() {
        Some((out, err)) => command.stdout(out).stderr(err),
        None => command.stdout(Stdio::null()).stderr(Stdio::null()),
    };
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let _ = command.spawn();
}

/// `dj-host.log` beside the catalogue, new at every start. The folder is the
/// one of `crates/host/src/home.rs`.
fn log() -> Option<(File, File)> {
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))?;
    let folder = PathBuf::from(home).join("Music").join("DJ Library");
    std::fs::create_dir_all(&folder).ok()?;
    let out = File::create(folder.join("dj-host.log")).ok()?;
    let err = out.try_clone().ok()?;
    Some((out, err))
}

/// Ask the host to store the cues and stop, and wait until it has. One that
/// was started by hand refuses, and stays.
pub fn stop() {
    let Ok(mut stream) = TcpStream::connect_timeout(&HOST, Duration::from_millis(300)) else {
        return;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let asked = stream.write_all(
        b"POST /api/quit HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
    );
    let mut answer = [0; 12];
    if asked.is_err() || stream.read_exact(&mut answer).is_err() || !answer.ends_with(b"200") {
        return;
    }
    let started = Instant::now();
    while running() && started.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(50));
    }
}
