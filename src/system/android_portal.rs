//! Android's stand-in for the XDG file-chooser portal (`portal.rs` on the desktop).
//!
//! Android hands out `content://` addresses, not paths: a file is copied into the cache
//! (PickActivity.java). Folders can't be read that way, and Liquify reads the phone's shared
//! Music folder by itself.

use anyhow::{Result, bail};

/// Same signature as the desktop portal: absolute paths of the chosen folder(s) or file(s).
pub async fn choose(_title: &str, directory: bool, _multiple: bool) -> Result<Vec<String>> {
    if directory {
        bail!("Choosing folders isn't available on Android yet: Liquify reads your Music folder");
    }
    Ok(crate::android_web::pick_file().await?.into_iter().collect())
}
