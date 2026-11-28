//! Liquify was called Riffle until 6.0. On the first start its folders move
//! to Liquify's names, so settings, the library, the Spotify sign-in (both
//! the account and Spotify's player) and the caches carry over. (In the
//! Flatpak, whose ID stayed the same, the same folders inside its sandbox.)
use std::path::{Path, PathBuf};

/// Moves `<base>/riffle` to `<base>/liquify` for config, data, cache and
/// state, where Liquify's doesn't exist yet. Returns what happened, for the
/// log (the logger isn't up yet when this runs).
pub fn from_riffle() -> Vec<String> {
    let bases = [dirs::config_dir(), dirs::data_dir(), dirs::cache_dir(), dirs::state_dir()];
    let mut notes = vec![];
    let mut moved_config = false;
    for base in bases.into_iter().flatten() {
        match move_dir(&base.join("riffle"), &base.join("liquify")) {
            Ok(true) => {
                moved_config |= Some(&base) == dirs::config_dir().as_ref();
                notes.push(format!("moved Riffle's {} to {}", base.join("riffle").display(), base.join("liquify").display()));
            }
            Ok(false) => {}
            Err(e) => notes.push(format!("couldn't move Riffle's {}: {e}", base.join("riffle").display())),
        }
    }
    if moved_config {
        // Other Spotify apps listed the device as "Riffle (host)".
        let mut s = super::config::load_settings();
        if let Some(rest) = s.device_name.strip_prefix("Riffle") {
            s.device_name = format!("Liquify{rest}");
            let _ = super::config::save_settings(&s);
        }
    }
    notes
}

/// Renames `old` to `new` when only `old` exists (true), copying across
/// file systems if a rename can't.
fn move_dir(old: &Path, new: &Path) -> std::io::Result<bool> {
    if !old.is_dir() || new.exists() {
        return Ok(false);
    }
    match std::fs::rename(old, new) {
        Ok(()) => Ok(true),
        Err(_) => {
            copy_tree(old, new)?;
            std::fs::remove_dir_all(old)?;
            Ok(true)
        }
    }
}

fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let dest: PathBuf = to.join(e.file_name());
        let kind = e.file_type()?;
        if kind.is_dir() {
            copy_tree(&e.path(), &dest)?;
        } else if kind.is_symlink() {
            std::os::unix::fs::symlink(std::fs::read_link(e.path())?, &dest)?;
        } else {
            std::fs::copy(e.path(), &dest)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn riffles_folder_moves_once_and_never_over_liquifys() {
        let d = tempfile::tempdir().unwrap();
        let (old, new) = (d.path().join("riffle"), d.path().join("liquify"));
        std::fs::create_dir_all(old.join("webplayer")).unwrap();
        std::fs::write(old.join("webplayer/Cookies"), b"c").unwrap();
        std::fs::write(old.join("secrets.json"), b"{}").unwrap();
        assert!(move_dir(&old, &new).unwrap());
        assert!(!old.exists());
        assert_eq!(std::fs::read(new.join("webplayer/Cookies")).unwrap(), b"c");
        // Liquify's folder already there: Riffle's is left alone.
        std::fs::create_dir_all(&old).unwrap();
        assert!(!move_dir(&old, &new).unwrap());
        assert!(old.exists());
        // Nothing to move.
        assert!(!move_dir(&d.path().join("nothing"), &d.path().join("x")).unwrap());
    }
    #[test]
    fn copies_a_tree() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("a/b")).unwrap();
        std::fs::write(d.path().join("a/b/f"), b"x").unwrap();
        copy_tree(&d.path().join("a"), &d.path().join("c")).unwrap();
        assert_eq!(std::fs::read(d.path().join("c/b/f")).unwrap(), b"x");
    }
}
