//! Desktop notifications (org.freedesktop.Notifications), replacing the
//! previous one so track changes don't pile up.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use zbus::zvariant::Value;

static LAST_ID: AtomicU32 = AtomicU32::new(0);

pub async fn track(conn: &zbus::Connection, title: &str, body: &str, icon_path: Option<&str>) {
    let mut hints: HashMap<&str, Value<'_>> = HashMap::new();
    hints.insert("desktop-entry", Value::from(super::sandbox::app_id()));
    hints.insert("category", Value::from("x-gnome.music"));
    hints.insert("transient", Value::from(true));
    if let Some(p) = icon_path {
        hints.insert("image-path", Value::from(p));
    }
    let res = conn
        .call_method(
            Some("org.freedesktop.Notifications"),
            "/org/freedesktop/Notifications",
            Some("org.freedesktop.Notifications"),
            "Notify",
            &("Liquify", LAST_ID.load(Ordering::Relaxed), "liquify", title, body, Vec::<&str>::new(), hints, 4000i32),
        )
        .await;
    match res {
        Ok(m) => {
            if let Ok(id) = m.body().deserialize::<u32>() {
                LAST_ID.store(id, Ordering::Relaxed);
            }
        }
        Err(e) => log::debug!("notification failed: {e}"),
    }
}
