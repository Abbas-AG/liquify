//! Single instance: the first Liquify listens on a Unix socket in
//! `$XDG_RUNTIME_DIR`; a second launch asks it to raise its window and exits.
//!
//! Unless the second is newer (an update was installed while Liquify ran, or a newer
//! liquify.exe was downloaded and opened): then the running one is asked to quit and the new
//! one starts in its place, so opening Liquify opens the new version. A running Liquify
//! that knows this (0.4.1 on) answers `leaving` when the launch's `version` is newer; an
//! older one is found out by what it runs (Linux: its program file was replaced; Windows:
//! the version it set itself up as) and told `control quit`. `--after-update` (the restart
//! after Update) always takes over.

use super::{SysCmd, SysTx};
use std::io::Write;
use std::path::PathBuf;
#[cfg(unix)]
use tokio::net::UnixListener as Listener;
#[cfg(windows)]
use tokio::net::TcpListener as Listener;

/// Tells the running Liquify `what` (`quit`, `play-pause`…), if one runs.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn control(what: &str) -> bool {
    connect().is_some_and(|mut s| s.write_all(format!("control {what}\n").as_bytes()).is_ok())
}

/// The running Liquify, if there's one.
#[cfg(unix)]
fn connect() -> Option<std::os::unix::net::UnixStream> {
    std::os::unix::net::UnixStream::connect(socket_path()).ok()
}
/// Windows: a port of this computer's own, named in a file only this user reads, with a
/// word that goes first (other programs can reach the port, not the file).
#[cfg(windows)]
fn connect() -> Option<std::net::TcpStream> {
    // (None runs: a file left by one that crashed may name a port another program has now.)
    let other = other()?;
    for _ in 0..60 {
        if let Some(s) = connect_now() {
            return Some(s);
        }
        // The one that had the name has ended (closed a moment ago, and opened again).
        if ended(other, 100) {
            return None;
        }
    }
    None
}

/// Several starts at once (several files opened from Explorer: one each): the first takes
/// this name for as long as it runs, the others wait for its port instead of opening windows
/// of their own. None: this is the first; else the name, to wait for.
#[cfg(windows)]
fn other() -> Option<windows::Win32::Foundation::HANDLE> {
    use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, HANDLE};
    static OTHER: std::sync::OnceLock<isize> = std::sync::OnceLock::new();
    let name = *OTHER.get_or_init(|| unsafe {
        match windows::Win32::System::Threading::CreateMutexW(None, true, windows::core::w!("Local\\LiquifyFrozen")) {
            Ok(h) if GetLastError() == ERROR_ALREADY_EXISTS => h.0 as isize,
            Ok(_) => 0,
            // (Run as administrator, it has a name this one can't touch: -1, this program
            // itself, which never ends while it waits.)
            Err(_) => -1,
        }
    });
    (name != 0).then_some(HANDLE(name as _))
}

/// The other Liquify has ended, within `ms`; its name is this one's now. (Up to 0.9.0 it only
/// had the name, and didn't hold it: true at once.)
#[cfg(windows)]
fn ended(other: windows::Win32::Foundation::HANDLE, ms: u32) -> bool {
    unsafe { windows::Win32::System::Threading::WaitForSingleObject(other, ms) != windows::Win32::Foundation::WAIT_TIMEOUT }
}

#[cfg(windows)]
fn connect_now() -> Option<std::net::TcpStream> {
    let file = std::fs::read_to_string(socket_path()).ok()?;
    let (port, word) = file.split_once(' ')?;
    let mut s = std::net::TcpStream::connect_timeout(&(std::net::Ipv4Addr::LOCALHOST, port.parse().ok()?).into(), std::time::Duration::from_millis(500)).ok()?;
    writeln!(s, "{word}").ok()?;
    Some(s)
}

#[cfg(unix)]
fn bind(path: &std::path::Path) -> std::io::Result<(Listener, String)> {
    Ok((Listener::bind(path)?, String::new()))
}
#[cfg(windows)]
fn bind(path: &std::path::Path) -> std::io::Result<(Listener, String)> {
    let l = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
    l.set_nonblocking(true)?;
    let word = format!("{:032x}", rand::random::<u128>());
    std::fs::write(path, format!("{} {word}", l.local_addr()?.port()))?;
    Ok((Listener::from_std(l)?, word))
}

#[cfg(windows)]
pub fn socket_path() -> PathBuf {
    let dir = crate::core::config::data_dir();
    let _ = std::fs::create_dir_all(&dir);
    dir.join("instance")
}
#[cfg(unix)]
pub fn socket_path() -> PathBuf {
    let mut dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    // In a Flatpak each launch gets a runtime directory of its own; its
    // app/<ID> directory is the one every launch of the app shares.
    if let Some(id) = super::sandbox::flatpak_id() {
        let shared = dir.join("app").join(id);
        if shared.is_dir() {
            dir = shared;
        }
    }
    // LIQUIFY_INSTANCE lets a second, separate instance run (development/testing).
    let suffix = std::env::var("LIQUIFY_INSTANCE").map(|s| format!("-{}", s.replace(['/', '.'], "_"))).unwrap_or_default();
    dir.join(format!("liquify-{}{suffix}.sock", unsafe { libc::getuid() }))
}

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// True if another instance was found and asked to show itself and to play `files` (if
/// any). False when there is none, or when an older one gave way to this one (see the top
/// of this file): this one then starts as the first.
pub fn signal_existing(files: &[String], uri: Option<&str>) -> bool {
    let Some(mut s) = connect() else { return false };
    // A playback control from the launcher's menu (`--play-pause`…)
    // acts without bringing the window up.
    if let Some(c) = control_arg() {
        return s.write_all(format!("control {c}\n").as_bytes()).is_ok();
    }
    if std::env::args().any(|a| a == "--after-update") || older_one_runs(&s) {
        log::info!("an older Liquify is running: it makes way for {VERSION}");
        let _ = s.write_all(b"control quit\n");
        drop(s);
        return !gone();
    }
    let mut msg = format!("raise\nversion {VERSION}\n");
    for f in files {
        msg.push_str(&format!("open {f}\n"));
    }
    if let Some(u) = uri {
        msg.push_str(&format!("uri {u}\n"));
    }
    if s.write_all(msg.as_bytes()).is_err() {
        return false;
    }
    // Its answer: `leaving` (it's older and quits for this one), or anything else.
    let _ = s.shutdown(std::net::Shutdown::Write);
    let _ = s.set_read_timeout(Some(std::time::Duration::from_millis(1500)));
    let mut reply = String::new();
    let _ = std::io::Read::read_to_string(&mut s, &mut reply);
    if reply.trim() == "leaving" {
        log::info!("the running Liquify is older: it makes way for {VERSION}");
        return !gone();
    }
    true
}

/// Waits (up to 10 s) for the running Liquify to have quit; false if it's still there.
pub(super) fn gone() -> bool {
    for _ in 0..70 {
        std::thread::sleep(std::time::Duration::from_millis(150));
        #[cfg(unix)]
        let there = std::os::unix::net::UnixStream::connect(socket_path()).is_ok();
        #[cfg(windows)]
        let there = connect_now().is_some();
        if !there {
            #[cfg(windows)]
            if let Some(o) = other() {
                ended(o, 1000);
            }
            return true;
        }
    }
    false
}

/// The running Liquify (on the other end of `s`) is an older one that can't say so itself:
/// its program file was replaced by an update since it started.
#[cfg(target_os = "linux")]
fn older_one_runs(s: &std::os::unix::net::UnixStream) -> bool {
    use std::os::fd::AsRawFd;
    // SAFETY: a plain struct read into by getsockopt, with its size.
    let mut cred: libc::ucred = unsafe { std::mem::zeroed() };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    let ok = unsafe { libc::getsockopt(s.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERCRED, (&raw mut cred).cast(), &mut len) } == 0;
    ok && cred.pid > 0 && cred.pid as u32 != std::process::id() && std::fs::read_link(format!("/proc/{}/exe", cred.pid)).is_ok_and(|p| p.to_string_lossy().ends_with(" (deleted)"))
}

/// The running Liquify is an older one that can't say so itself: the version Liquify last
/// set itself up as (each start does) is older than this one.
#[cfg(windows)]
fn older_one_runs(_: &std::net::TcpStream) -> bool {
    super::windows_install::installed_version().is_some_and(|v| super::update::newer(VERSION, &v))
}

#[cfg(not(any(target_os = "linux", windows)))]
fn older_one_runs<S>(_: &S) -> bool {
    false
}

/// The playback control asked for on the command line, if any: the
/// desktop file's actions (Play/Pause, Next, Previous in a launcher's or
/// taskbar's menu).
pub fn control_arg() -> Option<&'static str> {
    std::env::args().skip(1).find_map(|a| match a.as_str() {
        "--play-pause" => Some("play-pause"),
        "--next" => Some("next"),
        "--previous" => Some("previous"),
        _ => None,
    })
}

/// Parse the activation message from a second launch.
pub fn parse_message(msg: &str) -> Vec<SysCmd> {
    if let Some(c) = msg.lines().find_map(|l| l.strip_prefix("control ")) {
        return match c.trim() {
            "play-pause" => vec![SysCmd::Toggle],
            "next" => vec![SysCmd::Next],
            "previous" => vec![SysCmd::Prev],
            "quit" => vec![SysCmd::Quit],
            _ => vec![],
        };
    }
    let mut out = vec![SysCmd::Raise];
    let files: Vec<String> = msg.lines().filter_map(|l| l.strip_prefix("open ")).map(str::to_string).collect();
    if !files.is_empty() {
        out.push(SysCmd::Open(files));
    }
    if let Some(u) = msg.lines().filter_map(|l| l.strip_prefix("uri ")).find_map(crate::core::model::parse_spotify_link) {
        out.push(SysCmd::OpenUri(u));
    }
    out
}

/// Listen for later launches (call inside the tokio runtime).
pub fn listen(tx: SysTx) {
    let path = socket_path();
    let _ = std::fs::remove_file(&path);
    let (listener, word) = match bind(&path) {
        Ok(l) => l,
        Err(e) => {
            log::warn!("single-instance socket unavailable: {e}");
            return;
        }
    };
    tokio::spawn(async move {
        use tokio::io::AsyncReadExt;
        loop {
            let Ok((mut s, _)) = listener.accept().await else { continue };
            let mut buf = Vec::new();
            let _ = tokio::time::timeout(std::time::Duration::from_secs(1), (&mut s).take(64 * 1024).read_to_end(&mut buf)).await;
            let text = String::from_utf8_lossy(&buf);
            let Some(text) = text.strip_prefix(&word) else { continue };
            // A newer Liquify was opened: this one makes way for it.
            let newer = text.lines().filter_map(|l| l.strip_prefix("version ")).any(|v| super::update::newer(v.trim(), VERSION));
            {
                use tokio::io::AsyncWriteExt;
                let _ = s.write_all(if newer { b"leaving\n" as &[u8] } else { b"ok\n" }).await;
            }
            if newer {
                log::info!("a newer Liquify was opened: this one quits for it");
                let _ = tx.send(SysCmd::Quit);
                continue;
            }
            for cmd in parse_message(text) {
                let _ = tx.send(cmd);
            }
        }
    });
}

pub fn cleanup() {
    let _ = std::fs::remove_file(socket_path());
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn activation_message() {
        assert_eq!(parse_message("raise\n"), vec![SysCmd::Raise]);
        assert_eq!(parse_message("raise\nuri spotify:album:4aawyAB9vmqN3uQ7FjRGTy\nuri evil\n"), vec![SysCmd::Raise, SysCmd::OpenUri("spotify:album:4aawyAB9vmqN3uQ7FjRGTy".into())]);
        assert_eq!(parse_message("raise\nopen /a b.flac\nopen /c.mp3\n"), vec![SysCmd::Raise, SysCmd::Open(vec!["/a b.flac".into(), "/c.mp3".into()])]);
        // The launcher menu's controls don't raise the window.
        assert_eq!(parse_message("control play-pause\n"), vec![SysCmd::Toggle]);
        assert_eq!(parse_message("control next\n"), vec![SysCmd::Next]);
        assert_eq!(parse_message("control previous\n"), vec![SysCmd::Prev]);
        assert_eq!(parse_message("control nonsense\n"), vec![]);
    }
}
