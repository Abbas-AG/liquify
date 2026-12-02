//! Phase 0 of the Android port: Liquify's Liquid Glass (patched Slint + femtovg) on a phone.

slint::include_modules!();

/// HONOR/MagicOS encrypts app logs in logcat, so the log also goes to a file in the
/// app's private data dir (read it with `adb shell run-as <package> cat files/liquify.log`
/// on a debuggable build).
struct FileLog(std::sync::Mutex<std::fs::File>);

impl log::Log for FileLog {
    fn enabled(&self, m: &log::Metadata) -> bool {
        m.level() <= log::Level::Info || m.target().starts_with("liquify")
    }
    fn log(&self, r: &log::Record) {
        if self.enabled(r.metadata()) {
            use std::io::Write;
            let t = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs_f64() % 1000.0)
                .unwrap_or(0.0);
            if let Ok(mut f) = self.0.lock() {
                let _ = writeln!(f, "{t:8.3} {:5} {}: {}", r.level(), r.target(), r.args());
                let _ = f.flush();
            }
        }
    }
    fn flush(&self) {}
}

#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
fn android_main(app: slint::android::AndroidApp) {
    DATA_DIR.with(|d| *d.borrow_mut() = app.internal_data_path());
    if let Some(dir) = app.internal_data_path() {
        if let Ok(f) = std::fs::File::create(dir.join("liquify.log")) {
            let _ = log::set_boxed_logger(Box::new(FileLog(std::sync::Mutex::new(f))));
            log::set_max_level(log::LevelFilter::Debug);
        }
    }
    std::panic::set_hook(Box::new(|info| log::error!("panic: {info}")));
    log::info!("android_main: started");

    // Log the activity lifecycle (which event ends the loop?).
    let listener = |e: &slint::android::android_activity::PollEvent<'_>| {
        use slint::android::android_activity::{MainEvent, PollEvent};
        match e {
            PollEvent::Main(MainEvent::InputAvailable) => {}
            PollEvent::Main(MainEvent::Resume { .. }) => log::info!("main event: Resume"),
            PollEvent::Main(m) => log::info!("main event: {m:?}"),
            _ => {}
        }
    };
    if let Err(e) = slint::android::init_with_event_listener(app, listener) {
        log::error!("slint android init failed: {e}");
        return;
    }
    log::info!("android_main: slint initialised");
    match run() {
        Ok(()) => log::info!("android_main: event loop ended"),
        Err(e) => log::error!("glass check failed: {e}"),
    }
}

/// Frame pacing per burst of frames (frames less than 100 ms apart), split into frames
/// drawn with a finger down and hands-free ones (the springs and settles after a release,
/// the glide test). On a 120 Hz panel an interval over 10.5 ms is a missed refresh.
#[derive(Default)]
struct Bursts {
    last: Option<std::time::Instant>,
    start: Option<std::time::Instant>,
    /// (interval ms, finger down when the frame was drawn)
    intervals: Vec<(f64, bool)>,
    draw_ms: Vec<f64>,
    draw_start: Option<std::time::Instant>,
}

impl Bursts {
    fn before(&mut self) {
        self.draw_start = Some(std::time::Instant::now());
    }
    fn after(&mut self, finger_down: bool) {
        let now = std::time::Instant::now();
        if let Some(s) = self.draw_start.take() {
            self.draw_ms.push((now - s).as_secs_f64() * 1000.0);
        }
        match self.last {
            Some(prev) if now - prev < std::time::Duration::from_millis(100) => {
                self.intervals.push(((now - prev).as_secs_f64() * 1000.0, finger_down));
            }
            _ => {
                self.report();
                self.start = Some(now);
            }
        }
        self.last = Some(now);
    }
    fn close_if_idle(&mut self) {
        if self.last.is_some_and(|l| l.elapsed() > std::time::Duration::from_millis(250)) {
            self.report();
            self.last = None;
        }
    }
    fn report(&mut self) {
        let all = std::mem::take(&mut self.intervals);
        // How long after the last touch ended this burst began (HONOR boosts to 120 Hz
        // for a while after a touch).
        let since_touch = match (self.start, LAST_UP.with(|l| l.get())) {
            (Some(s), Some(up)) if s >= up => format!("{:.1} s after the last touch", (s - up).as_secs_f64()),
            (Some(_), Some(_)) => "touch during it".to_string(),
            _ => "no touch yet".to_string(),
        };
        let mut draw = std::mem::take(&mut self.draw_ms);
        for (label, down) in [("finger down", true), ("hands-free ", false)] {
            let mut v: Vec<f64> = all.iter().filter(|(_, d)| *d == down).map(|(ms, _)| *ms).collect();
            if v.len() < 12 {
                continue;
            }
            v.sort_by(|a, b| a.total_cmp(b));
            let pct = |q: f64| v[((v.len() - 1) as f64 * q).round() as usize];
            let slow = v.iter().filter(|ms| **ms > 10.5).count();
            log::info!(
                "burst {label}: {:3} frames {:5.1} fps · interval p50 {:5.2} p95 {:5.2} max {:6.2} ms · {:4.1}% slower than 120 Hz · {since_touch}",
                v.len(),
                v.len() as f64 * 1000.0 / v.iter().sum::<f64>(),
                pct(0.5),
                pct(0.95),
                v[v.len() - 1],
                slow as f64 * 100.0 / v.len() as f64,
            );
        }
        if draw.len() >= 12 {
            draw.sort_by(|a, b| a.total_cmp(b));
            log::info!("      draw p50 {:.2} ms, max {:.2} ms", draw[draw.len() / 2], draw[draw.len() - 1]);
        }
    }
}

/// Animation-step meter: the glide pill's x at every frame, written to
/// files/glide-N.csv (ms since the first sample, x in px) once a glide ends, to check
/// offline how much animation time each frame advanced.
#[derive(Default)]
struct Glide {
    t0: Option<std::time::Instant>,
    samples: Vec<(f64, f32)>,
    n: u32,
}

thread_local! {
    static GLIDE: std::cell::RefCell<Glide> = Default::default();
    static DATA_DIR: std::cell::RefCell<Option<std::path::PathBuf>> = const { std::cell::RefCell::new(None) };
    static BURSTS: std::cell::RefCell<Bursts> = Default::default();
    static FINGER_DOWN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static LAST_UP: std::cell::Cell<Option<std::time::Instant>> = const { std::cell::Cell::new(None) };
}

fn run() -> Result<(), slint::PlatformError> {
    let ui = GlassCheck::new()?;
    log::info!("ui created; window size {:?}", ui.window().size());
    // A touch screen: drags track the finger directly (Motion.touch).
    ui.global::<State>().set_touch(true);

    // Touches, for the frame meter (finger down or not). The glass's highlights don't
    // follow the finger on a touch screen (GlassMath.light), so nothing feeds State.pointer-*.
    #[cfg(target_os = "android")]
    {
        use i_slint_backend_android_activity::PointerPhase;
        i_slint_backend_android_activity::set_pointer_hook(move |_, phase| {
            FINGER_DOWN.with(|f| f.set(matches!(phase, PointerPhase::Down | PointerPhase::Move)));
            if matches!(phase, PointerPhase::Up | PointerPhase::Cancel) {
                LAST_UP.with(|l| l.set(Some(std::time::Instant::now())));
            }
        });
    }

    let weak = ui.as_weak();
    ui.on_toggle_dark(move || {
        if let Some(ui) = weak.upgrade() {
            let s = ui.global::<State>();
            s.set_dark(!s.get_dark());
        }
    });

    let idle = slint::Timer::default();
    idle.start(slint::TimerMode::Repeated, std::time::Duration::from_millis(300), || {
        BURSTS.with(|b| b.borrow_mut().close_if_idle());
        GLIDE.with(|g| {
            let mut g = g.borrow_mut();
            let idle = g.samples.last().is_some_and(|_| g.t0.is_some_and(|t0| {
                t0.elapsed().as_secs_f64() * 1000.0 - g.samples.last().unwrap().0 > 250.0
            }));
            if idle {
                if g.samples.len() > 20 {
                    g.n += 1;
                    let name = format!("glide-{}.csv", g.n);
                    let body: String = g.samples.iter().map(|(t, x)| format!("{t:.3},{x:.3}\n")).collect();
                    DATA_DIR.with(|d| if let Some(d) = d.borrow().as_ref() { let _ = std::fs::write(d.join(&name), body); });
                    log::info!("glide samples: {} frames -> {name}", g.samples.len());
                }
                g.samples.clear();
                g.t0 = None;
            }
        });
    });

    let weak = ui.as_weak();
    ui.window()
        .set_rendering_notifier(move |state, api| match state {
            slint::RenderingState::RenderingSetup => {
                let api = match api {
                    slint::GraphicsAPI::NativeOpenGL { .. } => "OpenGL ES (femtovg)",
                    _ => "other",
                };
                log::info!("rendering set up: {api}");

                if let Some(ui) = weak.upgrade() {
                    ui.set_renderer(api.into());
                }
            }
            slint::RenderingState::BeforeRendering => BURSTS.with(|b| b.borrow_mut().before()),
            slint::RenderingState::AfterRendering => {
                static FIRST: std::sync::Once = std::sync::Once::new();
                FIRST.call_once(|| log::info!("first frame rendered"));
                let down = FINGER_DOWN.with(|f| f.get());
                BURSTS.with(|b| b.borrow_mut().after(down));
                if let Some(ui) = weak.upgrade() {
                    let x = ui.get_pill_x();
                    GLIDE.with(|g| {
                        let mut g = g.borrow_mut();
                        if g.samples.last().map_or(true, |(_, last)| (last - x).abs() > 0.001) {
                            let now = std::time::Instant::now();
                            let t0 = *g.t0.get_or_insert(now);
                            g.samples.push(((now - t0).as_secs_f64() * 1000.0, x));
                        }
                    });
                }
            }
            _ => {}
        })
        .ok();

    ui.run()
}
