//! Single instance: the first Liquify listens on a Unix socket in
//! `$XDG_RUNTIME_DIR`; a second launch asks it to raise its window and exits.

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
    // Several starts at once (several files opened from Explorer: one each): the first
    // takes this name, the others wait for its port instead of opening windows of their own.
    use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
    use windows::Win32::System::Threading::CreateMutexW;
    static FIRST: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let first = *FIRST.get_or_init(|| unsafe {
        // (Kept for as long as Liquify runs.)
        let made = CreateMutexW(None, false, windows::core::w!("Local\\LiquifyFrozen"));
        made.is_ok() && GetLastError() != ERROR_ALREADY_EXISTS
    });
    for _ in 0..if first { 1 } else { 60 } {
        if let Some(s) = connect_now() {
            return Some(s);
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    None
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

/// True if another instance was found; it is asked to show itself and to
/// play `files` (if any).
pub fn signal_existing(files: &[String], uri: Option<&str>) -> bool {
    match connect() {
        Some(mut s) => {
            // A playback control from the launcher's menu (`--play-pause`…)
            // acts without bringing the window up.
            if let Some(c) = control_arg() {
                return s.write_all(format!("control {c}\n").as_bytes()).is_ok();
            }
            let mut msg = String::from("raise\n");
            for f in files {
                msg.push_str(&format!("open {f}\n"));
            }
            if let Some(u) = uri {
                msg.push_str(&format!("uri {u}\n"));
            }
            s.write_all(msg.as_bytes()).is_ok()
        }
        None => false,
    }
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
