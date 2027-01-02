//! Glue between the Slint UI and the services. Everything in here runs on
//! the UI thread except futures handed to [`Ctx::spawn`], whose results are
//! delivered back to the UI thread with `slint::invoke_from_event_loop`.

mod slint_ui {
    slint::include_modules!();
}
mod actions;
mod artwork;
#[cfg(target_os = "android")]
pub(crate) mod car;
mod clock;
mod covers;
mod games;
mod hearts;
mod input;
mod jam;
mod jobs;
mod liked;
mod lists;
pub(crate) mod interaction;
mod navigate;
mod net;
mod nowplaying;
mod pages;
pub(crate) mod phone;
mod startup;
mod test_hooks;
mod themes;
mod updates;
pub(crate) mod visualizer;
mod visuals;

#[cfg(test)]
mod ui_tests;

pub use slint_ui::AppWindow;
use slint_ui::{Card as UiCard, Hearts as UiHearts, Icons, LyricLine, MenuEntry, Row as UiRow, Section as UiSection, State};

use crate::core::art::{ArtCache, Pixels};
use crate::core::catalog::{self, Me};
use crate::core::library::Library;
use crate::core::sorting;
use crate::core::model::{self, Art, Card, CardKind, Track};
use crate::core::spotify_api::Spotify;
use crate::playback::{NowPlaying, Player};
use parking_lot::Mutex;
use slint::{ComponentHandle, Model, ModelRc, SharedPixelBuffer, SharedString, VecModel};
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::future::Future;
use std::rc::Rc;
use std::sync::Arc;
pub(crate) use artwork::*;
pub(crate) use clock::*;
use input::*;
#[cfg(target_os = "android")]
pub(crate) use input::release_text_focus;
pub(crate) use lists::*;
pub use startup::*;
use test_hooks::*;

/// Services shared with background tasks (all `Send + Sync`).
#[derive(Clone)]
pub struct Services {
    pub rt: tokio::runtime::Handle,
    pub spotify: Arc<Spotify>,
    pub player: Player,
    pub library: Arc<Mutex<Library>>,
    pub art: Arc<ArtCache>,
    #[cfg(target_os = "linux")]
    pub session_bus: Arc<tokio::sync::OnceCell<zbus::Connection>>,
    #[cfg(target_os = "linux")]
    pub tray: Arc<std::sync::OnceLock<ksni::Handle<crate::system::tray::LiquifyTray>>>,
}

/// Hand freed heap back to the OS: glibc keeps it mapped until asked, and Android's allocator
/// keeps some of it for a while.
pub(crate) fn trim_heap() -> i32 {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        unsafe { libc::malloc_trim(0) }
    }
    #[cfg(target_os = "android")]
    {
        unsafe extern "C" {
            fn mallopt(param: i32, value: i32) -> i32;
        }
        const M_PURGE: i32 = -101; // bionic's malloc.h
        unsafe { mallopt(M_PURGE, 0) }
    }
    #[cfg(not(any(all(target_os = "linux", target_env = "gnu"), target_os = "android")))]
    {
        0
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Page {
    Home,
    Search,
    Library,
    Local,
    Settings,
    Album(String),
    Playlist(String),
    /// Songs liked: everything, or one place's.
    Liked(liked::Shelf),
    Artist(String),
    LocalAlbum(String),
    LocalPlaylist(i64),
    /// What was listened to over a year (core/wrapped.rs).
    Wrapped,
    /// The songs downloaded to play offline, and the downloads under way (ui/jobs.rs).
    Downloads,
    /// First Notes and the cover puzzle (games.rs).
    Games,
}

/// How a phone's list was left (ui/phone-pages.slint).
#[derive(Clone, Copy, Default)]
struct Left {
    scroll: f32,
    every: bool,
}

impl Page {
    fn slint_name(&self) -> &'static str {
        match self {
            Page::Home => "home",
            Page::Search => "search",
            Page::Library => "library",
            Page::Local => "local",
            Page::Settings => "settings",
            Page::Wrapped => "wrapped",
            Page::Games => "games",
            Page::Downloads => "downloads",
            _ => "detail",
        }
    }
}

/// A list shown in the UI, kept so artwork and clicks can find their data.
enum ListData {
    Cards { model: Rc<VecModel<UiCard>>, items: Vec<Card> },
    Rows { model: Rc<VecModel<UiRow>>, items: Vec<Track>, context: Option<String> },
}

/// The detail page's Play/Shuffle shows that it's starting (ui
/// `d-starting`) while the list it was pressed for is the one shown.
pub(crate) fn show_starting(c: &mut Ctx) {
    let Some(ui) = c.ui() else { return };
    let shown = match &c.starting {
        Some((key, kind, _)) if !key.is_empty() && *key == actions::detail_key(c) => *kind,
        _ => "",
    };
    ui.global::<State>().set_d_starting(ss(shown));
}

#[derive(Default)]
pub(crate) struct DetailCtx {
    /// Album page: rows show the album's own track numbers.
    pub album_numbers: bool,
    pub uri: String,
    pub playlist_id: String,
    pub snapshot: String,
    pub editable: bool,
    pub local_playlist: Option<i64>,
    /// "Recommended songs": the list they were loaded for, every song shown
    /// so far (a refresh skips them), and spares that replace added ones.
    pub reco_key: String,
    pub reco_shown: Vec<String>,
    pub reco_spare: Vec<Track>,
}

#[derive(Clone, PartialEq)]
pub(crate) enum PromptFor {
    /// The token from listenbrainz.org/settings.
    ListenBrainz,
    SpotifyPlaylist,
    /// ... starting with this song.
    LocalPlaylist(Option<Track>),
    /// A new playlist on the YouTube Music account, with this song.
    YouTubePlaylist(Track),
    RenameSpotify,
    RenameLocal,
}

pub(crate) struct Ctx {
    pub ui: slint::Weak<AppWindow>,
    pub svc: Services,
    pub page: Page,
    back: Vec<(Page, Left)>,
    fwd: Vec<(Page, Left)>,
    /// Bumped on every navigation; late results for older pages are dropped.
    pub nav_gen: u64,
    lists: HashMap<String, ListData>,
    art_inflight: HashSet<(String, usize)>,
    /// The size (physical px) each list's cards are drawn at: a list that's filled again has
    /// its covers at once.
    card_px: HashMap<String, u32>,
    /// Artwork waiting to load, newest last: rows load newest first, so after
    /// a fast scroll the rows on screen get theirs first, not the ones
    /// scrolled past (a fling through Liked Songs queued hundreds: the rows
    /// it stopped at waited ~40 s on the phone). Each: whether it's at hand
    /// (`ArtCache::here`), its list and row, the picture and its size.
    art_queue: Vec<(bool, String, usize, Art, u32)>,
    /// Artwork that couldn't come for want of a connection (see `art_again`).
    art_missed: Vec<(bool, String, usize, Art, u32)>,
    /// Loading now: over the network, and at hand.
    art_running: [usize; 2],
    images: ImageCache,
    /// The rows and cards of each list that hold their cover (see `apply_art`).
    covered: HashMap<String, BTreeSet<usize>>,
    pub me: Option<Me>,
    pub detail: DetailCtx,
    pub menu_target: Option<(String, usize)>,
    pub menu_mode: String,
    /// The YouTube Music playlists the open menu offers.
    pub menu_lists: Vec<Card>,
    pub prompt: Option<PromptFor>,
    pub np: NowPlaying,
    pub lyrics: Vec<crate::core::lyrics::Line>,
    pub lyrics_for: String,
    pub muted_from: Option<u8>,
    pub bg_slot_a: bool,
    pub art_serial: i32,
    pub search_gen: Arc<std::sync::atomic::AtomicU64>,
    /// The open page couldn't load (rate limit / offline): reload it
    /// automatically when Spotify answers again.
    pub page_failed: bool,
    /// Jump back in, Recently played, Made for you, Recently liked,
    /// Playlists, Artists, Saved albums.
    pub home_spotify: [Option<UiSection>; 7],
    pub home_local: Vec<UiSection>,
    /// Home's sections as last shown: the same again aren't set again (it built them anew).
    pub home_shown: Vec<UiSection>,
    /// Home's YouTube Music sections (kept between visits; refreshed on each).
    pub home_youtube: Vec<UiSection>,
    /// The row the pointer last came onto (list, index).
    pub hovered: Option<(String, usize)>,
    /// YouTube Music's Home as last read, and when.
    pub home_youtube_shelves: Vec<crate::core::youtube::Shelf>,
    pub home_youtube_at: Option<std::time::Instant>,
    /// Songs in the queue that aren't the list's own, and where they come from (said there).
    pub queue_from: HashMap<String, &'static str>,
    pub home_pending: usize,
    pub home_failures: Vec<String>,
    /// The covers of the song playing and the ones either side.
    pub covers: covers::Strip,
    /// Which way the last song change went (1 next, -1 previous, 0 picked)
    /// and when it was asked for: the cover and titles move that way.
    pub np_dir: (i32, Option<std::time::Instant>),
    pub toast_gen: u64,
    /// The next toast's action link, and the one on screen.
    pub toast_link: Option<String>,
    pub toast_link_shown: Option<String>,
    pub saved_size: Option<slint::LogicalSize>,
    /// Its last size before it was maximized.
    pub free_size: Option<slint::LogicalSize>,
    /// Where the window was before the mini player (Windows, X11).
    #[cfg(not(target_os = "android"))]
    pub saved_pos: Option<winit::dpi::PhysicalPosition<i32>>,
    pub my_playlists: Vec<(Card, String)>,
    /// Which songs are liked, and where (core/likes.rs).
    pub likes: crate::core::likes::Likes,
    pub hearts: hearts::Hearts,
    pub games: games::Games,
    /// The order the open page's songs are shown and played in.
    pub sort: crate::core::sorting::By,
    /// A Play/Shuffle start under way: (list, "play"|"shuffle", when).
    pub starting: Option<(String, &'static str, std::time::Instant)>,
    /// A newer Liquify found on GitHub.
    pub update: Option<crate::system::update::Release>,
    /// The songs downloaded (see `sync_downloads`).
    pub downloaded: HashSet<String>,
    /// What "Find in this list" looks for in the open page's songs.
    pub find: String,
    /// The sleep timer under way.
    pub sleep: Option<tokio::task::AbortHandle>,
    pub devices: Vec<crate::core::devices::OutputDevice>,
    /// What the user asked of playback and the engine hasn't confirmed.
    pub intents: interaction::Intents,
    /// Volume drag: the newest value not yet sent, and whether one is on
    /// its way (sends are coalesced, one in flight at a time).
    pub volume_pending: Option<u8>,
    pub volume_sending: bool,
    /// The desktop's appearance and animation preferences (portal).
    pub system_dark: bool,
    pub system_reduce_motion: bool,
    /// Downloads and MP3 saves under way (jobs.rs).
    pub jobs: jobs::Jobs,
}

thread_local! {
    static CTX: RefCell<Option<Ctx>> = const { RefCell::new(None) };
}

/// Run `f` with the UI context (UI thread only). Returns None if the
/// context is gone or already in use further up the stack.
pub(crate) fn with<R>(f: impl FnOnce(&mut Ctx) -> R) -> Option<R> {
    CTX.with(|c| match c.try_borrow_mut() {
        Ok(mut g) => g.as_mut().map(f),
        Err(_) => None,
    })
}

/// Run `f` with the UI context now, or — if a UI call made further up the
/// stack re-entered us (e.g. `show()` synchronously firing element `init`
/// callbacks) — on the next event-loop turn.
pub(crate) fn on(f: impl FnOnce(&mut Ctx) + 'static) {
    CTX.with(|c| match c.try_borrow_mut() {
        Ok(mut g) => {
            if let Some(ctx) = g.as_mut() {
                f(ctx)
            }
        }
        Err(_) => slint::Timer::single_shot(std::time::Duration::ZERO, move || on(f)),
    })
}

pub(crate) fn ss(s: impl AsRef<str>) -> SharedString {
    SharedString::from(s.as_ref())
}

/// A text of Liquify's own, in the listener's language.
pub(crate) fn ts(s: impl AsRef<str>) -> SharedString {
    SharedString::from(crate::core::lang::t(s.as_ref()))
}

impl Ctx {
    pub fn ui(&self) -> Option<AppWindow> {
        self.ui.upgrade()
    }

    /// Run `fut` on the runtime; deliver its result to `then` on the UI thread.
    pub fn spawn<T: Send + 'static>(&self, fut: impl Future<Output = T> + Send + 'static, then: impl FnOnce(&mut Ctx, T) + Send + 'static) {
        self.svc.rt.spawn(async move {
            let r = fut.await;
            let _ = slint::invoke_from_event_loop(move || {
                on(move |c| then(c, r));
            });
        });
    }

    /// Like [`Ctx::spawn`] but drops the result if the user navigated away.
    pub fn spawn_page<T: Send + 'static>(&self, fut: impl Future<Output = T> + Send + 'static, then: impl FnOnce(&mut Ctx, T) + Send + 'static) {
        let gen_at = self.nav_gen;
        self.spawn(fut, move |c, r| {
            if c.nav_gen == gen_at {
                then(c, r)
            }
        });
    }

    pub fn toast(&mut self, msg: impl Into<String>, error: bool) {
        let Some(ui) = self.ui() else { return };
        let s = ui.global::<State>();
        if self.toast_link.is_none() {
            s.set_toast_action(ss(""));
        }
        s.set_toast(ts(msg.into()));
        s.set_toast_error(error);
        s.set_toast_visible(true);
        self.toast_gen += 1;
        let g = self.toast_gen;
        let ms = if self.toast_link.is_some() { 8000 } else if error { 6000 } else { 3200 };
        self.toast_link_shown = self.toast_link.take();
        slint::Timer::single_shot(std::time::Duration::from_millis(ms), move || {
            on(move |c| {
                if c.toast_gen == g
                    && let Some(ui) = c.ui()
                {
                    ui.global::<State>().set_toast_visible(false);
                }
            });
        });
    }

    /// A toast with one action button; `link` is opened by the desktop.
    pub fn toast_link(&mut self, msg: impl Into<String>, action: &str, link: String) {
        self.toast_link = Some(link);
        self.toast(msg, false);
        if let Some(ui) = self.ui() {
            ui.global::<State>().set_toast_action(ts(action));
        }
    }

    /// Errors from player commands.
    pub fn player_error(&mut self, e: anyhow::Error) {
        let msg = e.to_string();
        if msg.contains(crate::playback::webplayer::SIGN_IN_AGAIN) {
            self.toast_link(msg, "Sign in", SPOTIFY_PLAYER_SIGNIN.to_string());
        } else {
            self.error(e);
        }
    }

    pub fn error(&mut self, e: impl std::fmt::Display) {
        // In the log too: a toast is gone in seconds, and Save log is how a
        // problem reaches someone.
        log::warn!("{e}");
        if !actions::session_ended(self, &e.to_string()) {
            self.toast(e.to_string(), true);
        }
    }

    /// The window went to the tray (a phone: Liquify isn't in front anymore): covers kept for pages not on screen
    /// go (what the page shown holds stays), then the freed heap is handed
    /// back to the OS.
    pub fn hidden_to_tray(&mut self) {
        self.images.clear();
        self.schedule_trim();
    }

    /// Hands freed heap back to the OS once the UI has been quiet for 4 s
    /// (after startup, a page switch, a new song, closing to the tray): glibc keeps
    /// what a page's models, decoded artwork and songs freed until then. One
    /// wake-up after the last call, on a blocking thread.
    pub fn schedule_trim(&self) {
        thread_local! {
            static TRIM: slint::Timer = slint::Timer::default();
        }
        let rt = self.svc.rt.clone();
        TRIM.with(|t| {
            t.start(slint::TimerMode::SingleShot, std::time::Duration::from_secs(4), move || {
                rt.spawn_blocking(trim_heap);
            })
        });
    }
}

/// Toast action: what is behind the person's picture on a phone.
#[cfg(target_os = "android")]
pub(crate) const ME: &str = "liquify:me";
/// Toast action that opens Spotify's sign-in for Free playback.
pub(crate) const SPOTIFY_SIGNIN: &str = "liquify:spotify-signin";
/// Toast link: sign in Spotify's player (Free) in Liquify's sign-in window.
pub(crate) const SPOTIFY_PLAYER_SIGNIN: &str = "liquify:spotify-player-signin";
/// Toast link: sign in through the person's browser instead (when Spotify's check
/// wouldn't let them through in Liquify's window).
pub(crate) const SPOTIFY_BROWSER_SIGNIN: &str = "liquify:spotify-browser-signin";

pub fn plan_label(tier: &str) -> String {
    match tier {
        "premium" => "Premium".into(),
        "" => String::new(),
        "free" | "open" => "Free".into(),
        other => {
            let mut s = other.replace('_', " ");
            if let Some(f) = s.get_mut(0..1) {
                f.make_ascii_uppercase();
            }
            s
        }
    }
}

pub fn shutdown() {
    CTX.with(|c| *c.borrow_mut() = None);
}

pub(crate) fn icons(ui: &AppWindow) -> Icons<'_> {
    ui.global::<Icons>()
}

pub(crate) fn menu_entry(id: &str, label: &str, icon: slint::Image, danger: bool) -> MenuEntry {
    MenuEntry { id: ss(id), label: ts(label), icon, danger, ..Default::default() }
}

pub(crate) fn menu_choice(id: &str, label: &str, icon: slint::Image, checked: bool) -> MenuEntry {
    MenuEntry { id: ss(id), label: ts(label), icon, checked, ..Default::default() }
}

/// An entry with a name of someone's own (a playlist).
pub(crate) fn menu_named(id: &str, name: &str, icon: slint::Image) -> MenuEntry {
    MenuEntry { id: ss(id), label: ss(name), icon, ..Default::default() }
}

thread_local! {
    /// Settles the snow 20 s after the last touch or pointer move (see `wake_snow`).
    static SNOW_SLEEP: slint::Timer = slint::Timer::default();
    static SNOW_WOKEN: std::cell::Cell<Option<std::time::Instant>> = const { std::cell::Cell::new(None) };
}

#[allow(unused)]
pub(crate) fn art_of(t: &Track) -> Art {
    t.art.clone()
}

/// Read the music folders again (Android: once the app may read the phone's music).
#[cfg(target_os = "android")]
pub fn rescan_library() {
    on(actions::rescan);
}

/// Android: Liquify was opened by the computer's "Set up your phone" code; sign in with
/// it. Taken only once the UI is up (a cold start runs this again on first focus).
#[cfg(target_os = "android")]
pub fn take_pair_link() {
    with_ctx(|c| {
        if let Some(link) = crate::android_web::take_pair_link() {
            if link.starts_with("liquify://jam?") {
                return jam::open_link(c, &link);
            }
            // (From the widget, or the car.)
            let asked = |what: &str| {
                let u = reqwest::Url::parse(&link).ok().filter(|u| u.host_str() == Some(what))?;
                u.query_pairs().find(|(k, _)| k == "q").map(|(_, v)| v.into_owned())
            };
            if link == "liquify://play" {
                return sys_command(c, crate::system::SysCmd::Play);
            } else if let Some(id) = asked("car") {
                return car::play(c, &id);
            } else if let Some(what) = asked("find") {
                return car::find(c, what);
            }
            log::info!("opened by the computer's \"Set up your phone\" code");
            actions::pair_from_link(c, link);
        }
    });
}

#[cfg(target_os = "android")]
pub use nowplaying::on_screen;

pub fn with_ctx(f: impl FnOnce(&mut Ctx) + 'static) {
    on(f);
}

pub fn sys_command(c: &mut Ctx, cmd: crate::system::SysCmd) {
    actions::sys(c, cmd);
}

/// Position ticks since the last call (frame statistics).
#[cfg(not(target_os = "android"))]
pub fn nowplaying_ticks() -> u32 {
    nowplaying::TICKS.swap(0, std::sync::atomic::Ordering::Relaxed)
}
