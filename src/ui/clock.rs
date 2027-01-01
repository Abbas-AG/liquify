//! The date, the time, and the greeting on Home.

use super::*;
use crate::core::lang;

/// The time here and now (through libc: no time zone crate needed).
pub(super) fn local_tm() -> libc::tm {
    // SAFETY: plain C calls on values of our own.
    unsafe {
        let t = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        #[cfg(unix)]
        libc::localtime_r(&t, &mut tm);
        #[cfg(windows)]
        libc::localtime_s(&mut tm, &t);
        tm
    }
}

pub(super) const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

/// `2026-12-17` as "17 Dec".
pub(crate) fn day_text(date: &str) -> String {
    let mut p = date.split('-').skip(1).filter_map(|x| x.parse::<usize>().ok());
    match (p.next(), p.next()) {
        (Some(m @ 1..=12), Some(d)) => format!("{d} {}", lang::t(&MONTHS[m - 1][..3])),
        _ => date.to_string(),
    }
}

/// "Thursday, 19 November" in the local time zone.
pub(crate) fn date_text() -> String {
    let tm = local_tm();
    const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
    lang::with("{}, {} {}", &[DAYS[tm.tm_wday.clamp(0, 6) as usize], &tm.tm_mday.to_string(), MONTHS[tm.tm_mon.clamp(0, 11) as usize]])
}

/// (month 1-12, day, hour) here and now.
pub(super) fn local_time() -> (u32, u32, u32) {
    let tm = local_tm();
    (tm.tm_mon as u32 + 1, tm.tm_mday as u32, tm.tm_hour as u32)
}

/// The clock `minutes` from now: "23:45".
pub(crate) fn clock_in(minutes: u64) -> String {
    let tm = local_tm();
    let at = (tm.tm_hour as u64 * 60 + tm.tm_min as u64 + minutes) % (24 * 60);
    format!("{:02}:{:02}", at / 60, at % 60)
}

/// Home's greeting: the season's with the Frozen look.
pub(crate) fn home_greeting() -> &'static str {
    let (m, d, h) = local_time();
    if crate::core::config::load_settings().winter() { model::winter_greeting(m, d, h) } else { model::greeting(h) }
}
