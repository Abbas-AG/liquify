//! Liquify's desktop entry point. The app itself is the `liquify` library (src/lib.rs).

// (No console window beside it.)
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(not(target_os = "android"))]
fn main() -> anyhow::Result<()> {
    liquify::run_desktop()?;
    // (Everything is saved and closed. What the window library leaves for the thread's very end
    // wants the async runtime, which is gone by then: now and then that aborted.)
    #[cfg(unix)]
    unsafe {
        libc::_exit(0)
    };
    #[cfg(not(unix))]
    Ok(())
}

// Android loads the library and starts at its `android_main`; there is no binary.
#[cfg(target_os = "android")]
fn main() {}
