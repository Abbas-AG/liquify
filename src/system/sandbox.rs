//! Running inside a Flatpak. Its ID is the name the desktop knows Liquify by
//! (desktop file, icon, Wayland app ID, notifications, media controls), and
//! the few desktop tools Liquify calls (PipeWire's, pactl) run on the host
//! when the runtime doesn't have them.

use std::process::Command;
use std::sync::OnceLock;

/// The Flatpak's ID, inside one.
pub fn flatpak_id() -> Option<&'static str> {
    static ID: OnceLock<Option<String>> = OnceLock::new();
    ID.get_or_init(|| std::env::var("FLATPAK_ID").ok().filter(|s| !s.is_empty())).as_deref()
}

pub fn in_flatpak() -> bool {
    flatpak_id().is_some()
}

/// "liquify" (the package's desktop file and icon), or the Flatpak's ID.
#[cfg(not(target_os = "android"))]
pub fn app_id() -> &'static str {
    flatpak_id().unwrap_or("liquify")
}

fn in_path(prog: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(prog).is_file()))
}

/// A desktop tool. Inside a Flatpak whose runtime lacks it, it runs on the
/// host (`flatpak-spawn --host`), and ends when Liquify does (`--watch-bus`).
/// Environment changes made on the returned command don't reach a host
/// program (none of Liquify's callers need them there).
pub fn command(prog: &str) -> Command {
    if in_flatpak() && !in_path(prog) {
        let mut c = Command::new("flatpak-spawn");
        c.args(["--host", "--watch-bus", prog]);
        c
    } else {
        Command::new(prog)
    }
}
