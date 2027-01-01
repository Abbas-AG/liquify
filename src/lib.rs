//! Liquify — native Rust music player for Linux (and, on the `android` branch, Android).
//!
//! The app is this library: the desktop binary (src/main.rs) calls [`run_desktop`],
//! Android loads it as a shared library and enters at `android_main`.
//!
//! Layers (see README "Architecture"):
//! * `core`     — settings, SQLite library, Spotify Web API, artwork, lyrics
//! * `playback` — local engine, librespot engine, web-player bridge, queue
//! * `system`   — MPRIS, tray, notifications, sleep, portal, single instance
//! * `ui`       — Slint UI (GPU-rendered, no browser engine)

#[cfg(not(target_os = "android"))]
mod record;
mod core;
mod playback;
mod system;
mod ui;
#[cfg(target_os = "android")]
mod android;
#[cfg(target_os = "android")]
mod android_web;

use crate::core::{config, spotify_api::Spotify};
use crate::playback::spotify_engine::{self, Engine};
#[cfg(not(target_os = "android"))]
use crate::core::{art::ArtCache, library::Library};
#[cfg(not(target_os = "android"))]
use crate::playback::Player;
#[cfg(not(target_os = "android"))]
use parking_lot::Mutex;
#[cfg(not(target_os = "android"))]
use slint::ComponentHandle;
#[cfg(not(target_os = "android"))]
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

/// A test resize (LIQUIFY_TEST_RESIZE) is under way: its frames count as an
/// animation burst for LIQUIFY_FRAME_STATS.
pub static RESIZING: AtomicBool = AtomicBool::new(false);

/// Hand a URL to the desktop (xdg-open): the Spotify login page, and
/// open.spotify.com links, which open in Spotify's app when it's installed.
#[cfg(target_os = "linux")]
pub fn open_url(url: &str) {
    if let Ok(mut child) = std::process::Command::new("xdg-open").arg(url).spawn() {
        std::thread::spawn(move || child.wait());
    }
}

#[cfg(windows)]
pub fn open_url(url: &str) {
    let _ = system::windows_shell::open(url);
}

/// Android: an ACTION_VIEW intent (browser, or Spotify's app for its links), started on
/// the UI thread whichever thread asks.
#[cfg(target_os = "android")]
pub fn open_url(url: &str) {
    let url = url.to_string();
    let _ = slint::invoke_from_event_loop(move || {
        if !i_slint_backend_android_activity::open_url(&url) {
            log::warn!("couldn't open {url}");
        }
    });
}

/// Android's sheet for sending a link to someone (on the UI thread).
#[cfg(target_os = "android")]
pub fn share(link: &str) {
    if !i_slint_backend_android_activity::share(link) {
        log::warn!("couldn't share a link");
    }
}

/// (Only a phone's sheets offer it.)
#[cfg(not(target_os = "android"))]
pub fn share(link: &str) {
    open_url(link);
}

/// The HTTP client builder every request starts from. On Android, servers are checked
/// against the phone's system CA store (see `android::tls_config`): reqwest's own rustls
/// set-up goes through rustls-platform-verifier, which there needs JNI set-up and its Java
/// classes in the app.
pub fn http_client_builder() -> reqwest::ClientBuilder {
    let b = reqwest::Client::builder().dns_resolver(core::net::Twice);
    #[cfg(target_os = "android")]
    let b = match android::tls_config() {
        Some(c) => b.tls_backend_preconfigured(c),
        None => b,
    };
    // Windows' own proxy setting, looked up for each new connection: VPN programs switch it on
    // and off. (Spotify's own connection, librespot's, doesn't go through it.)
    #[cfg(windows)]
    let b = b.proxy(reqwest::Proxy::custom(|url| {
        let to = url.as_str().parse().ok()?;
        Some(hyper_util::client::proxy::matcher::Matcher::from_system().intercept(&to)?.uri().to_string())
    }));
    b
}

/// Choose rustls' crypto backend for the whole process. Both `ring` (via
/// librespot's HTTP stack) and `aws-lc-rs` (via reqwest) are compiled in, and
/// rustls panics on the first TLS connection if it has to guess.
pub fn install_crypto_provider() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
}

/// [`connect_engine`] as Liquify starts: with no connection yet, again until there is one.
pub(crate) async fn connect_engine_at_start(spotify: &Spotify, engine: &Engine) {
    let mut wait = 5;
    while let Err(e) = connect_engine(spotify, engine).await {
        log::warn!("Spotify reconnect failed: {e}");
        if config::credentials_refused(&format!("{e:#}")) {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_secs(wait)).await;
        wait = (wait * 2).min(120);
        // Signed in or out meanwhile: nothing left to do.
        let s = engine.status();
        if s.connected || s.connecting || !(s.has_credentials || spotify.has_refresh_token()) {
            return;
        }
    }
}

/// Start Spotify playback using whatever login we have: librespot's stored
/// credentials, else a fresh access token from the saved Spotify login.
pub async fn connect_engine(spotify: &Spotify, engine: &Engine) -> anyhow::Result<()> {
    let s = config::load_settings();
    let free_route = !s.last_tier.is_empty() && !spotify_engine::tier_uses_librespot(Some(&s.last_tier));
    if engine.status().has_credentials || free_route {
        match engine.start(None, None).await {
            // Saved credentials Spotify refuses (see config::credentials_refused): the
            // account's token, below, signs in and saves fresh ones.
            Err(e) if config::credentials_refused(&format!("{e:#}")) && spotify.has_refresh_token() => {
                log::info!("Spotify refused the saved login; signing in with the account's token");
            }
            r => return r,
        }
    }
    if !spotify.has_refresh_token() {
        anyhow::bail!("Not logged in to Spotify");
    }
    let token = spotify.access_token(false).await?;
    let hint = crate::core::catalog::me(spotify).await.ok().map(|m| m.product).filter(|p| !p.is_empty());
    engine.start(Some(token), hint).await
}

/// On NVIDIA-only systems, tell libglvnd to load just NVIDIA's EGL. By
/// default it also initialises Mesa (and LLVM) while probing vendors, which
/// costs ~55 MB of private memory that is never used. Skipped when any other
/// GPU driver is present (hybrid laptops) or the user set the variable.
#[cfg(target_os = "linux")]
fn prefer_nvidia_egl() {
    const NV: &str = "/usr/share/glvnd/egl_vendor.d/10_nvidia.json";
    if std::env::var_os("__EGL_VENDOR_LIBRARY_FILENAMES").is_some() || !std::path::Path::new(NV).exists() {
        return;
    }
    let Ok(cards) = std::fs::read_dir("/sys/class/drm") else { return };
    let drivers: Vec<String> = cards
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().starts_with("card") && !e.file_name().to_string_lossy().contains('-'))
        .filter_map(|e| std::fs::read_link(e.path().join("device/driver")).ok())
        .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .collect();
    if !drivers.is_empty() && drivers.iter().all(|d| d == "nvidia") {
        // SAFETY: called first thing in main, before any thread exists.
        unsafe { std::env::set_var("__EGL_VENDOR_LIBRARY_FILENAMES", NV) };
    }
}

/// Frame-timing diagnostics (`LIQUIFY_FRAME_STATS=1`). Every frame rendered
/// while Slint reports an active animation belongs to an animation burst;
/// when animations stop, the burst is reported with its frame-interval
/// distribution, the refreshes it missed on the display it ran on, and the
/// time each frame took to build, submit and finish on the GPU
/// (BeforeRendering → AfterRendering + glFinish).
/// Intervals are taken after each frame is rendered and handed to the
/// compositor; on Wayland the next frame waits for the compositor's frame
/// callback, so they follow the rate at which frames are presented.
#[cfg(not(target_os = "android"))]
#[derive(Default)]
struct FrameStats {
    last: Option<std::time::Instant>,
    /// Whether the last frame was drawn while animating. Only intervals
    /// between two animating frames count: a frame without animation (a
    /// progress-bar tick, a click's instant change) is not part of the
    /// burst, and the time from it to the next animation is not a frame
    /// interval. (Counting it made the first interval of a burst the time
    /// since the last progress tick, up to 250 ms.)
    last_animating: bool,
    intervals: Vec<f64>,
    /// CPU time to build and submit each frame of the burst (ms).
    render_ms: Vec<f64>,
    render_started: Option<std::time::Instant>,
    /// The display during the current burst, and the last one logged.
    display: Option<system::display::Display>,
    /// LIQUIFY_FRAME_STATS=verbose: every frame drawn (animating or not) and
    /// their render time, logged every 5 s.
    all_frames: u32,
    all_render_ms: f64,
    all_since: Option<std::time::Instant>,
    logged_display: Option<system::display::Display>,
}

#[cfg(not(target_os = "android"))]
impl FrameStats {
    fn before_rendering(&mut self) {
        self.render_started = Some(std::time::Instant::now());
    }

    /// `animating`: an animation was running when this frame was drawn.
    fn frame(&mut self, animating: bool, window: &slint::Window) {
        let now = std::time::Instant::now();
        let render_ms = self.render_started.take().map(|t| (now - t).as_secs_f64() * 1000.0);
        if std::env::var("LIQUIFY_FRAME_STATS").is_ok_and(|v| v == "verbose") {
            self.all_frames += 1;
            self.all_render_ms += render_ms.unwrap_or(0.0);
            let since = *self.all_since.get_or_insert(now);
            if now - since >= std::time::Duration::from_secs(5) {
                let secs = (now - since).as_secs_f64();
                log::info!(
                    "frames: {:.1}/s, render {:.2} ms each ({:.1} ms/s), position ticks {:.1}/s",
                    self.all_frames as f64 / secs,
                    self.all_render_ms / self.all_frames.max(1) as f64,
                    self.all_render_ms / secs,
                    ui::nowplaying_ticks() as f64 / secs
                );
                (self.all_frames, self.all_render_ms, self.all_since) = (0, 0.0, Some(now));
            }
        }
        // LIQUIFY_FRAME_STATS=frames: every frame, its CPU time and the window's size.
        if std::env::var("LIQUIFY_FRAME_STATS").is_ok_and(|v| v == "frames") {
            let size = window.size();
            log::info!("frame {:.2} ms{} {}x{}", render_ms.unwrap_or(0.0), if animating { " animating" } else { "" }, size.width, size.height);
        }
        if animating {
            match self.last {
                // A gap means a new animation, not a 5 s frame.
                Some(prev) if self.last_animating && now - prev < std::time::Duration::from_millis(250) => {
                    if self.intervals.is_empty() {
                        self.display = system::display::current(window);
                    }
                    let ms = (now - prev).as_secs_f64() * 1000.0;
                    // LIQUIFY_FRAME_STATS=verbose: every long gap, as it happens.
                    if ms > 40.0 && std::env::var("LIQUIFY_FRAME_STATS").is_ok_and(|v| v == "verbose") {
                        log::info!("frame gap {ms:.1} ms before frame {} (rendered in {:.2} ms)", self.intervals.len() + 1, render_ms.unwrap_or(0.0));
                    }
                    self.intervals.push(ms)
                }
                // This frame starts a burst.
                _ => self.report(),
            }
            // After a report, so render_ms[0] is the burst's first frame.
            self.render_ms.extend(render_ms);
        } else {
            self.report();
        }
        self.last = Some(now);
        self.last_animating = animating;
    }

    /// Report a burst once no frame has arrived for 250 ms.
    fn close_if_idle(&mut self) {
        if self.last.is_some_and(|l| l.elapsed() >= std::time::Duration::from_millis(250)) && !self.intervals.is_empty() {
            self.report();
            self.last = None;
        }
    }

    fn report(&mut self) {
        let mut v = std::mem::take(&mut self.intervals);
        let mut r = std::mem::take(&mut self.render_ms);
        if v.len() < 10 {
            return;
        }
        // The longest gap: where in the burst, and how much of it the frame
        // that ended it spent rendering (the rest went to work between
        // frames, or to waiting for the compositor). render_ms[0] is the
        // burst's first frame, which no interval ends.
        let (gap_at, gap) = v.iter().copied().enumerate().max_by(|a, b| a.1.total_cmp(&b.1)).unwrap_or((0, 0.0));
        let gap_render = r.get(gap_at + 1).copied().unwrap_or(0.0);
        r.sort_by(|a, b| a.total_cmp(b));
        let rp = |p: f64| if r.is_empty() { 0.0 } else { r[((r.len() - 1) as f64 * p).round() as usize] };
        if self.display != self.logged_display {
            if let Some(d) = &self.display {
                log::info!("display: {d}");
            }
            self.logged_display = self.display.clone();
        }
        let secs: f64 = v.iter().sum::<f64>() / 1000.0;
        let missed = match &self.display {
            Some(d) => format!("{} missed refreshes at {:.2} Hz", d.missed_refreshes(&v), d.hz()),
            None => "display rate unknown".to_string(),
        };
        v.sort_by(|a, b| a.total_cmp(b));
        let pct = |p: f64| v[((v.len() - 1) as f64 * p).round() as usize];
        log::info!(
            "frame burst: {} frames in {:.2} s = {:.1} fps | interval ms p50 {:.2} p95 {:.2} p99 {:.2} max {:.2} (frame {gap_at}, rendered in {gap_render:.2}) | {missed} | {} p50 {:.2} p95 {:.2} max {:.2}",
            v.len() + 1,
            secs,
            v.len() as f64 / secs,
            pct(0.5),
            pct(0.95),
            pct(0.99),
            gap,
            if std::env::var("LIQUIFY_FRAME_STATS").is_ok_and(|v| v == "gpu") { "frame cost ms (CPU+GPU)" } else { "frame CPU ms" },
            rp(0.5),
            rp(0.95),
            rp(1.0),
        );
    }
}

/// Inter, Liquify's typeface (Windows doesn't have it): in the program itself, unpacked once
/// for Slint, which reads SLINT_FONT_PATH when it first lays out text. Other scripts come
/// from Windows' own fonts.
#[cfg(windows)]
fn fonts_for_windows() {
    const INTER: &[u8] = include_bytes!("../packaging/android/assets/fonts/Inter.ttc");
    let file = config::data_dir().join("Inter.ttc");
    let there = std::fs::metadata(&file).is_ok_and(|m| m.len() == INTER.len() as u64) || (std::fs::create_dir_all(config::data_dir()).is_ok() && std::fs::write(&file, INTER).is_ok());
    // (An older Liquify that's still open holds on to its file, and that one does as well.)
    if there || file.exists() {
        // SAFETY: called first thing in main, before any thread exists.
        unsafe { std::env::set_var("SLINT_FONT_PATH", &file) };
    }
}

/// The desktop app: everything `main` used to do.
#[cfg(not(target_os = "android"))]
pub fn run_desktop() -> anyhow::Result<()> {
    let r = start_desktop();
    // (Windows shows nobody what a program without a console returns.)
    #[cfg(windows)]
    if let Err(e) = &r {
        log::error!("{e:#}");
        system::windows_shell::say_why(e);
    }
    r
}

#[cfg(not(target_os = "android"))]
fn start_desktop() -> anyhow::Result<()> {
    let started = std::time::Instant::now();
    // Two malloc arenas, before any thread exists: the UI thread keeps the
    // main one and every worker shares the second. glibc's default (8 per
    // core) let each tokio/blocking thread grow an arena of its own whose
    // freed memory stayed mapped: 15 MB more PSS at idle, measured.
    #[cfg(target_os = "linux")]
    unsafe { libc::mallopt(libc::M_ARENA_MAX, 2) };
    // Profiling (dev only): lets a sampler such as eu-stack attach although
    // it isn't Liquify's parent (Yama ptrace_scope 1).
    #[cfg(target_os = "linux")]
    if std::env::var_os("LIQUIFY_ALLOW_PTRACE").is_some() {
        unsafe { libc::prctl(libc::PR_SET_PTRACER, libc::PR_SET_PTRACER_ANY) };
    }
    #[cfg(target_os = "linux")]
    prefer_nvidia_egl();
    #[cfg(windows)]
    {
        system::windows_shell::init();
        fonts_for_windows();
    }
    install_crypto_provider();
    // Riffle's folders become Liquify's (first start after the rename).
    #[cfg(target_os = "linux")]
    let moved = core::migrate::from_riffle();
    system::logbuf::init("warn,liquify=info");
    #[cfg(target_os = "linux")]
    for m in moved {
        log::info!("{m}");
    }

    if std::env::args().any(|a| a == "--version") {
        println!("Liquify {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    // Files passed on the command line / by "Open with" (file paths or file:// URIs).
    let files: Vec<String> = std::env::args()
        .skip(1)
        .filter(|a| !a.starts_with("--"))
        .filter_map(|a| if a.starts_with("file://") { url::Url::parse(&a).ok()?.to_file_path().ok() } else { Some(std::path::PathBuf::from(a)) })
        .filter(|p| p.is_file() && crate::core::library::is_audio(p))
        // (Windows' canonical form, \\?\C:\…, isn't how the library names its files.)
        .filter_map(|p| if cfg!(windows) { std::path::absolute(p).ok() } else { std::fs::canonicalize(p).ok() })
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    let spotify_uri = std::env::args().skip(1).find_map(|a| crate::core::model::parse_spotify_link(&a));
    #[cfg(windows)]
    {
        let asked = |what: &str| std::env::args().any(|a| a == what);
        if asked("--uninstall") {
            system::windows_install::uninstall(asked("--quiet"));
            return Ok(());
        }
        if asked("--install") {
            system::windows_install::setup();
            return Ok(());
        }
    }
    if system::instance::signal_existing(&files, spotify_uri.as_deref()) {
        log::info!("Liquify is already running; asked it to show its window");
        return Ok(());
    }
    // Windows: no console to print to, so the log also goes to a file (%APPDATA%\liquify),
    // once this is the Liquify that runs (a second start would move the first one's away).
    #[cfg(windows)]
    {
        let _ = std::fs::create_dir_all(core::config::data_dir());
        system::logbuf::also_to_file(&core::config::data_dir().join("liquify.log"));
        log::info!("Liquify {} on {}", env!("CARGO_PKG_VERSION"), system::windows_shell::version());
        std::panic::set_hook(Box::new(|i| log::error!("{i}")));
    }

    #[cfg(windows)]
    if !system::update::portable() {
        let _ = std::thread::Builder::new().name("liquify-setup".into()).spawn(system::windows_install::setup);
    }

    // Small runtime: 2 workers is plenty for a music player's I/O; blocking
    // work (SQLite, decoding artwork, pw-dump) goes to a capped blocking pool.
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .max_blocking_threads(8)
        .thread_keep_alive(std::time::Duration::from_secs(10))
        .thread_name("liquify-rt")
        .enable_all()
        .build()?;
    let _guard = rt.enter();
    log::debug!("startup: runtime at {} ms", started.elapsed().as_millis());

    let settings = config::load_settings_at_start();
    let library = Arc::new(Mutex::new(anyhow::Context::with_context(Library::open(&config::data_dir().join("library.sqlite3")), || format!("Liquify can't use its folder, {}", config::data_dir().display()))?));
    let spotify = Arc::new(Spotify::new());
    let art = Arc::new(ArtCache::new(spotify.http().clone(), config::cache_dir().join("art")));
    {
        let a = art.clone();
        rt.spawn_blocking(move || a.prune_disk());
    }
    let (player, np_rx, notices) = Player::new(library.clone());
    player.set_elsewhere(crate::playback::elsewhere::Elsewhere::new((*spotify).clone(), library.clone(), player.engine.clone()));
    log::debug!("startup: settings, library, player at {} ms", started.elapsed().as_millis());
    let (sys_tx, mut sys_rx) = tokio::sync::mpsc::unbounded_channel();

    // ---- window: Wayland app-id, optional KWin blur, saved size
    let blur = settings.window_blur;
    let (w, h) = (settings.window_width.max(640), settings.window_height.max(480));
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name("femtovg".into())
        .with_winit_window_attributes_hook(move |attrs| {
            #[cfg(target_os = "linux")]
            let attrs = {
                use winit::platform::wayland::WindowAttributesExtWayland;
                use winit::platform::x11::WindowAttributesExtX11;
                let attrs = WindowAttributesExtWayland::with_name(attrs, system::sandbox::app_id(), "liquify");
                WindowAttributesExtX11::with_name(attrs, system::sandbox::app_id(), "Liquify")
            };
            // (Liquify's own title bar, and its own round corners, 36 px as on Linux: Windows'
            // corners (8 px), border and shadow would follow the window's rectangle around them.)
            #[cfg(windows)]
            let attrs = {
                use winit::platform::windows::{CornerPreference, IconExtWindows, WindowAttributesExtWindows};
                attrs.with_window_icon(winit::window::Icon::from_resource(1, None).ok()).with_undecorated_shadow(false).with_corner_preference(CornerPreference::DoNotRound)
            };
            // (Transparent for the window's round corners: see ui::frame, app.slint `framed`.)
            let attrs = if blur || cfg!(any(target_os = "linux", windows)) { attrs.with_transparent(true) } else { attrs };
            if blur { attrs.with_blur(true) } else { attrs }
        })
        .select()?;

    let svc = ui::Services {
        rt: rt.handle().clone(),
        spotify: spotify.clone(),
        player: player.clone(),
        library: library.clone(),
        art,
        #[cfg(target_os = "linux")]
        session_bus: Arc::new(tokio::sync::OnceCell::new()),
        #[cfg(target_os = "linux")]
        tray: Arc::new(std::sync::OnceLock::new()),
    };
    #[cfg(target_os = "linux")]
    let tray_cell = svc.tray.clone();
    log::debug!("startup: backend at {} ms", started.elapsed().as_millis());
    let window = ui::build(svc, np_rx.clone(), notices)?;
    // (Asked for here too: the interface's own preferred size overrules the hook's.)
    #[cfg(not(windows))]
    window.window().set_size(slint::LogicalSize::new(w as f32, h as f32));
    #[cfg(windows)]
    {
        let ((w, h), (x, y)) = system::windows_frame::first_place(w as f32, h as f32);
        window.window().set_position(slint::PhysicalPosition::new(x, y));
        window.window().set_size(slint::LogicalSize::new(w, h));
    }
    log::debug!("startup: ui built at {} ms", started.elapsed().as_millis());

    // ---- desktop integration
    system::instance::listen(sys_tx.clone());
    system::discord::spawn(rt.handle().clone(), np_rx.clone(), settings.discord_status);
    #[cfg(windows)]
    system::windows_shell::spawn(sys_tx.clone(), np_rx);
    #[cfg(target_os = "linux")]
    system::sleep::watch(sys_tx.clone());
    // Logging out or shutting down asks this way: the song's place and what was heard are kept.
    #[cfg(unix)]
    for kind in [tokio::signal::unix::SignalKind::terminate(), tokio::signal::unix::SignalKind::hangup()] {
        let tx = sys_tx.clone();
        rt.spawn(async move {
            if let Ok(mut asked) = tokio::signal::unix::signal(kind) {
                asked.recv().await;
                let _ = tx.send(system::SysCmd::Quit);
            }
        });
    }
    #[cfg(target_os = "linux")]
    {
        let lib = library.clone();
        system::mpris::spawn(sys_tx.clone(), np_rx, move |path| {
            let p = std::path::PathBuf::from(path);
            let _ = &lib;
            crate::core::library::artwork_for_path(&p)
        });
    }
    #[cfg(target_os = "linux")]
    {
        let tx = sys_tx.clone();
        rt.spawn(async move {
            if let Some(h) = system::tray::spawn(tx).await {
                let _ = tray_cell.set(h);
            }
        });
    }
    rt.spawn(async move {
        while let Some(cmd) = sys_rx.recv().await {
            let _ = slint::invoke_from_event_loop(move || {
                ui::with_ctx(|c| ui::sys_command(c, cmd));
            });
        }
    });

    // Plays still to be counted at ListenBrainz (heard without a connection, or the last one).
    rt.spawn(core::listens::tell(library.clone(), None));

    // ---- reconnect Spotify in the background
    if player.engine.status().has_credentials || spotify.has_refresh_token() || !settings.last_tier.is_empty() {
        let (sp, e) = (spotify.clone(), player.engine.clone());
        rt.spawn(async move {
            connect_engine_at_start(&sp, &e).await;
        });
    }

    if !files.is_empty() {
        let _ = sys_tx.send(system::SysCmd::Open(files));
    }
    if let Some(u) = spotify_uri {
        let _ = sys_tx.send(system::SysCmd::OpenUri(u));
    }
    // Frame-timing diagnostics only run when asked for; the closing timer is
    // the only periodic wake-up and it doesn't exist in normal use.
    let stats = std::env::var_os("LIQUIFY_FRAME_STATS").map(|_| std::rc::Rc::new(std::cell::RefCell::new(FrameStats::default())));
    let _stats_timer = stats.as_ref().map(|st| {
        let st = st.clone();
        let t = slint::Timer::default();
        t.start(slint::TimerMode::Repeated, std::time::Duration::from_millis(300), move || st.borrow_mut().close_if_idle());
        t
    });
    {
        let mut first = true;
        let stats = stats.clone();
        let weak = window.as_weak();
        let weak_rec = window.as_weak();
        let mut display_known = false;
        // LIQUIFY_FRAME_STATS=gpu: each frame also waits for the GPU
        // (glFinish), so its cost includes GPU time (pacing then suffers:
        // use =1 to measure frame rates).
        let wait_for_gpu = std::env::var("LIQUIFY_FRAME_STATS").is_ok_and(|v| v == "gpu");
        let mut gl_finish: Option<unsafe extern "C" fn()> = None;
        let mut gl_logged = false;
        let mut recorder = record::Recorder::from_env();
        let _ = window.window().set_rendering_notifier(move |state, api| {
            if matches!(state, slint::RenderingState::AfterRendering)
                && let Some(r) = recorder.as_mut()
                && let Some(w) = weak_rec.upgrade()
            {
                let sz = w.window().size();
                r.after_rendering(api, sz.width, sz.height);
            }
            if !gl_logged && let slint::GraphicsAPI::NativeOpenGL { get_proc_address } = api {
                gl_logged = true;
                let finish = get_proc_address(c"glFinish");
                let get_string = get_proc_address(c"glGetString");
                if wait_for_gpu && !finish.is_null() {
                    gl_finish = Some(unsafe { std::mem::transmute::<*const std::ffi::c_void, unsafe extern "C" fn()>(finish) });
                }
                if !get_string.is_null() {
                    let get_string: unsafe extern "C" fn(u32) -> *const std::ffi::c_char = unsafe { std::mem::transmute(get_string) };
                    let of = |name: u32| {
                        let s = unsafe { get_string(name) };
                        if s.is_null() { String::new() } else { unsafe { std::ffi::CStr::from_ptr(s) }.to_string_lossy().into_owned() }
                    };
                    let (vendor, renderer, version) = (of(0x1F00), of(0x1F01), of(0x1F02));
                    log::info!("OpenGL: {vendor}, {renderer}, {version}");
                    #[cfg(windows)]
                    if let Some(w) = weak_rec.upgrade() {
                        use slint::winit_030::WinitWindowAccessor;
                        w.window().with_winit_window(|w| system::windows_frame::install(w, &vendor, &version));
                    }
                }
            }
            if first {
                match state {
                    slint::RenderingState::RenderingSetup => log::debug!("startup: GL context at {} ms", started.elapsed().as_millis()),
                    slint::RenderingState::BeforeRendering => log::debug!("startup: first render starts at {} ms", started.elapsed().as_millis()),
                    _ => {}
                }
            }
            if matches!(state, slint::RenderingState::BeforeRendering)
                && let Some(s) = stats.as_ref()
            {
                s.borrow_mut().before_rendering();
            }
            if matches!(state, slint::RenderingState::AfterRendering)
                && let Some(finish) = gl_finish
            {
                unsafe { finish() };
            }
            if matches!(state, slint::RenderingState::AfterRendering) {
                if first {
                    first = false;
                    log::info!("first frame {} ms after start", started.elapsed().as_millis());
                }
                let Some(w) = weak.upgrade() else { return };
                // Logged once the compositor has placed the window on an output
                // (a frame or two after the first). Pacing doesn't need it.
                if !display_known && let Some(d) = system::display::current(w.window()) {
                    display_known = true;
                    log::info!("display: {d}; frames are paced by the compositor");
                }
                if let Some(s) = stats.as_ref() {
                    s.borrow_mut().frame(w.window().has_active_animations() || RESIZING.load(std::sync::atomic::Ordering::Relaxed), w.window());
                }
            }
        });
    }
    log::debug!("startup: integration at {} ms", started.elapsed().as_millis());
    window.show()?;
    #[cfg(windows)]
    {
        use slint::winit_030::WinitWindowAccessor;
        window.window().with_winit_window(system::window_glass::no_border);
    }
    log::debug!("startup: shown at {} ms", started.elapsed().as_millis());
    let ended = slint::run_event_loop_until_quit();

    // ---- shutdown (also when the desktop went away under the window)
    record::finish();
    if ended.is_ok() {
        let _ = window.hide();
    }
    ui::shutdown();
    player.shutdown();
    system::instance::cleanup();
    #[cfg(unix)]
    if let Err(e) = ended {
        log::error!("the window's connection ended: {e}");
        rt.shutdown_timeout(std::time::Duration::from_secs(2));
        // (Taking the window apart without its desktop aborts.)
        unsafe { libc::_exit(1) };
    }
    #[cfg(not(unix))]
    ended?;
    #[cfg(windows)]
    system::windows_shell::cleanup();
    drop(window);
    rt.shutdown_timeout(std::time::Duration::from_secs(2));
    Ok(())
}
