//! logind `PrepareForSleep`: pause before suspend, reconnect after resume.

use super::{SysCmd, SysTx};
use futures_util::StreamExt;

pub fn watch(tx: SysTx) {
    tokio::spawn(async move {
        let run = async {
            let conn = zbus::Connection::system().await?;
            let proxy = zbus::Proxy::new(&conn, "org.freedesktop.login1", "/org/freedesktop/login1", "org.freedesktop.login1.Manager").await?;
            let mut stream = proxy.receive_signal("PrepareForSleep").await?;
            while let Some(msg) = stream.next().await {
                if let Ok(going) = msg.body().deserialize::<bool>() {
                    let _ = tx.send(SysCmd::Sleep(going));
                }
            }
            anyhow::Ok(())
        };
        if let Err(e) = run.await {
            log::info!("logind sleep signals unavailable: {e}");
        }
    });
}
