//! XDG desktop portal file chooser (KDE's native dialog on Plasma, works on
//! Wayland without any toolkit dependency in Liquify).

use anyhow::{Result, anyhow};
use futures_util::StreamExt;
use std::collections::HashMap;
use zbus::zvariant::{OwnedValue, Value};

/// Ask the user for folders (`directory = true`) or files. Returns local paths.
pub async fn choose(title: &str, directory: bool, multiple: bool) -> Result<Vec<String>> {
    let title = &crate::core::lang::t(title);
    let conn = zbus::Connection::session().await?;
    let token = format!("liquify{}", rand::random::<u32>());
    let sender = conn.unique_name().ok_or_else(|| anyhow!("no D-Bus name"))?.trim_start_matches(':').replace('.', "_");
    let handle = format!("/org/freedesktop/portal/desktop/request/{sender}/{token}");
    // Subscribe before calling so the Response can't be missed.
    let req = zbus::Proxy::new(&conn, "org.freedesktop.portal.Desktop", handle.as_str(), "org.freedesktop.portal.Request").await?;
    let mut responses = req.receive_signal("Response").await?;
    let mut opts: HashMap<&str, Value<'_>> = HashMap::new();
    opts.insert("handle_token", Value::from(token.as_str()));
    opts.insert("directory", Value::from(directory));
    opts.insert("multiple", Value::from(multiple));
    opts.insert("modal", Value::from(true));
    conn.call_method(
        Some("org.freedesktop.portal.Desktop"),
        "/org/freedesktop/portal/desktop",
        Some("org.freedesktop.portal.FileChooser"),
        "OpenFile",
        &("", title, opts),
    )
    .await?;
    let msg = responses.next().await.ok_or_else(|| anyhow!("file dialog closed"))?;
    let (code, results): (u32, HashMap<String, OwnedValue>) = msg.body().deserialize()?;
    if code != 0 {
        return Ok(vec![]); // cancelled
    }
    let uris: Vec<String> = results.get("uris").and_then(|v| Vec::<String>::try_from(v.clone()).ok()).unwrap_or_default();
    Ok(uris.iter().filter_map(|u| url::Url::parse(u).ok()?.to_file_path().ok()).map(|p| p.to_string_lossy().into_owned()).collect())
}
