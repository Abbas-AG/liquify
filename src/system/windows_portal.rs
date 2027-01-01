//! Windows' own dialog to pick folders or files (in the place of the desktop portal's).

use anyhow::Result;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree};
use windows::Win32::UI::Shell::{FOS_ALLOWMULTISELECT, FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog, SIGDN_FILESYSPATH};
use windows::core::HSTRING;

/// Ask for folders (`directory = true`) or files: their paths, none when cancelled.
pub async fn choose(title: &str, directory: bool, multiple: bool) -> Result<Vec<String>> {
    let title = crate::core::lang::t(title);
    // A thread of its own: the dialog needs one set up for windows' COM.
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let _ = tx.send(unsafe { pick(&title, directory, multiple) });
    });
    Ok(rx.await??)
}

unsafe fn pick(title: &str, directory: bool, multiple: bool) -> windows::core::Result<Vec<String>> {
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let d: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        let mut o = d.GetOptions()? | FOS_FORCEFILESYSTEM;
        if directory {
            o |= FOS_PICKFOLDERS;
        }
        if multiple {
            o |= FOS_ALLOWMULTISELECT;
        }
        d.SetOptions(o)?;
        d.SetTitle(&HSTRING::from(title))?;
        // (Cancelled, it says so as an error.)
        if d.Show(None).is_err() {
            return Ok(vec![]);
        }
        let items = d.GetResults()?;
        let mut out = vec![];
        for i in 0..items.GetCount()? {
            let p = items.GetItemAt(i)?.GetDisplayName(SIGDN_FILESYSPATH)?;
            out.extend(p.to_string().ok());
            CoTaskMemFree(Some(p.0 as _));
        }
        Ok(out)
    }
}
