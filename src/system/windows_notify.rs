//! Windows: a notification when a song starts while Liquify isn't in front, as on Linux
//! (Settings → Desktop). Windows' own toasts, under Liquify's app ID (the one its Start menu
//! shortcut and Settings → Apps carry, see windows_install.rs); each replaces the one before,
//! and they make no sound of their own.

use windows::Data::Xml::Dom::XmlDocument;
use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};
use windows::core::HSTRING;

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// The toast's XML: the song, the artist line, and the cover (a file) beside them.
fn xml(title: &str, body: &str, image: Option<&str>) -> String {
    let img = image
        .and_then(|p| url::Url::from_file_path(p).ok())
        .map(|u| format!(r#"<image placement="appLogoOverride" src="{}"/>"#, esc(u.as_str())))
        .unwrap_or_default();
    format!(r#"<toast duration="short"><visual><binding template="ToastGeneric"><text>{}</text><text>{}</text>{img}</binding></visual><audio silent="true"/></toast>"#, esc(title), esc(body))
}

/// Shows it (on the calling thread, which it sets up for Windows' runtime).
pub fn track(title: &str, body: &str, image: Option<&str>) {
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let r = (|| -> windows::core::Result<()> {
        let doc = XmlDocument::new()?;
        doc.LoadXml(&HSTRING::from(xml(title, body, image)))?;
        let toast = ToastNotification::CreateToastNotification(&doc)?;
        toast.SetTag(&HSTRING::from("song"))?;
        toast.SetGroup(&HSTRING::from("liquify"))?;
        ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from("Liquify"))?.Show(&toast)
    })();
    if let Err(e) = r {
        log::info!("Windows didn't show the notification: {e}");
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_toast_carries_the_song_escaped() {
        let x = super::xml("Rock & Roll <live>", "A — B", Some("C:\\Users\\a\\cover.jpg"));
        assert!(x.contains("Rock &amp; Roll &lt;live&gt;") && x.contains(r#"src="file:///C:/Users/a/cover.jpg""#) && x.contains(r#"<audio silent="true"/>"#));
    }
}
