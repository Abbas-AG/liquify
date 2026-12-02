//! The display Liquify's window is on, as winit sees it: the output's current
//! mode on Wayland, RandR on X11.
//!
//! Frame pacing doesn't depend on this. On Wayland, Slint draws the next frame
//! when the compositor's frame callback arrives, and KWin sends those at the
//! refresh rate of the output the window is on, including after the window
//! moves to another monitor. This is for diagnostics: the log, Settings →
//! About, and measuring missed refreshes in the frame statistics.

#[cfg(not(target_os = "android"))]
use slint::winit_030::WinitWindowAccessor;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Display {
    pub name: String,
    /// Refresh rate in millihertz (143 980 for a 143.98 Hz mode).
    pub refresh_mhz: u32,
}

#[cfg_attr(target_os = "android", allow(dead_code))]
impl Display {
    pub fn hz(&self) -> f64 {
        f64::from(self.refresh_mhz) / 1000.0
    }

    /// One refresh interval in milliseconds.
    pub fn frame_ms(&self) -> f64 {
        1_000_000.0 / f64::from(self.refresh_mhz)
    }

    /// Refreshes that went by without a new frame, over a list of frame
    /// intervals (ms): an interval of about two refreshes missed one.
    pub fn missed_refreshes(&self, intervals_ms: &[f64]) -> u64 {
        let f = self.frame_ms();
        intervals_ms.iter().map(|&x| ((x / f).round() as i64 - 1).max(0) as u64).sum()
    }
}

impl std::fmt::Display for Display {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.name.is_empty() {
            write!(f, "{:.2} Hz", self.hz())
        } else {
            write!(f, "{} · {:.2} Hz", self.name, self.hz())
        }
    }
}

/// The display the window is on now, once the compositor has said so.
#[cfg(not(target_os = "android"))]
pub fn current(window: &slint::Window) -> Option<Display> {
    window
        .with_winit_window(|w| {
            let m = w.current_monitor()?;
            let refresh_mhz = m.refresh_rate_millihertz().filter(|&r| r > 0)?;
            Some(Display { name: m.name().unwrap_or_default(), refresh_mhz })
        })
        .flatten()
}

/// Android: the panel's refresh rate isn't known here yet (the backend votes for its top
/// rate while animating); Settings shows the generic text.
#[cfg(target_os = "android")]
pub fn current(_window: &slint::Window) -> Option<Display> {
    None
}

#[cfg(test)]
mod tests {
    use super::Display;

    #[test]
    fn missed_refreshes_count_whole_refresh_intervals() {
        let d = Display { name: "DP-1".into(), refresh_mhz: 143_980 };
        assert!((d.frame_ms() - 6.945).abs() < 0.001);
        // on time, slightly jittery, one refresh missed, two missed
        assert_eq!(d.missed_refreshes(&[6.9, 7.4, 6.5, 13.9, 20.8]), 3);
        assert_eq!(d.to_string(), "DP-1 · 143.98 Hz");
        let d = Display { name: String::new(), refresh_mhz: 280_000 };
        assert_eq!(d.missed_refreshes(&[3.57, 3.6, 3.5]), 0);
        assert_eq!(d.to_string(), "280.00 Hz");
    }
}
