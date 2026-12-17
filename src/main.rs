//! Liquify's desktop entry point. The app itself is the `liquify` library (src/lib.rs).

// (No console window beside it.)
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(not(target_os = "android"))]
fn main() -> anyhow::Result<()> {
    liquify::run_desktop()
}

// Android loads the library and starts at its `android_main`; there is no binary.
#[cfg(target_os = "android")]
fn main() {}
