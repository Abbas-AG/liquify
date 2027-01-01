//! What Wayland gives an app no say in, asked of KWin (KDE Plasma) with a one-line script on
//! Liquify's own window (found by its process id or, in a Flatpak, another pid namespace, by
//! its app id):
//!
//! - the mini player stays in front of other windows (Slint's `always-on-top` reaches X11
//!   and Windows only);
//! - back from the mini player, the whole window comes back on the screen the mini player
//!   is on, all of it on that screen (it used to grow from the mini player's corner, onto
//!   the next screen or past the edge).

use anyhow::Result;

const NAME: &str = "liquify-window";

/// `body` run for Liquify's window (`w`).
fn script(body: &str, pid: u32, app_id: &str) -> String {
    format!("for (const w of workspace.windowList()) {{ if (w.normalWindow && (w.pid === {pid} || w.desktopFileName === {app_id:?})) {{ {body} }} }}")
}

/// The mini player in front of other windows, or not.
pub async fn keep_above(on: bool) -> Result<()> {
    run(&format!("w.keepAbove = {on};")).await
}

/// Back from the mini player: not in front any more, and `width` x `height`, centred on the
/// mini player and moved in so it's all on the screen the mini player is on.
pub async fn back_from_mini(width: u32, height: u32) -> Result<()> {
    run(&format!(
        "w.keepAbove = false; \
         const a = workspace.clientArea(KWin.PlacementArea, w); const g = w.frameGeometry; \
         const W = Math.min({width}, a.width), H = Math.min({height}, a.height); \
         const x = Math.max(a.x, Math.min(g.x + g.width / 2 - W / 2, a.x + a.width - W)); \
         const y = Math.max(a.y, Math.min(g.y + g.height / 2 - H / 2, a.y + a.height - H)); \
         w.frameGeometry = {{x: Math.round(x), y: Math.round(y), width: W, height: H}};"
    ))
    .await
}

/// Another size for the mini player: the corner nearest to a corner of its screen stays where
/// it is, and all of it on the screen.
pub async fn resize_mini(width: u32, height: u32) -> Result<()> {
    run(&format!(
        "const a = workspace.clientArea(KWin.PlacementArea, w); const g = w.frameGeometry; \
         const x = g.x + g.width / 2 > a.x + a.width / 2 ? g.x + g.width - {width} : g.x; \
         const y = g.y + g.height / 2 > a.y + a.height / 2 ? g.y + g.height - {height} : g.y; \
         w.frameGeometry = {{x: Math.round(Math.max(a.x, Math.min(x, a.x + a.width - {width}))), \
         y: Math.round(Math.max(a.y, Math.min(y, a.y + a.height - {height}))), width: {width}, height: {height}}};"
    ))
    .await
}

async fn run(body: &str) -> Result<()> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let file = dir.join(format!("{NAME}.js"));
    std::fs::write(&file, script(body, std::process::id(), super::sandbox::app_id()))?;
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
        let s = super::script("w.keepAbove = true;", 4242, "io.github.Abbas_AG.Riffle");
        assert!(s.contains("w.pid === 4242") && s.contains("w.desktopFileName === \"io.github.Abbas_AG.Riffle\"") && s.contains("w.keepAbove = true"));
    }
}
