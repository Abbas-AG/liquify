//! Android stand-in for the XDG file-chooser portal (`portal.rs` on the desktop).
//!
//! Liquify on Android reads the phone's shared Music folder by default. Picking other
//! folders or files goes through Android's Storage Access Framework, which hands out
//! `content://` URIs rather than paths; until that is wired up, choosing says so.

use anyhow::{Result, bail};

/// Same signature as the desktop portal: absolute paths of the chosen folder(s) or file(s).
pub async fn choose(_title: &str, _directory: bool, _multiple: bool) -> Result<Vec<String>> {
    bail!("Choosing folders isn't available on Android yet: Liquify reads your Music folder")
}
