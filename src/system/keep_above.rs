//! The mini player stays in front of other windows. Wayland gives an app no say in that (Slint's
//! `always-on-top` reaches X11 and Windows only); on KDE a one-line KWin script sets it on
//! Liquify's window, found by its process id or, in a Flatpak (another pid namespace), by its
//! app id.

use anyhow::Result;

const NAME: &str = "liquify-keep-above";

/// The script, for Liquify's own window.
fn script(on: bool, pid: u32, app_id: &str) -> String {
    format!("for (const w of workspace.windowList()) {{ if (w.normalWindow && (w.pid === {pid} || w.desktopFileName === {app_id:?})) w.keepAbove = {on}; }}")
}

pub async fn set(on: bool) -> Result<()> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let file = dir.join(format!("{NAME}.js"));
    std::fs::write(&file, script(on, std::process::id(), &super::sandbox::app_id()))?;
    let conn = zbus::Connection::session().await?;
    let scripting = zbus::Proxy::new(&conn, "org.kde.KWin", "/Scripting", "org.kde.kwin.Scripting").await?;
    // (One left loaded by a run that didn't finish would make the load fail.)
    let _: Result<bool, _> = scripting.call("unloadScript", &(NAME,)).await;
    let id: i32 = scripting.call("loadScript", &(file.to_string_lossy().as_ref(), NAME)).await?;
    let script = zbus::Proxy::new(&conn, "org.kde.KWin", format!("/Scripting/Script{id}"), "org.kde.kwin.Script").await?;
    let ran: Result<(), _> = script.call("run", &()).await;
    let _: Result<bool, _> = scripting.call("unloadScript", &(NAME,)).await;
    let _ = std::fs::remove_file(&file);
    Ok(ran?)
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_script_names_liquifys_window_only() {
        let s = super::script(true, 4242, "io.github.Abbas_AG.Riffle");
        assert!(s.contains("w.pid === 4242") && s.contains("w.desktopFileName === \"io.github.Abbas_AG.Riffle\"") && s.contains("w.keepAbove = true"));
        assert!(super::script(false, 1, "x").contains("w.keepAbove = false"));
    }
}
