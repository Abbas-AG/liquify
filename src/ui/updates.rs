//! Offering updates (system/update.rs does the asking and installing).

use super::slint_ui::State;
use super::{Ctx, on, ss};
use crate::core::config;
use crate::system::update::{self, Release};
use slint::ComponentHandle;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Toast actions.
pub(crate) const INSTALL: &str = "liquify:update";
pub(crate) const RESTART: &str = "liquify:restart";

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn http() -> reqwest::Client {
    crate::http_client_builder().user_agent(concat!("Liquify/", env!("CARGO_PKG_VERSION"))).build().unwrap_or_default()
}

fn set_state(c: &Ctx, state: &str) {
    if let Some(ui) = c.ui() {
        ui.global::<State>().set_update_state(ss(state));
    }
}

/// Quiet checks: 45 s after start, then whenever a day has passed since the
/// last one (looked at every 6 h). Never in tests on their own profiles.
pub(crate) fn start(rt: &tokio::runtime::Handle) {
    if std::env::var_os("LIQUIFY_TEST_NO_UPDATES").is_some() {
        return;
    }
    if let Some(ui) = super::with(|c| c.ui()).flatten() {
        ui.global::<State>().set_update_can_install(update::can_install());
    }
    if cfg!(windows) && update::portable() {
        return; // What installed it updates it.
    }
    rt.spawn(async {
        tokio::time::sleep(Duration::from_secs(45)).await;
        loop {
            let s = config::load_settings();
            if s.update_checks && now().saturating_sub(s.update_checked_at) >= 20 * 3600 {
                let _ = slint::invoke_from_event_loop(|| on(|c| check(c, false)));
            }
            tokio::time::sleep(Duration::from_secs(6 * 3600)).await;
        }
    });
}

/// Asks GitHub. `manual` (Check now): says what it found either way, and
/// offers a newer version even if it was offered recently.
pub(crate) fn check(c: &mut Ctx, manual: bool) {
    // (On its way, or in and waiting for the restart: the daily check offered it again.)
    if c.ui().is_some_and(|ui| matches!(ui.global::<State>().get_update_state().as_str(), "downloading" | "installing" | "installed")) {
        return;
    }
    if manual {
        set_state(c, "checking");
    }
    c.spawn(async move { update::check(&http()).await }, move |c, r| {
        let mut s = config::load_settings();
        if r.is_ok() {
            s.update_checked_at = now(); // (offline: asked again in a few hours, not tomorrow)
        }
        match r {
            Ok(Some(rel)) => {
                if let Some(ui) = c.ui() {
                    let st = ui.global::<State>();
                    st.set_update_version(ss(&rel.version));
                    st.set_update_summary(ss(&rel.summary));
                    st.set_update_state(ss("available"));
                }
                let again = s.update_offered != rel.version || now().saturating_sub(s.update_offered_at) >= 3 * 86_400;
                if manual || again {
                    s.update_offered = rel.version.clone();
                    s.update_offered_at = now();
                    let action = if update::can_install() { "Update" } else { "Get it" };
                    c.toast_link(format!("Liquify {} is out", rel.version), action, INSTALL.to_string());
                }
                c.update = Some(rel);
            }
            Ok(None) => {
                set_state(c, "latest");
                if manual {
                    c.toast("You have the latest Liquify", false);
                }
            }
            Err(e) => {
                log::info!("update check: {e:#}");
                set_state(c, "");
                if manual {
                    c.error(format!("Couldn't check for updates: {e}"));
                }
            }
        }
        if let Err(e) = config::change_settings(|st| {
            (st.update_checked_at, st.update_offered, st.update_offered_at) = (s.update_checked_at, s.update_offered, s.update_offered_at);
        }) {
            log::warn!("saving settings failed: {e}");
        }
    });
}

/// Update (or Restart, once installed).
pub(crate) fn install(c: &mut Ctx) {
    let state = c.ui().map(|ui| ui.global::<State>().get_update_state().to_string()).unwrap_or_default();
    if state == "installed" {
        restart();
        return;
    }
    if matches!(state.as_str(), "downloading" | "installing") {
        return;
    }
    let Some(rel) = c.update.clone() else {
        check(c, true);
        return;
    };
    // A build from source (or a release without this install's file): the release page.
    if !update::can_install() || rel.bundle.is_none() {
        crate::open_url(&rel.page);
        return;
    }
    set_state(c, "downloading");
    c.toast(format!("Downloading Liquify {}…", rel.version), false);
    let r2: Release = rel.clone();
    c.spawn(
        async move {
            update::install(&http(), &r2, |p| {
                let _ = slint::invoke_from_event_loop(move || {
                    on(move |c| {
                        if let Some(ui) = c.ui() {
                            let s = ui.global::<State>();
                            s.set_update_progress(p as i32);
                            if p >= 100 {
                                s.set_update_state(ss("installing"));
                            }
                        }
                    })
                });
            })
            .await
        },
        move |c, r| match r {
            // (Android's installer has taken it from here: it asks, installs and offers Open.)
            Ok(()) if update::how() == update::Install::Android => {
                set_state(c, "available");
                c.toast(format!("Liquify {}: tap Install on Android's screen", rel.version), false);
            }
            Ok(()) => {
                set_state(c, "installed");
                c.toast_link(format!("Liquify {} is installed", rel.version), "Restart", RESTART.to_string());
            }
            Err(e) => {
                set_state(c, "available");
                c.error(format!("The update didn't install: {e:#}"));
            }
        },
    );
}

/// Quits and starts the new Liquify.
pub(crate) fn restart() {
    update::relaunch();
    super::actions::quit();
}
