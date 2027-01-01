//! Android: the entry point (`android_main`, which the NativeActivity glue calls on its
//! own thread) and what the desktop gets from its environment: the app's folders, the dark
//! theme, TLS roots and a log file. The app itself is the same as on the desktop
//! (`run_desktop` in lib.rs), minus the Linux desktop integration. See docs/ANDROID.md.

use crate::core::{art::ArtCache, config, library::Library, model::Art, spotify_api::Spotify};
use crate::playback::{NowPlaying, Player, Source};
use crate::system::SysCmd;
use i_slint_backend_android_activity::{MediaCommand, MediaInfo};
use parking_lot::Mutex;
use slint::ComponentHandle;
use slint::android::android_activity::ndk::configuration::UiModeNight;
use slint::android::android_activity::{MainEvent, PollEvent};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

static FILES: OnceLock<PathBuf> = OnceLock::new();
/// Whether the music permission was held at the last check (see `check_music_permission`).
static MUSIC_ALLOWED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static NIGHT: OnceLock<Option<bool>> = OnceLock::new();

/// The app's private files folder (/data/user/0/<package>/files).
pub fn files_dir() -> PathBuf {
    FILES.get().cloned().unwrap_or_else(|| PathBuf::from("."))
}

/// The app's cache folder, next to files/ (Android may empty it when storage runs low).
pub fn cache_dir() -> PathBuf {
    let files = files_dir();
    files.parent().map(|p| p.join("cache")).unwrap_or_else(|| files.join("cache"))
}

/// Where music lives on a phone: the shared Music folder, and Download (where songs from
/// a browser or a chat land), for the phone's main user.
pub fn music_dirs() -> Vec<String> {
    ["/storage/emulated/0/Music", "/storage/emulated/0/Download"].map(String::from).to_vec()
}

/// Whether the phone uses its dark theme (night mode), as read at start.
pub fn night_mode() -> Option<bool> {
    NIGHT.get().copied().flatten()
}

/// The phone's name for Spotify Connect: its market name, else its model.
pub fn device_name() -> String {
    ["ro.product.marketname", "ro.product.model"]
        .iter()
        .filter_map(|k| property(k))
        .find(|v| !v.is_empty())
        .unwrap_or_else(|| "Android".into())
}

fn property(name: &str) -> Option<String> {
    let name = std::ffi::CString::new(name).ok()?;
    let mut v = [0 as std::ffi::c_char; 92];
    let n = unsafe { libc::__system_property_get(name.as_ptr(), v.as_mut_ptr()) };
    (n > 0).then(|| unsafe { std::ffi::CStr::from_ptr(v.as_ptr()) }.to_string_lossy().into_owned())
}

/// The country of the phone's network, or of its SIM card ("iq").
pub fn country() -> Option<String> {
    let code = |name| property(name)?.split(',').find(|c| c.len() == 2).map(str::to_uppercase);
    code("gsm.operator.iso-country").or_else(|| code("gsm.sim.operator.iso-country"))
}

/// The permission that lets the app read the music in the phone's shared folders:
/// READ_MEDIA_AUDIO since Android 13, the storage permission before.
fn music_permission() -> &'static str {
    let sdk = property("ro.build.version.sdk").and_then(|v| v.parse::<u32>().ok()).unwrap_or(0);
    if sdk >= 33 { "android.permission.READ_MEDIA_AUDIO" } else { "android.permission.READ_EXTERNAL_STORAGE" }
}

/// Check the music permission (UI thread). Granted since the last check: read the music
/// folders. `ask`: not granted, ask for it (Android shows its dialog; the answer comes back
/// as the window regaining focus, which checks again).
fn check_music_permission(ask: bool) {
    use std::sync::atomic::Ordering;
    let p = music_permission();
    let allowed = i_slint_backend_android_activity::has_permission(p);
    let was = MUSIC_ALLOWED.swap(allowed, Ordering::Relaxed);
    if allowed && !was {
        log::info!("music permission granted: reading the music folders");
        crate::ui::rescan_library();
    } else if !allowed && ask {
        log::info!("asking for the music permission ({p})");
        i_slint_backend_android_activity::request_permission(p);
    }
}

/// TLS for reqwest: servers checked against Android's system CA store, the same store
/// librespot reads (rustls-native-certs, from SSL_CERT_DIR set in `android_main`).
pub fn tls_config() -> Option<rustls::ClientConfig> {
    static CONFIG: OnceLock<Option<rustls::ClientConfig>> = OnceLock::new();
    CONFIG
        .get_or_init(|| {
            let found = rustls_native_certs::load_native_certs();
            let mut roots = rustls::RootCertStore::empty();
            let (added, _) = roots.add_parsable_certificates(found.certs);
            if added == 0 {
                log::error!("no CA certificates found (SSL_CERT_DIR={:?})", std::env::var("SSL_CERT_DIR"));
                return None;
            }
            let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
            let mut cfg = rustls::ClientConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .ok()?
                .with_root_certificates(roots)
                .with_no_client_auth();
            // reqwest is built without HTTP/2.
            cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
            log::info!("TLS: {added} system CA certificates");
            Some(cfg)
        })
        .clone()
}

/// Inter (the APK's assets/fonts/Inter.ttc, as the Flatpak bundles it) for Slint: copied
/// to files/fonts once, then named in SLINT_FONT_PATH, which Slint reads when it first lays
/// out text: "Inter" and "Inter Display" resolve as on the desktop.
fn install_fonts(app: &slint::android::AndroidApp) {
    let dir = files_dir().join("fonts");
    let path = dir.join("Inter.ttc");
    let Some(mut asset) = app.asset_manager().open(c"fonts/Inter.ttc") else {
        log::warn!("no Inter in the APK: text uses the system font");
        return;
    };
    let len = asset.length() as u64;
    if std::fs::metadata(&path).map(|m| m.len()).ok() != Some(len) {
        let mut data = Vec::with_capacity(len as usize);
        let copied = std::io::Read::read_to_end(&mut asset, &mut data)
            .and_then(|_| std::fs::create_dir_all(&dir))
            .and_then(|_| std::fs::write(&path, &data));
        if let Err(e) = copied {
            log::warn!("couldn't install Inter: {e}");
            return;
        }
    }
    // After Inter, the phone's own fonts for what Inter has no letters for (Arabic, Chinese,
    // Japanese, Korean, Hebrew…): without them those titles showed as boxes.
    let mut fonts = vec![path];
    fonts.extend(FALLBACK_FONTS.iter().map(|f| std::path::Path::new("/system/fonts").join(f)).filter(|p| p.exists()));
    match std::env::join_paths(&fonts) {
        Ok(list) => unsafe { std::env::set_var("SLINT_FONT_PATH", list) },
        Err(_) => unsafe { std::env::set_var("SLINT_FONT_PATH", &fonts[0]) },
    }
}

/// System fonts for scripts Inter doesn't cover, AOSP's names (those missing are skipped).
const FALLBACK_FONTS: [&str; 10] = [
    "NotoNaskhArabicUI-Regular.ttf",
    "NotoNaskhArabicUI-Bold.ttf",
    "NotoSansArabic-Regular.ttf",
    "NotoSansCJK-Regular.ttc",
    "NotoSansHebrew-Regular.ttf",
    "NotoSansThai-Regular.ttf",
    "NotoSansDevanagari-Regular.otf",
    "NotoSansDevanagariUI-VF.ttf",
    "NotoSansArmenian-VF.ttf",
    "NotoSansGeorgian-VF.ttf",
];

/// GPU time per frame: on the GPU's own clock (EXT_disjoint_timer_query), or for a driver
/// without one, waiting for it. Asked for once on each phone (`GLASS_FRAMES`), and for tuning
/// with `adb shell setprop debug.liquify.gputime 1` before Liquify starts, which logs the
/// distribution every 120 frames. Off, it costs nothing.
struct GpuTimer {
    clock: Option<GpuClock>,
    finish: unsafe extern "C" fn(),
    begun: std::time::Instant,
    ms: Vec<f64>,
}

struct GpuClock {
    generate: unsafe extern "C" fn(i32, *mut u32),
    begin: unsafe extern "C" fn(u32, u32),
    end: unsafe extern "C" fn(u32),
    get_u32: unsafe extern "C" fn(u32, u32, *mut u32),
    get_u64: unsafe extern "C" fn(u32, u32, *mut u64),
    /// Queries in flight (the GPU answers a few frames later), oldest first.
    pending: std::collections::VecDeque<u32>,
    free: Vec<u32>,
}

/// Frames with real glass timed before deciding whether this phone keeps it, one right after
/// the other: the chip's clock is low between two touches, and a fast one looked slow. (The
/// first ones prepare shaders and textures, so the middle one counts.)
const GLASS_FRAMES: usize = 48;

impl GpuTimer {
    const TIME_ELAPSED: u32 = 0x88BF;
    const RESULT: u32 = 0x8866;
    const RESULT_AVAILABLE: u32 = 0x8867;
    const EXTENSIONS: u32 = 0x1F03;

    fn new(get_proc_address: &dyn Fn(&std::ffi::CStr) -> *const std::ffi::c_void) -> Option<Self> {
        let f = |name: &std::ffi::CStr| {
            let p = get_proc_address(name);
            (!p.is_null()).then_some(p)
        };
        unsafe {
            let get_string: unsafe extern "C" fn(u32) -> *const std::ffi::c_char = std::mem::transmute(f(c"glGetString")?);
            let all = get_string(Self::EXTENSIONS);
            let has = !all.is_null() && std::ffi::CStr::from_ptr(all).to_string_lossy().contains("GL_EXT_disjoint_timer_query");
            let clock = || {
                Some(GpuClock {
                    generate: std::mem::transmute::<*const std::ffi::c_void, _>(f(c"glGenQueriesEXT")?),
                    begin: std::mem::transmute::<*const std::ffi::c_void, _>(f(c"glBeginQueryEXT")?),
                    end: std::mem::transmute::<*const std::ffi::c_void, _>(f(c"glEndQueryEXT")?),
                    get_u32: std::mem::transmute::<*const std::ffi::c_void, _>(f(c"glGetQueryObjectuivEXT")?),
                    get_u64: std::mem::transmute::<*const std::ffi::c_void, _>(f(c"glGetQueryObjectui64vEXT")?),
                    pending: Default::default(),
                    free: vec![],
                })
            };
            Some(Self {
                clock: has.then(clock).flatten(),
                finish: std::mem::transmute::<*const std::ffi::c_void, _>(f(c"glFinish")?),
                begun: std::time::Instant::now(),
                ms: vec![],
            })
        }
    }

    fn begin_frame(&mut self) {
        let Some(c) = &mut self.clock else {
            unsafe { (self.finish)() };
            self.begun = std::time::Instant::now();
            return;
        };
        self.begun = std::time::Instant::now();
        let id = c.free.pop().unwrap_or_else(|| {
            let mut id = 0;
            unsafe { (c.generate)(1, &mut id) };
            id
        });
        unsafe { (c.begin)(Self::TIME_ELAPSED, id) };
        c.pending.push_back(id);
    }

    fn end_frame(&mut self) {
        let Some(c) = &mut self.clock else {
            unsafe { (self.finish)() };
            self.ms.push(self.begun.elapsed().as_secs_f64() * 1e3);
            return;
        };
        unsafe { (c.end)(Self::TIME_ELAPSED) };
        while let Some(&id) = c.pending.front() {
            let mut ready = 0;
            unsafe { (c.get_u32)(id, Self::RESULT_AVAILABLE, &mut ready) };
            if ready == 0 {
                break;
            }
            let mut ns = 0u64;
            unsafe { (c.get_u64)(id, Self::RESULT, &mut ns) };
            c.pending.pop_front();
            c.free.push(id);
            self.ms.push(ns as f64 / 1e6);
        }
    }

    /// (middle, 90th of 100, longest) of the frames so far, once there are `n`; then it
    /// starts again.
    fn took(&mut self, n: usize) -> Option<(f64, f64, f64)> {
        if self.ms.len() < n {
            return None;
        }
        let mut v = std::mem::take(&mut self.ms);
        v.sort_by(|a, b| a.total_cmp(b));
        let p = |q: f64| v[((v.len() - 1) as f64 * q).round() as usize];
        Some((p(0.5), p(0.9), v[v.len() - 1]))
    }
}

/// The media notification's heart (see `Ctx::sync_np_liked`): sent when it changes. UI thread.
pub fn media_like(can_like: bool, liked: bool) {
    thread_local! {
        static SENT: std::cell::Cell<Option<(bool, bool)>> = const { std::cell::Cell::new(None) };
    }
    if SENT.with(|s| s.replace(Some((can_like, liked)))) != Some((can_like, liked)) {
        i_slint_backend_android_activity::media_like(can_like, liked);
    }
}

/// The media session (lock screen, notification shade, Bluetooth and headset buttons):
/// it follows Now Playing and sends its buttons to the player, as MPRIS does on the
/// desktop. While a song is loaded, the app's foreground service (PlaybackService) holds
/// the media notification, so Android lets Liquify play on in the background.
fn follow_now_playing(
    rt: &tokio::runtime::Handle,
    mut np_rx: tokio::sync::watch::Receiver<NowPlaying>,
    art: Arc<ArtCache>,
    player: Player,
    sys_tx: tokio::sync::mpsc::UnboundedSender<SysCmd>,
) {
    // Liquify's own player makes the sound (a web player's page deals with Android itself).
    let sounds = move |np: &NowPlaying| {
        np.playing
            && match np.source {
                Source::Local => true,
                Source::Spotify => !player.engine.is_webplayer(),
                _ => false,
            }
    };
    let (own, now) = (sounds.clone(), np_rx.clone());
    i_slint_backend_android_activity::set_media_command_hook(move |cmd| {
        let _ = sys_tx.send(match cmd {
            MediaCommand::Play => SysCmd::Play,
            MediaCommand::Pause => SysCmd::Pause,
            MediaCommand::Next => SysCmd::Next,
            MediaCommand::Prev => SysCmd::Prev,
            MediaCommand::Stop => SysCmd::Stop,
            MediaCommand::SeekTo(ms) => SysCmd::SeekTo(ms),
            MediaCommand::Like => SysCmd::Like,
            MediaCommand::Duck(on) => return crate::playback::output::duck(on),
            MediaCommand::Yield if own(&now.borrow()) => SysCmd::Pause,
            MediaCommand::Yield => return,
            MediaCommand::Chosen => return crate::ui::take_pair_link(),
        });
    });
    rt.spawn(async move {
        let mut focus = false;
        // The newest cover that came: its number, whose it is, its file.
        let (cover_tx, mut cover_rx) = tokio::sync::watch::channel((0u32, Art::None, String::new()));
        let mut asked = Art::None;
        let mut fetching: Option<tokio::task::JoinHandle<()>> = None;
        let mut n = 0u32;
        let mut last: Option<MediaInfo> = None;
        let mut sent_at = std::time::Instant::now();
        loop {
            let np = np_rx.borrow_and_update().clone();
            if sounds(&np) != focus {
                focus = !focus;
                let _ = slint::invoke_from_event_loop(move || i_slint_backend_android_activity::audio_focus(focus));
            }
            if asked != np.art {
                asked = np.art.clone();
                n += 1;
                // A new name for new art: the session reloads the picture when the path changes.
                let (n, file) = (n, config::cache_dir().join(format!("media-art-{}", n % 4)));
                let (art, want, cover_tx) = (art.clone(), np.art.clone(), cover_tx.clone());
                let coming = tokio::spawn(async move {
                    let mut got = art.bytes(&want).await;
                    // (Without a connection the picture follows once there is one.)
                    while got.as_ref().is_err_and(|e| crate::core::art::may_come(&want, e)) {
                        tokio::time::sleep(std::time::Duration::from_secs(10)).await;
                        got = art.bytes(&want).await;
                    }
                    if let Ok(b) = got
                        && tokio::fs::write(&file, &b).await.is_ok()
                    {
                        // (A slow one for a song long gone replaces no newer one.)
                        cover_tx.send_if_modified(|c| {
                            let newer = n > c.0;
                            if newer {
                                *c = (n, want, file.to_string_lossy().into_owned());
                            }
                            newer
                        });
                    }
                });
                if let Some(before) = fetching.replace(coming) {
                    before.abort();
                }
                // At hand, it comes with the song's name; from a slow network it follows.
                let here = cover_rx.wait_for(|c| c.0 >= n);
                let _ = tokio::time::timeout(std::time::Duration::from_millis(150), here).await;
            }
            let art_path = {
                let c = cover_rx.borrow_and_update();
                if c.1 == np.art { c.2.clone() } else { String::new() }
            };
            let info = MediaInfo {
                service: "io.github.abbas_ag.liquify.PlaybackService".into(),
                title: np.title.clone(),
                artist: np.artist.clone(),
                album: np.album.clone(),
                art_path: art_path.clone(),
                duration_ms: np.duration_ms,
                position_ms: np.position_now(),
                playing: np.playing,
                // A song only restored (nothing played yet) doesn't put up the media card.
                active: np.active() && !np.restored,
                can_prev: np.can_prev,
                can_next: np.can_next,
                can_seek: np.can_seek,
            };
            // What changed; the position only when it jumped (a seek, a new song): while
            // playing, the session moves it on by itself.
            let jumped = last.as_ref().is_some_and(|l| {
                let expected = l.position_ms + if l.playing { sent_at.elapsed().as_millis() as u64 } else { 0 };
                info.position_ms.abs_diff(expected) > 1500
            });
            let unchanged = last.as_ref().is_some_and(|l| MediaInfo { position_ms: 0, ..l.clone() } == MediaInfo { position_ms: 0, ..info.clone() });
            if !unchanged || jumped {
                last = Some(info.clone());
                sent_at = std::time::Instant::now();
                let _ = slint::invoke_from_event_loop(move || {
                    i_slint_backend_android_activity::media_update(&info);
                    crate::android_web::widget(&info.title, &info.artist, &info.art_path, info.playing, info.active);
                });
            }
            tokio::select! {
                song = np_rx.changed() => if song.is_err() { break },
                _ = cover_rx.changed() => {}
            }
        }
    });
}

#[unsafe(no_mangle)]
fn android_main(app: slint::android::AndroidApp) {
    i_slint_backend_android_activity::warm_up_graphics();
    let _ = FILES.set(app.internal_data_path().unwrap_or_else(|| PathBuf::from("/data/local/tmp")));
    let _ = NIGHT.set(match app.config().ui_mode_night() {
        UiModeNight::Yes => Some(true),
        UiModeNight::No => Some(false),
        _ => None,
    });
    for dir in [config::config_dir(), config::data_dir(), config::cache_dir()] {
        let _ = std::fs::create_dir_all(dir);
    }
    crate::system::logbuf::init("warn,liquify=info");
    crate::system::logbuf::also_to_file(&files_dir().join("liquify.log"));
    std::panic::set_hook(Box::new(|info| log::error!("panic: {info}")));
    // TLS trusts what Android trusts: its CA folder (in the Conscrypt APEX since Android
    // 14, under /system before). One folder: librespot's rustls-native-certs 0.7 reads
    // SSL_CERT_DIR as a single path (a list made it panic). Set before any thread of
    // ours reads the environment.
    let ca_dir = ["/apex/com.android.conscrypt/cacerts", "/system/etc/security/cacerts"]
        .into_iter()
        .find(|d| std::path::Path::new(d).is_dir())
        .unwrap_or("/system/etc/security/cacerts");
    unsafe { std::env::set_var("SSL_CERT_DIR", ca_dir) };
    crate::install_crypto_provider();
    install_fonts(&app);
    crate::android_web::set_app(&app);
    log::info!("Liquify {} on Android, {}", env!("CARGO_PKG_VERSION"), device_name());
    if let Err(e) = run(app) {
        log::error!("Liquify stopped: {e:#}");
    }
}

/// Liquify's volume slider sets the phone's media volume (any thread).
pub(crate) fn set_media_volume(pct: u8) {
    let v = pct.min(100) as f32 / 100.0;
    let _ = slint::invoke_from_event_loop(move || i_slint_backend_android_activity::set_media_volume(v));
}

fn run(app: slint::android::AndroidApp) -> anyhow::Result<()> {
    let started = std::time::Instant::now();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .max_blocking_threads(8)
        .thread_keep_alive(std::time::Duration::from_secs(10))
        .thread_name("liquify-rt")
        .enable_all()
        .build()?;
    let _guard = rt.enter();

    let mut settings = config::load_settings_at_start();
    // Once: the old 5 minutes before Spotify's player rests become the phone's 30 (a song
    // started after it rested waited for its ~5 s boot).
    if !settings.phone_idle_30 {
        if settings.webplayer_idle_minutes == 5 {
            settings.webplayer_idle_minutes = 30;
        }
        settings.phone_idle_30 = true;
        let _ = config::save_settings(&settings);
    }
    // Once: 0.8's phone is still when nothing moves; snow is there for whoever turns it on.
    let from_0_7 = !settings.phone_calm;
    if from_0_7 {
        settings.snowfall = false;
        settings.phone_calm = true;
        let _ = config::save_settings(&settings);
    }
    let library = Arc::new(Mutex::new(Library::open(&config::data_dir().join("library.sqlite3"))?));
    let spotify = Arc::new(Spotify::new());
    let art = Arc::new(ArtCache::new(spotify.http().clone(), config::cache_dir().join("art")));
    {
        let a = art.clone();
        rt.spawn_blocking(move || a.prune_disk());
    }
    let (player, np_rx, notices) = Player::new(library.clone());
    player.set_elsewhere(crate::playback::elsewhere::Elsewhere::new((*spotify).clone(), library.clone(), player.engine.clone()));
    let (sys_tx, mut sys_rx) = tokio::sync::mpsc::unbounded_channel::<crate::system::SysCmd>();

    slint::android::init_with_event_listener(app, |e| {
        // Back from Android's permission dialog (or anywhere): read the music if now allowed.
        if let PollEvent::Main(MainEvent::GainedFocus) = e {
            slint::Timer::single_shot(std::time::Duration::ZERO, || check_music_permission(false));
            // Opened by the computer's "Set up your phone" code (PairActivity).
            slint::Timer::single_shot(std::time::Duration::from_millis(300), crate::ui::take_pair_link);
        }
        // The bass visualizer only runs while Liquify is in front.
        if let PollEvent::Main(m @ (MainEvent::Pause | MainEvent::Resume { .. })) = e {
            let front = !matches!(m, MainEvent::Pause);
            if !front {
                slint::Timer::single_shot(std::time::Duration::ZERO, crate::ui::release_text_focus);
            }
            // Back in front after PairActivity handed over the computer's code (a resume,
            // not always a focus change).
            if front {
                slint::Timer::single_shot(std::time::Duration::from_millis(300), crate::ui::take_pair_link);
                // Back in Liquify: Spotify's player gets ready again if it stopped while idle.
                slint::Timer::single_shot(std::time::Duration::from_millis(600), crate::ui::prewarm_now);
            }
            crate::ui::visualizer::FOREGROUND.store(front, std::sync::atomic::Ordering::Relaxed);
            slint::Timer::single_shot(std::time::Duration::ZERO, || crate::ui::with_ctx(crate::ui::visualizer::refresh));
        }
        if let PollEvent::Main(m @ (MainEvent::Stop | MainEvent::Start)) = e {
            let is = matches!(m, MainEvent::Start);
            slint::Timer::single_shot(std::time::Duration::ZERO, move || crate::ui::on_screen(is));
        }
        // Out of sight (or the phone runs short): what memory isn't needed goes. Honor's
        // memory manager stopped Liquify's music in the background, the largest first.
        if let PollEvent::Main(MainEvent::Stop | MainEvent::LowMemory) = e {
            slint::Timer::single_shot(std::time::Duration::ZERO, || crate::ui::with_ctx(|c| c.hidden_to_tray()));
        }
        // (The car's lists, as they are when the phone is put away.)
        if let PollEvent::Main(MainEvent::Stop) = e {
            slint::Timer::single_shot(std::time::Duration::ZERO, || crate::ui::with_ctx(|c| crate::ui::car::write(c)));
        }
        if let PollEvent::Main(m @ (MainEvent::Pause | MainEvent::Resume { .. } | MainEvent::Destroy | MainEvent::Stop | MainEvent::Start)) = e {
            log::info!("activity: {}", match m {
                MainEvent::Pause => "paused",
                MainEvent::Destroy => "destroyed",
                MainEvent::Stop => "stopped",
                MainEvent::Start => "started",
                _ => "resumed",
            });
        }
    })
    .map_err(|e| anyhow::anyhow!("Slint's Android backend: {e}"))?;

    let svc = crate::ui::Services {
        rt: rt.handle().clone(),
        spotify: spotify.clone(),
        player: player.clone(),
        library: library.clone(),
        art: art.clone(),
    };
    let window = crate::ui::build(svc, np_rx.clone(), notices)?;
    // (And where their tab went, for those who knew the one before.)
    if from_0_7 {
        slint::Timer::single_shot(std::time::Duration::from_secs(3), || {
            crate::ui::with_ctx(|c| c.toast_link("Looking for Settings? Tap your picture.", "Show", crate::ui::ME.to_string()));
        });
    }
    // Started by the computer's "Set up your phone" code: the link waits in PairActivity
    // (focus came before there was an interface to take it).
    slint::Timer::single_shot(std::time::Duration::from_millis(800), crate::ui::take_pair_link);
    follow_now_playing(rt.handle(), np_rx, art, player.clone(), sys_tx.clone());
    log::debug!("startup: ui built at {} ms", started.elapsed().as_millis());

    // Commands from outside the window (the media notification and lock screen, next).
    rt.spawn(async move {
        while let Some(cmd) = sys_rx.recv().await {
            let _ = slint::invoke_from_event_loop(move || {
                crate::ui::with_ctx(|c| crate::ui::sys_command(c, cmd));
            });
        }
    });

    // Plays still to be counted at ListenBrainz.
    rt.spawn(crate::core::listens::tell(library.clone(), None));
    if player.engine.status().has_credentials || spotify.has_refresh_token() || !settings.last_tier.is_empty() {
        let (sp, e) = (spotify.clone(), player.engine.clone());
        rt.spawn(async move {
            crate::connect_engine_at_start(&sp, &e).await;
        });
    }

    let mut first = true;
    let measure_gpu = property("debug.liquify.gputime").is_some_and(|v| v == "1");
    // (Another theme draws no glass; Reduce transparency none either.)
    let mut trial = settings.lite_glass.is_none() && !settings.reduce_transparency && settings.theme.is_empty();
    let mut gpu: Option<GpuTimer> = None;
    let _ = window.window().set_rendering_notifier(move |state, api| {
        if (measure_gpu || trial)
            && matches!(state, slint::RenderingState::RenderingSetup)
            && let slint::GraphicsAPI::NativeOpenGL { get_proc_address } = api
        {
            gpu = GpuTimer::new(get_proc_address);
            log::info!("GPU timing {}", gpu.as_ref().map_or("unavailable", |g| if g.clock.is_some() { "on its own clock" } else { "by waiting for it" }));
        }
        if let Some(g) = gpu.as_mut() {
            match state {
                slint::RenderingState::BeforeRendering => {
                    if trial && g.begun.elapsed().as_millis() > 50 {
                        g.ms.clear();
                    }
                    g.begin_frame();
                }
                slint::RenderingState::AfterRendering => {
                    g.end_frame();
                    if trial {
                        if let Some((ms, ..)) = g.took(GLASS_FRAMES) {
                            trial = false;
                            crate::ui::phone::glass_took(ms, i_slint_backend_android_activity::frame_period_ms().unwrap_or(16.7));
                        }
                    } else if let Some((p50, p90, max)) = g.took(120) {
                        log::info!("GPU per frame: p50 {p50:.2} p90 {p90:.2} max {max:.2} ms");
                    }
                }
                _ => {}
            }
            if !measure_gpu && !trial {
                gpu = None;
            }
        }
        if first && matches!(state, slint::RenderingState::AfterRendering) {
            first = false;
            log::info!("first frame {} ms after start", started.elapsed().as_millis());
        }
    });
    window.show()?;
    // The volume slider follows the phone's media volume (and starts at it).
    {
        let p = player.clone();
        i_slint_backend_android_activity::set_volume_hook(move |v| p.volume_from_system((v * 100.0).round() as u8));
        let p = player.clone();
        slint::Timer::single_shot(std::time::Duration::from_millis(300), move || {
            if let Some(v) = i_slint_backend_android_activity::media_volume() {
                p.volume_from_system((v * 100.0).round() as u8);
            }
        });
    }
    // The music permission: ask once the window is up (the first scan in ui::build found
    // nothing without it; granting it reads the folders, see check_music_permission).
    slint::Timer::single_shot(std::time::Duration::from_millis(600), || check_music_permission(true));
    slint::run_event_loop_until_quit()?;

    crate::ui::shutdown();
    player.shutdown();
    drop(sys_tx);
    drop(window);
    rt.shutdown_timeout(std::time::Duration::from_secs(2));
    Ok(())
}
