//! Linux desktop integration: MPRIS (KDE media controls, media keys, lock
//! screen), StatusNotifier tray, notifications, logind sleep handling, the
//! XDG file-chooser portal and single-instance activation. Everything talks
//! D-Bus through zbus on the shared tokio runtime (no extra event loops).
//!
//! On Android there is no D-Bus: those modules are left out, and Android's own
//! equivalents live in `android` (`portal` stands in for the file chooser). Windows' are in
//! `windows_shell` and its own `portal`.

#[cfg(not(target_os = "android"))]
pub mod discord;
pub mod display;
#[cfg(not(target_os = "android"))]
pub mod instance;
#[cfg(target_os = "linux")]
pub mod kwin;
pub mod logbuf;
#[cfg(target_os = "linux")]
pub mod mpris;
#[cfg(target_os = "linux")]
pub mod notify;
#[cfg(target_os = "linux")]
pub mod portal;
#[cfg(target_os = "android")]
#[path = "android_portal.rs"]
pub mod portal;
#[cfg(windows)]
#[path = "windows_portal.rs"]
pub mod portal;
pub mod sandbox;
#[cfg(target_os = "linux")]
pub mod sleep;
#[cfg(target_os = "linux")]
pub mod tray;
pub mod update;
#[cfg(not(target_os = "android"))]
pub mod window_glass;
#[cfg(windows)]
pub mod windows_frame;
#[cfg(windows)]
pub mod windows_install;
#[cfg(windows)]
pub mod windows_notify;
#[cfg(windows)]
pub mod windows_shell;

use crate::playback::Repeat;

/// Commands coming from outside the window.
// Android: the media session sends these (next step); until then most go unused there.
#[cfg_attr(target_os = "android", allow(dead_code))]
#[derive(Debug, Clone, PartialEq)]
pub enum SysCmd {
    Toggle,
    Play,
    Pause,
    Next,
    Prev,
    Stop,
    SeekBy(i64),
    SeekTo(u64),
    Volume(u8),
    Shuffle(bool),
    Loop(Repeat),
    /// The song playing in or out of Liked Songs (the media notification's heart).
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    Like,
    /// Bring the main window forward.
    Raise,
    /// Show the window if hidden, else hide it to the tray.
    ShowHide,
    OpenSpotifyWindow,
    Quit,
    /// System is about to sleep (true) / just resumed (false).
    Sleep(bool),
    /// Play these local files ("Open with Liquify", or a second launch with files).
    Open(Vec<String>),
    /// Play a Spotify URI (`spotify:album:…`), from a link opened with Liquify.
    OpenUri(String),
}

#[cfg_attr(target_os = "android", allow(dead_code))]
pub type SysTx = tokio::sync::mpsc::UnboundedSender<SysCmd>;
