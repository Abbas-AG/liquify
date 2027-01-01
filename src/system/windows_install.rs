//! Windows: Liquify sets itself up the way an installed program is, from the one
//! liquify.exe, at every start (quick, and it follows the file if it was moved):
//!
//! - a copy in `%LOCALAPPDATA%\Programs\Liquify`, which everything below points to (the
//!   downloaded file can go);
//! - "Play with Liquify" when music files are right-clicked, and Liquify in "Open with";
//! - a shortcut in the Start menu, and one on the desktop the first time (deleted, it stays
//!   deleted);
//! - an entry in Settings → Apps, whose Uninstall runs `liquify.exe --uninstall`.
//!
//! `liquify.exe --install` does only that and ends, without a window, and `--uninstall --quiet`
//! asks and says nothing: for winget (packaging/winget.sh).
//!
//! All of it for this user only (no administrator).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::Storage::EnhancedStorage::PKEY_AppUserModel_ID;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, IPersistFile};
use windows::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ, REG_VALUE_TYPE, RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegQueryValueExW, RegSetValueExW};
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use windows::Win32::UI::Shell::{FOLDERID_Desktop, FOLDERID_Programs, IShellLinkW, KNOWN_FOLDER_FLAG, SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify, SHGetKnownFolderPath, ShellLink};
use windows::Win32::UI::WindowsAndMessaging::{MB_ICONINFORMATION, MB_OK, MB_SETFOREGROUND, MessageBoxW};
use windows::Win32::System::Com::StructuredStorage::{PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0, PropVariantClear};
use windows::Win32::System::Variant::VT_LPWSTR;
use windows::Win32::UI::Shell::SHStrDupW;
use windows::core::{HSTRING, Interface, PCWSTR, w};

/// The music files Liquify plays.
const TYPES: [&str; 12] = [".mp3", ".flac", ".m4a", ".aac", ".ogg", ".oga", ".opus", ".wav", ".aif", ".aiff", ".wv", ".mp4"];
const VERB: &str = "Software\\Classes\\SystemFileAssociations\\{ext}\\shell\\Liquify";
const APP: &str = "Software\\Classes\\Applications\\liquify.exe";
const UNINSTALL: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\Liquify";
/// Liquify's app ID ("Liquify", as windows_shell.rs sets it for the process).
const AUMID: &str = "Software\\Classes\\AppUserModelId\\Liquify";

fn programs() -> PathBuf {
    std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_default().join("Programs").join("Liquify")
}

/// The installed Liquify (what the Start menu runs).
pub fn installed_exe() -> PathBuf {
    programs().join("liquify.exe")
}

/// The version the installed Liquify set itself up as (Settings → Apps), if any: the one a
/// running Liquify most likely is.
pub fn installed_version() -> Option<String> {
    use windows::Win32::System::Registry::{RRF_RT_REG_SZ, RegGetValueW};
    let mut buf = [0u16; 64];
    let mut len = (buf.len() * 2) as u32;
    let ok = unsafe { RegGetValueW(HKEY_CURRENT_USER, &HSTRING::from(UNINSTALL), w!("DisplayVersion"), RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr().cast()), Some(&mut len)) } == ERROR_SUCCESS;
    ok.then(|| String::from_utf16_lossy(&buf[..(len as usize / 2).saturating_sub(1)]))
}

/// An update (a downloaded liquify.exe) in place of the installed one, which may be the one
/// running: a running program can't be replaced but can be renamed, so it's moved aside
/// (`liquify.exe.old`, removed at the next start) and the new one takes its name.
pub fn put_update(new: &Path) -> std::io::Result<PathBuf> {
    let (dir, target) = (programs(), installed_exe());
    std::fs::create_dir_all(&dir)?;
    let old = dir.join("liquify.exe.old");
    let _ = std::fs::remove_file(&old);
    if target.exists() {
        std::fs::rename(&target, &old)?;
    }
    if let Err(e) = std::fs::rename(new, &target).or_else(|_| std::fs::copy(new, &target).map(|_| ())) {
        // (The old one back, rather than none.)
        let _ = std::fs::rename(&old, &target);
        return Err(e);
    }
    Ok(target)
}

/// A known folder of this user's (the desktop, the Start menu's programs).
fn folder(id: &windows::core::GUID) -> Option<PathBuf> {
    unsafe {
        let p = SHGetKnownFolderPath(id, KNOWN_FOLDER_FLAG(0), None).ok()?;
        let path = p.to_string().ok().map(PathBuf::from);
        CoTaskMemFree(Some(p.0 as _));
        path
    }
}

fn set(path: &str, name: &str, value: &str) -> bool {
    let wide: Vec<u16> = value.encode_utf16().chain([0]).collect();
    // SAFETY: the bytes of `wide`, which lives until the call returns.
    let bytes = unsafe { std::slice::from_raw_parts(wide.as_ptr().cast::<u8>(), wide.len() * 2) };
    put(path, name, REG_SZ.0, bytes)
}

/// Something in the registry wasn't as [`setup`] wants it.
static CHANGED: AtomicBool = AtomicBool::new(false);

fn put(path: &str, name: &str, kind: u32, bytes: &[u8]) -> bool {
    let mut key = HKEY::default();
    unsafe {
        if RegCreateKeyExW(HKEY_CURRENT_USER, &HSTRING::from(path), None, None, REG_OPTION_NON_VOLATILE, KEY_READ | KEY_WRITE, None, &mut key, None) != ERROR_SUCCESS {
            return false;
        }
        let name = HSTRING::from(name);
        let name = if name.is_empty() { PCWSTR::null() } else { PCWSTR(name.as_ptr()) };
        let (mut has, mut len, mut is) = (vec![0u8; bytes.len() + 2], bytes.len() as u32 + 2, REG_VALUE_TYPE(0));
        let same = RegQueryValueExW(key, name, None, Some(&mut is), Some(has.as_mut_ptr()), Some(&mut len)) == ERROR_SUCCESS && is.0 == kind && has[..len as usize] == *bytes;
        let ok = same || RegSetValueExW(key, name, None, REG_VALUE_TYPE(kind), Some(bytes)) == ERROR_SUCCESS;
        if !same {
            CHANGED.store(true, Relaxed);
        }
        let _ = RegCloseKey(key);
        ok
    }
}

fn remove(path: &str) {
    unsafe {
        let _ = RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(path));
    }
}

/// A shortcut to `target` at `lnk`, as Liquify (its name groups its windows and media
/// controls with it).
unsafe fn shortcut(lnk: &Path, target: &Path) -> windows::core::Result<()> {
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(&HSTRING::from(target.as_os_str()))?;
        link.SetIconLocation(&HSTRING::from(target.as_os_str()), 0)?;
        link.SetDescription(w!("Your music, Spotify and YouTube Music, in liquid glass"))?;
        if let Ok(store) = link.cast::<IPropertyStore>() {
            // A text value (VT_LPWSTR) in memory COM frees.
            let mut id = PROPVARIANT {
                Anonymous: PROPVARIANT_0 {
                    Anonymous: std::mem::ManuallyDrop::new(PROPVARIANT_0_0 { vt: VT_LPWSTR, wReserved1: 0, wReserved2: 0, wReserved3: 0, Anonymous: PROPVARIANT_0_0_0 { pwszVal: SHStrDupW(w!("Liquify"))? } }),
                },
            };
            let r = store.SetValue(&PKEY_AppUserModel_ID, &id).and_then(|_| store.Commit());
            let _ = PropVariantClear(&mut id);
            r?;
        }
        link.cast::<IPersistFile>()?.Save(&HSTRING::from(lnk.as_os_str()), true)
    }
}

/// The program Liquify runs as from now on: the copy in Programs, made or brought up to
/// date from this one (a running copy can't be replaced: the next start does it). None: the
/// one there is newer (it updated itself, and this is the file once downloaded, opened again).
fn install_copy() -> Option<PathBuf> {
    let me = std::env::current_exe().ok()?;
    let dir = programs();
    let target = dir.join("liquify.exe");
    // The one an update moved aside (see put_update), no longer running.
    let _ = std::fs::remove_file(dir.join("liquify.exe.old"));
    if me == target {
        return Some(target);
    }
    if target.exists() && installed_version().is_some_and(|v| super::update::newer(&v, env!("CARGO_PKG_VERSION"))) {
        log::info!("the installed Liquify is newer: it stays as it is");
        return None;
    }
    let same = |a: &Path, b: &Path| a.metadata().ok().map(|m| m.len()) == b.metadata().ok().map(|m| m.len()) && std::fs::read(a).ok() == std::fs::read(b).ok();
    if !(target.exists() && same(&me, &target)) {
        let tmp = dir.join("liquify.exe.new");
        let copied = std::fs::create_dir_all(&dir).and_then(|_| std::fs::copy(&me, &tmp)).and_then(|_| std::fs::rename(&tmp, &target));
        if let Err(e) = copied {
            let _ = std::fs::remove_file(&tmp);
            log::info!("Liquify's copy in Programs stays as it is ({e})");
        }
    }
    Some(if target.exists() { target } else { me })
}

/// Everything at the top of this file. On a thread of its own, at start.
pub fn setup() {
    let Some(exe) = install_copy() else { return };
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    let exe_s = exe.to_string_lossy().into_owned();
    let open = format!("\"{exe_s}\" \"%1\"");
    let icon = format!("\"{exe_s}\",0");
    // Right-click → Play with Liquify, on each kind of music file.
    for ext in TYPES {
        let verb = VERB.replace("{ext}", ext);
        set(&verb, "", "Play with Liquify");
        set(&verb, "Icon", &icon);
        // (Several files at once: each comes as its own start, and Liquify plays them as one list.)
        set(&verb, "MultiSelectModel", "Player");
        set(&format!("{verb}\\command"), "", &open);
    }
    // "Open with" knows it, for the same files.
    set(APP, "FriendlyAppName", "Liquify");
    set(&format!("{APP}\\DefaultIcon"), "", &icon);
    set(&format!("{APP}\\shell\\open\\command"), "", &open);
    for ext in TYPES {
        set(&format!("{APP}\\SupportedTypes"), ext, "");
    }
    // Notifications (windows_notify.rs) go under Liquify's app ID: named, with its icon.
    let toast_icon = crate::core::config::data_dir().join("liquify-128.png");
    if std::fs::metadata(&toast_icon).is_err() {
        let _ = std::fs::create_dir_all(crate::core::config::data_dir()).and_then(|_| std::fs::write(&toast_icon, include_bytes!("../../assets/128x128@2x.png")));
    }
    set(AUMID, "DisplayName", "Liquify");
    set(AUMID, "IconUri", &toast_icon.to_string_lossy());
    // Settings → Apps.
    let dir = exe.parent().map(|d| d.to_string_lossy().into_owned()).unwrap_or_default();
    set(UNINSTALL, "DisplayName", "Liquify");
    set(UNINSTALL, "DisplayVersion", env!("CARGO_PKG_VERSION"));
    set(UNINSTALL, "Publisher", "Liquify contributors");
    set(UNINSTALL, "DisplayIcon", &icon);
    set(UNINSTALL, "InstallLocation", &dir);
    set(UNINSTALL, "UninstallString", &format!("\"{exe_s}\" --uninstall"));
    set(UNINSTALL, "QuietUninstallString", &format!("\"{exe_s}\" --uninstall --quiet"));
    set(UNINSTALL, "URLInfoAbout", "https://github.com/Abbas-AG/liquify");
    for flag in ["NoModify", "NoRepair"] {
        put(UNINSTALL, flag, REG_DWORD.0, &1u32.to_le_bytes());
    }
    let kb = exe.metadata().map(|m| (m.len() / 1024) as u32).unwrap_or(0);
    put(UNINSTALL, "EstimatedSize", REG_DWORD.0, &kb.to_le_bytes());
    // The Start menu's shortcut always; the desktop's once (one deleted stays deleted). As they
    // are when nothing is new: told of a change, Explorer reads every icon again.
    let mut changed = CHANGED.load(Relaxed);
    let marker = crate::core::config::data_dir().join("desktop-shortcut");
    for (place, always) in [(folder(&FOLDERID_Programs), true), (folder(&FOLDERID_Desktop), false)] {
        let Some(place) = place else { continue };
        let lnk = place.join("Liquify.lnk");
        let write = if lnk.exists() { changed } else { always || !marker.exists() };
        if write {
            changed = true;
            if let Err(e) = unsafe { shortcut(&lnk, &exe) } {
                log::warn!("shortcut {}: {e}", lnk.display());
            } else if !always {
                let _ = std::fs::write(&marker, b"");
            }
        }
    }
    if changed {
        unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
        log::info!("Windows: Liquify is set up from {exe_s}");
    }
}

/// `liquify.exe --uninstall` (Settings → Apps → Uninstall): everything [`setup`] made goes;
/// the music library, settings and sign-ins stay (for a reinstall), in the folders named.
pub fn uninstall(quiet: bool) {
    if super::instance::control("quit") {
        super::instance::gone();
    }
    for ext in TYPES {
        remove(&VERB.replace("{ext}", ext));
    }
    remove(APP);
    remove(UNINSTALL);
    remove(AUMID);
    for place in [folder(&FOLDERID_Programs), folder(&FOLDERID_Desktop)].into_iter().flatten() {
        let _ = std::fs::remove_file(place.join("Liquify.lnk"));
    }
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
    // What's kept for speed only (covers, answers already given), and the note that the desktop
    // had its shortcut.
    let _ = std::fs::remove_file(crate::core::config::data_dir().join("desktop-shortcut"));
    let _ = std::fs::remove_dir_all(crate::core::config::cache_dir());
    if !quiet {
        let kept = crate::core::config::data_dir();
        let text = HSTRING::from(format!("Liquify was removed.\n\nYour library, settings and sign-ins are kept in {} (delete it to remove them too).", kept.display()));
        unsafe { MessageBoxW(None, &text, w!("Liquify"), MB_OK | MB_ICONINFORMATION | MB_SETFOREGROUND) };
    }
    // The program itself last: a running one can't be deleted, so Windows' own command line
    // does it when this one has ended (at once, or in the next half minute).
    let dir = programs();
    if dir.exists() {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("cmd").raw_arg(remove_folder(&dir)).current_dir(std::env::temp_dir()).creation_flags(0x0800_0000 /* CREATE_NO_WINDOW */).spawn();
    }
}

/// cmd's arguments to remove `dir` as soon as nothing uses it.
fn remove_folder(dir: &Path) -> String {
    let d = dir.display();
    format!("/c \"for /l %i in (1,1,30) do @(rmdir /s /q \"{d}\" 2>nul & if not exist \"{d}\" (exit) else (ping -n 2 127.0.0.1 >nul))\"")
}
