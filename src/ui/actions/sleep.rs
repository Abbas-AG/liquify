//! The sleep timer.

use super::*;
use crate::core::lang::count;

/// The sleep timer's choices, at (x, y).
pub(crate) fn open_sleep_picker(c: &mut Ctx, x: f32, y: f32) {
    let Some(ui) = c.ui() else { return };
    let ic = icons(&ui);
    let label = |m: u64| match m {
        60 | 120 => count(m / 60, "{n} hour", "{n} hours"),
        m => count(m, "{n} minute", "{n} minutes"),
    };
    let mut entries: Vec<_> = [15, 30, 45, 60, 120].into_iter().map(|m| menu_entry(&format!("sleep:{m}"), &label(m), ic.get_clock(), false)).collect();
    if c.sleep.is_some() {
        entries.push(menu_entry("sleep:0", "Turn off the timer", ic.get_close(), true));
    }
    c.menu_target = None;
    c.menu_mode = "picker".into();
    show_menu(c, "Pause the music in".into(), entries, x, y);
}

/// Waits `long` by the clock on the wall, looking every `step`: timers stand still while the
/// computer is suspended.
pub(super) async fn wait_awake_or_not(long: std::time::Duration, step: std::time::Duration, clock: impl Fn() -> std::time::SystemTime) {
    let (from, end) = (std::time::Instant::now(), clock() + long);
    while clock() < end && from.elapsed() < long {
        tokio::time::sleep(step.min(long - from.elapsed().min(long))).await;
    }
}

/// Pause the music in `minutes` (0: never mind).
pub(super) fn set_sleep(c: &mut Ctx, minutes: u64) {
    if let Some(old) = c.sleep.take() {
        old.abort();
    }
    let Some(ui) = c.ui() else { return };
    ui.global::<State>().set_sleep_at(ss(""));
    if minutes == 0 {
        return c.toast("Sleep timer off", false);
    }
    let at = crate::ui::clock_in(minutes);
    ui.global::<State>().set_sleep_at(ss(&at));
    c.toast(format!("The music pauses at {at}"), false);
    let p = c.svc.player.clone();
    // (Paused from the timer itself: a phone with its screen off may not run the UI.)
    let task = c.svc.rt.spawn(async move {
        wait_awake_or_not(std::time::Duration::from_secs(minutes * 60), std::time::Duration::from_secs(5), std::time::SystemTime::now).await;
        if let Err(e) = p.pause().await {
            log::warn!("sleep timer: {e:#}");
        }
        let _ = slint::invoke_from_event_loop(|| {
            on(|c| {
                c.sleep = None;
                if let Some(ui) = c.ui() {
                    ui.global::<State>().set_sleep_at(ss(""));
                }
            })
        });
    });
    c.sleep = Some(task.abort_handle());
}

#[cfg(test)]
mod sleep_tests {
    use std::cell::Cell;
    use std::time::{Duration, Instant, SystemTime};

    #[tokio::test]
    async fn the_sleep_timer_counts_the_time_the_computer_was_suspended() {
        let start = Instant::now();
        // The clock on the wall is an hour on when it's looked at the third time.
        let looks = Cell::new(0);
        let clock = || {
            looks.set(looks.get() + 1);
            SystemTime::UNIX_EPOCH + if looks.get() > 2 { Duration::from_secs(3600) } else { start.elapsed() }
        };
        super::wait_awake_or_not(Duration::from_secs(1800), Duration::from_millis(5), clock).await;
        assert!(start.elapsed() < Duration::from_secs(5));
        // A clock set back doesn't make it wait longer.
        super::wait_awake_or_not(Duration::from_millis(30), Duration::from_millis(5), || SystemTime::UNIX_EPOCH).await;
        assert!((Duration::from_millis(30)..Duration::from_secs(5)).contains(&(start.elapsed())));
    }
}
