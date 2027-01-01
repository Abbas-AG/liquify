//! System tray (StatusNotifierItem — native on KDE Plasma).

use super::{SysCmd, SysTx};
use ksni::menu::StandardItem;
use ksni::{MenuItem, Tray, TrayMethods};

pub struct LiquifyTray {
    tx: SysTx,
    pub playing: bool,
    pub title: String,
    pub free_plan: bool,
}

impl Tray for LiquifyTray {
    fn id(&self) -> String {
        "liquify".into()
    }
    fn title(&self) -> String {
        "Liquify".into()
    }
    fn icon_name(&self) -> String {
        super::sandbox::app_id().into()
    }
    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            title: "Liquify".into(),
            description: if self.title.is_empty() { String::new() } else { self.title.clone() },
            ..Default::default()
        }
    }
    fn activate(&mut self, _x: i32, _y: i32) {
        let _ = self.tx.send(SysCmd::ShowHide);
    }
    fn scroll(&mut self, delta: i32, _o: ksni::Orientation) {
        // Scroll on the tray icon seeks like KDE's media applet.
        let _ = self.tx.send(SysCmd::SeekBy(if delta > 0 { -5000 } else { 5000 }));
    }
    fn menu(&self) -> Vec<MenuItem<Self>> {
        let item = |label: &str, icon: &str, cmd: SysCmd| -> MenuItem<Self> {
            StandardItem {
                label: crate::core::lang::t(label),
                icon_name: icon.into(),
                activate: Box::new(move |t: &mut Self| {
                    let _ = t.tx.send(cmd.clone());
                }),
                ..Default::default()
            }
            .into()
        };
        let mut m = vec![
            item(if self.playing { "Pause" } else { "Play" }, if self.playing { "media-playback-pause" } else { "media-playback-start" }, SysCmd::Toggle),
            item("Previous", "media-skip-backward", SysCmd::Prev),
            item("Next", "media-skip-forward", SysCmd::Next),
            MenuItem::Separator,
            item("Show / Hide Liquify", "liquify", SysCmd::ShowHide),
        ];
        if self.free_plan {
            m.push(item("Show Spotify window", "internet-web-browser", SysCmd::OpenSpotifyWindow));
        }
        m.push(MenuItem::Separator);
        m.push(item("Quit", "application-exit", SysCmd::Quit));
        m
    }
}

pub async fn spawn(tx: SysTx) -> Option<ksni::Handle<LiquifyTray>> {
    // In a Flatpak, the item registers under its connection's own name: a
    // sandbox may not take an org.kde.StatusNotifierItem-… name.
    let tray = LiquifyTray { tx, playing: false, title: String::new(), free_plan: false };
    match tray.disable_dbus_name(super::sandbox::in_flatpak()).spawn().await {
        Ok(h) => Some(h),
        Err(e) => {
            log::warn!("tray unavailable: {e}");
            None
        }
    }
}
