// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

// cSpell: ignore androidwindowadapter javahelper
#![doc = include_str!("README.md")]
#![doc(html_logo_url = "https://slint.dev/logo/slint-logo-square-light.svg")]
#![cfg_attr(not(target_os = "android"), allow(rustdoc::broken_intra_doc_links))]
#![cfg(target_os = "android")]
#![cfg_attr(slint_nightly_test, feature(non_exhaustive_omitted_patterns_lint))]
#![cfg_attr(slint_nightly_test, warn(non_exhaustive_omitted_patterns))]

mod androidwindowadapter;
mod glcontext; // Liquify patch: EGL context for the femtovg renderer
mod javahelper;
mod vsync;

#[cfg(all(not(feature = "aa-06"), feature = "aa-05"))]
pub use android_activity_05 as android_activity;
#[cfg(feature = "aa-06")]
pub use android_activity_06 as android_activity;

#[cfg(all(not(feature = "aa-06"), feature = "aa-05"))]
use ndk_08 as ndk;
#[cfg(feature = "aa-06")]
use ndk_09 as ndk;

pub use android_activity::AndroidApp;
use android_activity::PollEvent;
use androidwindowadapter::AndroidWindowAdapter;
use core::ops::ControlFlow;
use core::time::Duration;
use i_slint_core::api::{EventLoopError, PlatformError};
use i_slint_core::platform::{Clipboard, WindowAdapter};
use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::sync::{Arc, Mutex};

thread_local! {
    static CURRENT_WINDOW: RefCell<Weak<AndroidWindowAdapter>> = RefCell::new(Default::default());
}

// Liquify patch: a hook that sees every touch before Slint routes it to an element, like
// the desktop's winit window-event hook. Liquify's glass turns its highlights toward the
// finger with it (State.pointer-*) wherever the finger is, also while a control holds it.
thread_local! {
    static POINTER_HOOK: RefCell<Option<Box<dyn Fn(i_slint_core::api::LogicalPosition, PointerPhase)>>> =
        RefCell::new(None);
}

/// Liquify patch: where a touch is in its life, for [`set_pointer_hook`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerPhase {
    Down,
    Move,
    Up,
    Cancel,
}

/// Liquify patch: call `hook` with the primary pointer's logical position for every touch
/// (or mouse/stylus hover) event, before Slint delivers it. Runs on the UI thread.
pub fn set_pointer_hook(hook: impl Fn(i_slint_core::api::LogicalPosition, PointerPhase) + 'static) {
    POINTER_HOOK.with(|h| *h.borrow_mut() = Some(Box::new(hook)));
}

/// Liquify patch: what the media session reports (lock screen, notification shade,
/// Bluetooth): the song, the player's state and what it allows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MediaInfo {
    /// The app's foreground service (class name) that holds the media notification.
    pub service: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    /// A cover image file (JPEG/PNG), or empty.
    pub art_path: String,
    pub duration_ms: u64,
    pub position_ms: u64,
    pub playing: bool,
    /// A song is loaded; false ends the session, the notification and the service.
    pub active: bool,
    pub can_prev: bool,
    pub can_next: bool,
    pub can_seek: bool,
}

/// Liquify patch: a command from the media session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaCommand {
    Play,
    Pause,
    Next,
    Prev,
    Stop,
    SeekTo(u64),
    /// The notification's heart: the song in or out of Liked Songs.
    Like,
    /// Something short speaks over the music (or it's done).
    Duck(bool),
    /// The sound is somebody else's now: the player pauses.
    Yield,
}

thread_local! {
    static MEDIA_HOOK: RefCell<Option<Box<dyn Fn(MediaCommand)>>> = RefCell::new(None);
}

/// Liquify patch: where the media session's commands go (called on the UI thread).
pub fn set_media_command_hook(hook: impl Fn(MediaCommand) + 'static) {
    MEDIA_HOOK.with(|h| *h.borrow_mut() = Some(Box::new(hook)));
}

pub(crate) fn call_media_hook(cmd: MediaCommand) {
    MEDIA_HOOK.with(|h| {
        if let Some(hook) = h.borrow().as_ref() {
            hook(cmd);
        }
    });
}

thread_local! {
    static VOLUME_HOOK: RefCell<Option<Box<dyn Fn(f32)>>> = RefCell::new(None);
}

/// Liquify patch: where the phone's media volume changes go (0…1, on the UI thread).
pub fn set_volume_hook(hook: impl Fn(f32) + 'static) {
    VOLUME_HOOK.with(|h| *h.borrow_mut() = Some(Box::new(hook)));
}

pub(crate) fn call_volume_hook(v: f32) {
    VOLUME_HOOK.with(|h| {
        if let Some(hook) = h.borrow().as_ref() {
            hook(v);
        }
    });
}

/// Liquify patch: the time between two of the screen's frames, as measured (None before two came).
pub fn frame_period_ms() -> Option<f64> {
    let ns = vsync::VSYNC_PERIOD_NS.load(std::sync::atomic::Ordering::Acquire);
    (ns > 0).then_some(ns as f64 / 1e6)
}

/// Liquify patch: the phone's media volume (0…1), None before the window is up. UI thread.
pub fn media_volume() -> Option<f32> {
    CURRENT_WINDOW.with(|w| w.borrow().upgrade().and_then(|w| w.java_helper.media_volume().ok()))
}

/// Liquify patch: a haptic tap: 0 tick, 1 confirm, 2 press, 3 reject. UI thread.
pub fn haptic(kind: i32) {
    CURRENT_WINDOW.with(|w| {
        if let Some(w) = w.borrow().upgrade() {
            let _ = w.java_helper.haptic(kind);
        }
    });
}

/// Liquify patch: set the phone's media volume (0…1). UI thread.
pub fn set_media_volume(v: f32) {
    CURRENT_WINDOW.with(|w| {
        if let Some(w) = w.borrow().upgrade() {
            let _ = w.java_helper.set_media_volume(v);
        }
    });
}

/// Liquify patch: update the media session (and its notification and the foreground
/// service) with `info`. Call it on the UI thread.
pub fn media_update(info: &MediaInfo) {
    CURRENT_WINDOW.with(|w| {
        if let Some(w) = w.borrow().upgrade() {
            let _ = w.java_helper.media_update(info);
        }
    });
}

/// Liquify patch: the media notification's heart (a custom action of the session): shown
/// when `can_like`, filled when `liked`. Call it on the UI thread.
pub fn media_like(can_like: bool, liked: bool) {
    CURRENT_WINDOW.with(|w| {
        if let Some(w) = w.borrow().upgrade() {
            let _ = w.java_helper.media_like(can_like, liked);
        }
    });
}

/// Liquify patch: Liquify's own player plays from now on, or not: Android's audio focus is
/// asked for or given back. What comes of it are `Duck`, `Yield` and `Play`. UI thread.
pub fn audio_focus(plays: bool) {
    CURRENT_WINDOW.with(|w| {
        if let Some(w) = w.borrow().upgrade() {
            let _ = w.java_helper.audio_focus(plays);
        }
    });
}

/// Liquify patch: send the app to the background, as Home does: it keeps running (a back
/// gesture at the start of a music player's history shouldn't stop the music). UI thread.
pub fn move_task_to_back() {
    CURRENT_WINDOW.with(|w| {
        if let Some(w) = w.borrow().upgrade() {
            let _ = w.java_helper.move_task_to_back();
        }
    });
}

/// Liquify patch: whether the app holds `permission`. Call it on the UI thread.
pub fn has_permission(permission: &str) -> bool {
    CURRENT_WINDOW.with(|w| w.borrow().upgrade().is_some_and(|w| w.java_helper.has_permission(permission).unwrap_or(false)))
}

/// Liquify patch: ask for `permission`; Android shows its dialog. Call it on the UI thread.
pub fn request_permission(permission: &str) {
    CURRENT_WINDOW.with(|w| {
        if let Some(w) = w.borrow().upgrade() {
            let _ = w.java_helper.request_permission(permission);
        }
    });
}

/// Liquify patch: open a link in the app that handles it (an ACTION_VIEW intent). Call it
/// on the UI thread; returns false when there is no window to start it from.
pub fn open_url(url: &str) -> bool {
    CURRENT_WINDOW.with(|w| match w.borrow().upgrade() {
        Some(w) => w.java_helper.open_url(url).is_ok(),
        None => false,
    })
}

/// Liquify patch: Android's sheet for sending `text` to someone (as `open_url`).
pub fn share(text: &str) -> bool {
    CURRENT_WINDOW.with(|w| match w.borrow().upgrade() {
        Some(w) => w.java_helper.share(text).is_ok(),
        None => false,
    })
}

pub(crate) fn call_pointer_hook(position: i_slint_core::api::LogicalPosition, phase: PointerPhase) {
    POINTER_HOOK.with(|h| {
        if let Some(hook) = h.borrow().as_ref() {
            hook(position, phase);
        }
    });
}

pub struct AndroidPlatform {
    app: AndroidApp,
    window: Rc<AndroidWindowAdapter>,
    event_listener: Option<Box<dyn Fn(&PollEvent<'_>)>>,
    context: core::cell::OnceCell<i_slint_core::SlintContextWeak>,
    /// Liquify patch: the vsync-aligned clock's origin and last reading (CLOCK_MONOTONIC ns).
    clock_start_ns: i64,
    clock_last_ns: core::cell::Cell<i64>,
}

/// Liquify patch: loads the graphics driver early, beside whatever the app starts with.
pub fn warm_up_graphics() {
    glcontext::warm_up();
}

/// CLOCK_MONOTONIC in ns: the Choreographer's vsync timestamps use this clock.
fn monotonic_ns() -> i64 {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    ts.tv_sec as i64 * 1_000_000_000 + ts.tv_nsec as i64
}

impl AndroidPlatform {
    /// Instantiate a new Android backend given the [`android_activity::AndroidApp`]
    ///
    /// Pass the returned value to [`slint::platform::set_platform()`](`i_slint_core::platform::set_platform()`)
    ///
    /// # Example
    /// ```
    /// #[cfg(target_os = "android")]
    /// #[unsafe(no_mangle)]
    /// fn android_main(app: i_slint_backend_android_activity::AndroidApp) {
    ///     slint::platform::set_platform(Box::new(
    ///         i_slint_backend_android_activity::AndroidPlatform::new(app),
    ///     ))
    ///     .unwrap();
    ///     // ... your slint application ...
    /// }
    /// ```
    pub fn new(app: AndroidApp) -> Self {
        // Liquify patch: compiled shaders are kept where Android keeps an app's compiled code
        // (emptied when the app or the system is updated).
        if let Some(dir) = app.internal_data_path().and_then(|p| Some(p.parent()?.join("code_cache/shaders")))
            && std::fs::create_dir_all(&dir).is_ok()
        {
            let _ = i_slint_renderer_femtovg::opengl::PROGRAM_CACHE.set(dir);
        }
        let window = AndroidWindowAdapter::new(app.clone());
        CURRENT_WINDOW.set(Rc::downgrade(&window));
        Self {
            app,
            window,
            event_listener: None,
            context: Default::default(),
            clock_start_ns: monotonic_ns(),
            clock_last_ns: Default::default(),
        }
    }

    /// Instantiate a new Android backend given the [`android_activity::AndroidApp`]
    /// and a function to process the events.
    ///
    /// This is the same as [`AndroidPlatform::new()`], but it allow you to get notified
    /// of events.
    ///
    /// Pass the returned value to [`slint::platform::set_platform()`](`i_slint_core::platform::set_platform()`)
    ///
    /// # Example
    /// ```
    /// #[cfg(target_os = "android")]
    /// #[unsafe(no_mangle)]
    /// fn android_main(app: i_slint_backend_android_activity::AndroidApp) {
    ///     slint::platform::set_platform(Box::new(
    ///         i_slint_backend_android_activity::AndroidPlatform::new_with_event_listener(
    ///             app,
    ///             |event| { eprintln!("got event {event:?}") }
    ///         ),
    ///     ))
    ///     .unwrap();
    ///     // ... your slint application ...
    /// }
    /// ```
    pub fn new_with_event_listener(
        app: AndroidApp,
        listener: impl Fn(&PollEvent<'_>) + 'static,
    ) -> Self {
        let mut this = Self::new(app);
        this.event_listener = Some(Box::new(listener));
        this
    }
}

impl i_slint_core::platform::Platform for AndroidPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.window.clone())
    }

    /// Liquify patch: a vsync-aligned clock. While the vsync driver runs (animations), the
    /// time is the start of the current vsync interval, so each frame advances animations
    /// by exactly one refresh period however late the loop wakes up. Read from the plain
    /// clock instead, 120 Hz frames that reached the screen 8.33 ms apart advanced their
    /// animations by 6 to 12 ms (measured), an uneven pace that reads as judder. When no
    /// vsync is recent (idle), it is the plain clock; it never goes backwards.
    fn duration_since_start(&self) -> core::time::Duration {
        use std::sync::atomic::Ordering;
        let now = monotonic_ns();
        let vsync = vsync::LAST_VSYNC_NS.load(Ordering::Acquire);
        let period = vsync::VSYNC_PERIOD_NS.load(Ordering::Acquire);
        let mut t = now;
        if vsync > 0 && period > 0 && now >= vsync && now - vsync < 4 * period {
            t = vsync + (now - vsync) / period * period;
        }
        let t = t.max(self.clock_last_ns.get());
        self.clock_last_ns.set(t);
        core::time::Duration::from_nanos((t - self.clock_start_ns).max(0) as u64)
    }
    fn run_event_loop(&self) -> Result<(), PlatformError> {
        let ctx = self
            .context
            .get()
            .and_then(|ctx| ctx.upgrade())
            .expect("the event loop runs inside the context that owns this platform");
        let vsync = vsync::VsyncDriver::new(self.app.create_waker());
        // Liquify patch: while Slint animates (and for FAST_HOLD after), vote for the
        // display's top refresh rate on the window; withdraw the vote when idle, so the panel
        // can slow down. Without a vote, a 120 Hz panel can run animations at 60 Hz once no
        // finger is down (measured on MagicOS: 60.8 fps 4 s after the last touch). Stock
        // Android follows the vote; MagicOS's Dynamic refresh mode only sometimes does.
        const FAST_HOLD: Duration = Duration::from_millis(1500);
        let top_hz = self.window.java_helper.max_refresh_rate().unwrap_or(0.0);
        let set_fast = |on: bool| {
            if top_hz > 60.5
                && let Some(w) = self.app.native_window()
            {
                let _ = crate::glcontext::vote_frame_rate(&w, if on { top_hz } else { 0.0 });
            }
        };
        let mut fast = false;
        let mut last_animation = std::time::Instant::now();
        loop {
            let mut timeout = ctx.duration_until_next_timer_update();
            // While animating, the vsync thread wakes this loop at each display refresh
            // so rendering tracks the refresh rate instead of a fixed poll timeout.
            let animating = self.window.window.has_active_animations();
            let now = std::time::Instant::now();
            if animating {
                last_animation = now;
                if !fast {
                    fast = true;
                    set_fast(true);
                }
            } else if fast {
                let idle = now - last_animation;
                if idle >= FAST_HOLD {
                    fast = false;
                    set_fast(false);
                } else {
                    // Wake up to hand the display back once the hold is over.
                    let left = FAST_HOLD - idle;
                    timeout = Some(timeout.map_or(left, |t| t.min(left)));
                }
            }
            vsync.set_animating(animating);
            if animating && !vsync.is_driving() {
                // The vsync thread is not driving frames (still starting, or unavailable);
                // fall back to a periodic wakeup so animations still advance.
                let frame_duration = Duration::from_millis(10);
                timeout = Some(timeout.map_or(frame_duration, |x| x.min(frame_duration)));
            }
            // `request_redraw()` only raises the flag, so a request issued outside the
            // poll would otherwise wait here for an unrelated wakeup.
            if self.window.pending_redraw.get() {
                timeout = Some(Duration::ZERO);
            }
            let mut r = Ok(ControlFlow::Continue(()));
            self.app.poll_events(timeout, |e| {
                ctx.update_timers_and_animations();
                r = self.window.process_event(&e);
                if let Some(event_listener) = &self.event_listener {
                    event_listener(&e)
                }
            });
            if r?.is_break() {
                break;
            }
            if self.window.pending_redraw.take() {
                self.window.do_render()?;
            }
        }
        Ok(())
    }

    fn new_event_loop_proxy(&self) -> Option<Box<dyn i_slint_core::platform::EventLoopProxy>> {
        Some(Box::new(AndroidEventLoopProxy {
            event_queue: self.window.event_queue.clone(),
            waker: self.app.create_waker(),
        }))
    }

    fn set_clipboard_text(&self, text: &str, clipboard: Clipboard) {
        if clipboard == Clipboard::DefaultClipboard {
            self.window
                .java_helper
                .set_clipboard(text)
                .unwrap_or_else(|e| javahelper::print_jni_error(&self.app, e));
        }
    }

    fn clipboard_text(&self, clipboard: Clipboard) -> Option<String> {
        if clipboard == Clipboard::DefaultClipboard {
            self.window
                .java_helper
                .get_clipboard()
                .unwrap_or_else(|e| javahelper::print_jni_error(&self.app, e))
        } else {
            None
        }
    }

    fn bind_context(&self, ctx: i_slint_core::SlintContextWeak, _: i_slint_core::InternalToken) {
        let _ = self.context.set(ctx.clone());
        let ctx = ctx.upgrade().expect("bind_context called while the SlintContext is still alive");
        let night_mode = self
            .window
            .java_helper
            .color_scheme()
            .unwrap_or_else(|e| javahelper::print_jni_error(&self.app, e));
        self.window.java_helper.set_system_colors(&ctx, night_mode);
        self.window.java_helper.set_motion_preference(&ctx);
        if let Ok(scale) = self.window.java_helper.font_scale()
            && let Some(size) = javahelper::font_scale_to_logical_length(scale)
        {
            ctx.set_platform_default_font_size(Some(size));
        }
    }

    fn long_press_interval(&self, _: i_slint_core::InternalToken) -> Duration {
        self.window.java_helper.long_press_timeout().unwrap_or(Duration::from_millis(500))
    }
}

enum Event {
    Quit,
    Other(Box<dyn FnOnce() + Send + 'static>),
}

type EventQueue = Arc<Mutex<Vec<Event>>>;

struct AndroidEventLoopProxy {
    event_queue: EventQueue,
    waker: android_activity::AndroidAppWaker,
}

impl i_slint_core::platform::EventLoopProxy for AndroidEventLoopProxy {
    fn quit_event_loop(&self) -> Result<(), EventLoopError> {
        self.event_queue.lock().unwrap().push(Event::Quit);
        self.waker.wake();
        Ok(())
    }

    fn invoke_from_event_loop(
        &self,
        event: Box<dyn FnOnce() + Send>,
    ) -> Result<(), EventLoopError> {
        self.event_queue.lock().unwrap().push(Event::Other(event));
        self.waker.wake();
        Ok(())
    }
}

pub fn set_requested_graphics_api(
    requested_graphics_api: Option<i_slint_core::graphics::RequestedGraphicsAPI>,
) -> Result<(), PlatformError> {
    let Some(adapter) = CURRENT_WINDOW.with_borrow(|x| x.upgrade()) else {
        return Err(format!("On Android a graphics API for Slint can only be requested after calling slint::android::init()").into());
    };
    adapter.set_requested_graphics_api(requested_graphics_api);
    Ok(())
}
