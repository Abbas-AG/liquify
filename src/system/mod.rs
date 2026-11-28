//! Linux desktop integration: MPRIS (KDE media controls, media keys, lock
//! screen), StatusNotifier tray, notifications, logind sleep handling, the
//! XDG file-chooser portal and single-instance activation. Everything talks
//! D-Bus through zbus on the shared tokio runtime (no extra event loops).

pub mod display;
pub mod instance;
pub mod logbuf;
pub mod mpris;
pub mod notify;
pub mod portal;
pub mod sandbox;
pub mod sleep;
pub mod tray;
pub mod update;

use crate::playback::Repeat;

/// Commands coming from outside the window.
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

pub type SysTx = tokio::sync::mpsc::UnboundedSender<SysCmd>;
