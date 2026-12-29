//! Glue between the Slint UI and the services. Everything in here runs on
//! the UI thread except futures handed to [`Ctx::spawn`], whose results are
//! delivered back to the UI thread with `slint::invoke_from_event_loop`.

mod slint_ui {
    slint::include_modules!();
}
mod actions;
mod covers;
mod games;
mod hearts;
mod jam;
mod jobs;
mod liked;
pub(crate) mod interaction;
mod net;
mod nowplaying;
mod pages;
pub(crate) mod phone;
mod themes;
mod updates;
pub(crate) mod visualizer;
mod visuals;
/// The window's frame on the desktop (ui/app.slint AppWindow `framed`): KWin's shadow around
/// its round corners unless it's maximized or the mini player, and with the translucent
/// window on, the blur behind it in its shape. Set when that changes, not on every resize.
#[cfg(target_os = "linux")]
pub(crate) fn frame(window: &winit::window::Window, mini: bool, translucent: bool) {
    // The window's corner radius in ui/app.slint (AppWindow frame-r).
    let radius = themes::CORNER.load(std::sync::atomic::Ordering::Relaxed) as f64;
    thread_local! {
        static LAST: std::cell::RefCell<Option<(bool, bool, f64, Option<crate::system::window_glass::Shape>)>> = const { std::cell::RefCell::new(None) };
    }
    let framed = !mini && !window.is_maximized() && window.fullscreen().is_none();
    let size = window.inner_size().to_logical::<f64>(window.scale_factor());
    let blur = (translucent && !mini).then(|| (0.0, 0.0, size.width, size.height, if framed { radius } else { 0.0 }));
    let now = (mini, framed, radius, blur);
    let before = LAST.with(|l| l.replace(Some(now)));
    if before.is_some_and(|(m, f, r, _)| m == mini && f == framed && r == radius) {
        // (Only the blur's shape follows a resize.)
        if before.is_some_and(|(_, _, _, b)| b != blur) && blur.is_some() {
            crate::system::window_glass::set(window, blur);
        }
        return;
    }
    crate::system::window_glass::shadow(window, framed.then_some(radius));
    if !mini {
        crate::system::window_glass::set(window, blur);
    }
}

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

/// Artwork loads at once (as many over the network as from the disk), and the most kept
/// waiting (older ones are dropped: a row scrolled back to asks again).
const ART_PARALLEL: usize = 6;
const ART_QUEUE_MAX: usize = 400;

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
    SpotifyPlaylist,
    /// ... starting with this song.
    LocalPlaylist(Option<Track>),
    RenameSpotify,
    RenameLocal,
}

/// The lists "Find in this list" works on (one is on screen at a time).
const FIND_LISTS: [&str; 3] = ["detail", "downloads", "grid-rows"];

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
    /// Loading now: over the network, and at hand.
    art_running: [usize; 2],
    images: ImageCache,
    /// The rows and cards of each list that hold their cover (see `apply_art`).
    covered: HashMap<String, BTreeSet<usize>>,
    pub me: Option<Me>,
    pub detail: DetailCtx,
    pub menu_target: Option<(String, usize)>,
    pub menu_mode: String,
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
    /// Songs in the queue that Smart Shuffle added (marked there).
    pub queue_picks: std::collections::HashSet<String>,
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

/// Small UI-thread LRU of ready `slint::Image`s so the same cover shown in
/// several places (card + now playing + queue) shares one GPU texture.
/// Bounded by the pixels it keeps (each decoded cover stays in memory as
/// long as it's here), and emptied when the window goes to the tray.
#[derive(Default)]
struct ImageCache {
    map: HashMap<(String, u32), slint::Image>,
    order: VecDeque<(String, u32)>,
    bytes: usize,
}

impl ImageCache {
    /// ~40 screenfuls of list covers, or 14 now-playing-size ones. (It was
    /// 220 covers of any size: up to ~70 MB of pixels.)
    const MAX_BYTES: usize = 18 << 20;
    const MAX_ITEMS: usize = 220;

    fn size_of(img: &slint::Image) -> usize {
        let s = img.size();
        s.width as usize * s.height as usize * 4
    }
    fn get(&mut self, k: &(String, u32)) -> Option<slint::Image> {
        self.map.get(k).cloned()
    }
    fn put(&mut self, k: (String, u32), img: slint::Image) {
        self.bytes += Self::size_of(&img);
        match self.map.insert(k.clone(), img) {
            Some(old) => self.bytes -= Self::size_of(&old),
            None => self.order.push_back(k),
        }
        while self.order.len() > Self::MAX_ITEMS || (self.bytes > Self::MAX_BYTES && self.order.len() > 1) {
            if let Some(old) = self.order.pop_front()
                && let Some(img) = self.map.remove(&old)
            {
                self.bytes -= Self::size_of(&img);
            }
        }
    }
    fn clear(&mut self) {
        *self = Self::default();
    }
}

/// A row's cover, logical px.
pub(crate) const ROW_ART: f32 = if cfg!(target_os = "android") { 48.0 } else { 42.0 };

/// Pixels a list's covers may hold: more than any screen shows, so what's in view stays.
const ROW_COVERS: usize = 12 << 20;
const CARD_COVERS: usize = 64 << 20;

/// Which of the covers waiting is next: the newest, but one at hand needn't wait for those
/// that come over a slow line (`waiting`: whether each is at hand, `running`: see `Ctx`).
fn next_cover(mut waiting: impl DoubleEndedIterator<Item = bool> + ExactSizeIterator, running: [usize; 2]) -> Option<usize> {
    waiting.rposition(|here| running[here as usize] < ART_PARALLEL)
}

/// `idx` holds its cover now: those that give theirs back, when more than `max` do (the ones
/// more than half of that away).
fn cover_kept(held: &mut BTreeSet<usize>, idx: usize, max: usize) -> Vec<usize> {
    held.insert(idx);
    if held.len() <= max {
        return vec![];
    }
    let far: Vec<usize> = held.iter().copied().filter(|i| i.abs_diff(idx) > max / 2).collect();
    held.retain(|i| i.abs_diff(idx) <= max / 2);
    far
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

/// Where the open menu is.
fn open_menu_rect(s: &State) -> interaction::Rect {
    let h = s.get_menu_entries().row_count() as f32 * interaction::MENU_ITEM_H + interaction::MENU_PAD;
    interaction::Rect { x: s.get_menu_x(), y: s.get_menu_y(), w: interaction::MENU_W, h: h.min(s.get_menu_max_h()) }
}

/// A press outside a heart's card closes it (and goes on to what's beneath).
fn close_card(ui: &AppWindow, x: f32, y: f32) {
    let h = ui.global::<UiHearts>();
    let card = interaction::Rect { x: h.get_card_x(), y: h.get_card_y(), w: h.get_card_w(), h: h.get_card_h() };
    if x.is_nan() || !card.contains(x, y) {
        h.set_card_open(false);
    }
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

pub fn to_image(p: &Pixels) -> slint::Image {
    slint::Image::from_rgba8(SharedPixelBuffer::clone_from_slice(&p.rgba, p.width, p.height))
}

pub(crate) fn ss(s: impl AsRef<str>) -> SharedString {
    SharedString::from(s.as_ref())
}

/// Physical pixel size for a logical size (HiDPI / fractional scaling).
fn px(ui: &AppWindow, logical: f32) -> u32 {
    let scale = ui.window().scale_factor();
    crate::core::model::set_display_scale(scale);
    (logical * scale).ceil().clamp(32.0, 1400.0) as u32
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
        s.set_toast(ss(msg.into()));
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
            ui.global::<State>().set_toast_action(ss(action));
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
        self.toast(e.to_string(), true);
    }

    // ------------------------------------------------------------ lists

    pub fn set_cards(&mut self, list: &str, cards: Vec<Card>) -> ModelRc<UiCard> {
        // The same cards again (a page visited again): the model already shown, so nothing is
        // built again and the artwork stays.
        if let Some(ListData::Cards { model, items }) = self.lists.get(list)
            && *items == cards
        {
            return ModelRc::from(model.clone());
        }
        let model = Rc::new(VecModel::from(cards.iter().enumerate().map(|(i, c)| self.ui_card(list, i, c)).collect::<Vec<_>>()));
        self.lists.insert(list.to_string(), ListData::Cards { model: model.clone(), items: cards });
        self.covered.remove(list);
        self.art_inflight.retain(|(l, _)| l != list);
        ModelRc::from(model)
    }

    pub fn set_rows(&mut self, list: &str, tracks: Vec<Track>, context: Option<String>) -> ModelRc<UiRow> {
        if list == "detail" || list == "search:tracks" {
            let _rt = self.svc.rt.enter();
            self.svc.player.look_up(&tracks);
        }
        // The same songs again: the model already shown (see `set_cards`).
        if let Some(ListData::Rows { model, items, context: was }) = self.lists.get(list)
            && *items == tracks
            && *was == context
        {
            return self.found(list, model.clone());
        }
        let model = Rc::new(VecModel::from(tracks.iter().enumerate().map(|(i, t)| self.ui_row(list, i, t)).collect::<Vec<_>>()));
        self.lists.insert(list.to_string(), ListData::Rows { model: model.clone(), items: tracks, context });
        self.covered.remove(list);
        self.art_inflight.retain(|(l, _)| l != list);
        self.found(list, model)
    }

    /// A list's rows as shown: all, or those "Find in this list" matches. A live view of the
    /// same rows, each with its own place in the list, so playing one plays the list from it.
    fn found(&self, list: &str, model: Rc<VecModel<UiRow>>) -> ModelRc<UiRow> {
        if !FIND_LISTS.contains(&list) || (self.find.is_empty() && self.sort == Default::default()) {
            return ModelRc::from(model);
        }
        let sorted: ModelRc<UiRow> = match self.rows(list).filter(|_| self.sort != Default::default()) {
            None => ModelRc::from(model),
            Some((items, _)) => {
                let mut place = vec![0usize; items.len()];
                sorting::order(items, self.sort).into_iter().enumerate().for_each(|(at, i)| place[i] = at);
                let at = move |r: &UiRow| place.get(r.index as usize).copied().unwrap_or(usize::MAX);
                ModelRc::new(slint::SortModel::new(model, move |a: &UiRow, b: &UiRow| at(a).cmp(&at(b))))
            }
        };
        if self.find.is_empty() {
            return sorted;
        }
        let find = self.find.clone();
        ModelRc::new(slint::FilterModel::new(sorted, move |r: &UiRow| interaction::finds(&find, &[&r.title, &r.subtitle, &r.album])))
    }

    /// The open page's songs shown, and played, in another order.
    pub fn set_sort(&mut self, by: sorting::By) {
        self.sort = by;
        if let Some(ui) = self.ui() {
            ui.global::<State>().set_sorted(by != Default::default());
        }
        self.show_lists();
    }

    /// A list's songs in the order shown, with where row `idx` is in it. Another order than
    /// its own is no longer its playlist or album: it plays by itself.
    pub fn in_order(&self, list: &str, idx: usize) -> Option<(Vec<Track>, usize, Option<String>)> {
        let (items, ctx) = self.rows(list)?;
        if self.sort == Default::default() || !FIND_LISTS.contains(&list) {
            return Some((items.to_vec(), idx, ctx.cloned()));
        }
        let order = sorting::order(items, self.sort);
        Some((order.iter().map(|&i| items[i].clone()).collect(), order.iter().position(|&i| i == idx).unwrap_or(0), None))
    }

    pub fn set_find(&mut self, text: &str) {
        self.find = text.trim().to_lowercase();
        self.show_lists();
    }

    fn show_lists(&mut self) {
        let Some(ui) = self.ui() else { return };
        let s = ui.global::<State>();
        for list in FIND_LISTS {
            let Some(ListData::Rows { model, .. }) = self.lists.get(list) else { continue };
            let m = self.found(list, model.clone());
            match list {
                "detail" => s.set_d_rows(m),
                "downloads" => s.set_dl_songs(m),
                _ => s.set_grid_rows(m),
            }
        }
    }

    /// A song was downloaded, or its download removed: its mark in every list.
    pub fn sync_downloads(&mut self) {
        self.downloaded = crate::core::youtube::downloaded_uris();
        self.refresh_rows();
    }

    /// Put `tracks` at rows `offset..` of a row list. Rows that already show
    /// the same song stay untouched (no flicker, artwork kept, scroll
    /// position kept); different rows are replaced in place; with `last`,
    /// rows after the final page are removed. Order always follows
    /// `tracks`. Returns false if the list doesn't exist.
    pub fn patch_rows(&mut self, list: &str, offset: usize, tracks: Vec<Track>, last: bool) -> bool {
        let Some(ListData::Rows { items, .. }) = self.lists.get(list) else { return false };
        let len = items.len();
        let start = offset.min(len);
        let changed: Vec<(usize, UiRow)> = tracks
            .iter()
            .enumerate()
            .filter(|(i, t)| items.get(start + i) != Some(*t))
            .map(|(i, t)| (start + i, t))
            .collect::<Vec<_>>()
            .into_iter()
            .map(|(i, t)| (i, self.ui_row(list, i, t)))
            .collect();
        let end = start + tracks.len();
        if let Some(ListData::Rows { model, items, .. }) = self.lists.get_mut(list) {
            for (i, row) in changed {
                if i < items.len() {
                    items[i] = tracks[i - start].clone();
                    model.set_row_data(i, row);
                } else {
                    items.push(tracks[i - start].clone());
                    model.push(row);
                }
            }
            if last {
                while items.len() > end {
                    items.pop();
                    model.remove(items.len());
                }
            }
        }
        self.art_inflight.retain(|(l, i)| l != list || *i < start);
        // (Songs came in: their places among the rest are worked out again.)
        if self.sort != Default::default() && FIND_LISTS.contains(&list) {
            self.show_lists();
        }
        true
    }

    /// A song shown in any list, by URI.
    pub fn track_by_key(&self, key: &str) -> Option<Track> {
        self.lists.values().find_map(|d| match d {
            ListData::Rows { items, .. } => items.iter().find(|t| t.target() == key).cloned(),
            _ => None,
        })
    }

    pub fn rows(&self, list: &str) -> Option<(&[Track], Option<&String>)> {
        match self.lists.get(list)? {
            ListData::Rows { items, context, .. } => Some((items, context.as_ref())),
            _ => None,
        }
    }

    /// A row's cover as it's shown (the playing song's own list of one: the player's).
    fn row_picture(&self, list: &str, idx: usize) -> Option<slint::Image> {
        if list == "np-current" {
            let ui = self.ui()?;
            let s = ui.global::<State>();
            return s.get_np_has_art().then(|| s.get_np_art());
        }
        match self.lists.get(list)? {
            ListData::Rows { model, .. } => model.row_data(idx).filter(|r| r.has_image).map(|r| r.image),
            _ => None,
        }
    }

    pub fn card(&self, list: &str, idx: usize) -> Option<&Card> {
        match self.lists.get(list)? {
            ListData::Cards { items, .. } => items.get(idx),
            _ => None,
        }
    }

    fn ui_card(&mut self, list: &str, i: usize, c: &Card) -> UiCard {
        let size = self.card_px.get(list).copied().unwrap_or_else(|| self.art_px(176.0));
        let cached = self.images.get(&(c.art.key(), size));
        let liked = c.kind == CardKind::Liked || (c.uri == crate::core::youtube::LIKED_MUSIC && c.art.is_none());
        let img = cached.or_else(|| liked.then(liked_cover));
        UiCard {
            list: ss(list),
            index: i as i32,
            kind: ss(c.kind.as_str()),
            id: ss(&c.id),
            uri: ss(&c.uri),
            title: ss(&c.title),
            subtitle: ss(&c.subtitle),
            has_image: img.is_some(),
            image: img.unwrap_or_default(),
            round: c.kind == CardKind::Artist,
        }
    }

    fn ui_row(&mut self, list: &str, i: usize, t: &Track) -> UiRow {
        let size = self.art_px(ROW_ART);
        let img = self.images.get(&(t.art.key(), size));
        let active = self.np.active() && t.plays_as(&self.np.target);
        let artists = if t.is_local() && t.artists.is_empty() { "Unknown artist".to_string() } else { t.artist_names() };
        // Spotify won't play it here (dimmed, like Spotify's own apps); a download plays, and
        // so does any of its songs when everything plays from YouTube Music.
        let downloaded = self.downloaded.contains(&t.uri);
        let elsewhere = !t.playable && self.svc.player.plays_elsewhere(t);
        let unavailable = !t.playable && !downloaded && !elsewhere && !t.is_local() && !t.uri.starts_with("spotify:local:");
        // A liked file that was moved or deleted (Library::device_likes).
        let missing = !t.playable && t.is_local() && list == "detail";
        let (liked, places, waiting) = self.heart_of(list, t.target(), hearts::signed(self));
        UiRow {
            list: ss(list),
            index: i as i32,
            title: ss(&t.title),
            subtitle: ss(match (unavailable, artists.is_empty()) {
                (true, true) => "Not available".to_string(),
                (true, false) => format!("Not available here · {artists}"),
                _ if missing => format!("File not found · {artists}"),
                _ => artists,
            }),
            album: ss(&t.album),
            duration: ss(if t.duration_ms > 0 { model::fmt_duration(t.duration_ms) } else { String::new() }),
            number: ss(match t.number {
                Some(n) if list == "detail" && self.detail.album_numbers => n.to_string(),
                _ => (i + 1).to_string(),
            }),
            has_image: img.is_some(),
            image: img.unwrap_or_default(),
            explicit: t.explicit,
            playable: t.playable || downloaded || elsewhere || (t.is_local() && !missing),
            downloaded,
            active,
            liked,
            places,
            waiting,
            local: t.is_local(),
            youtube: crate::core::youtube::is_streamed(&t.uri),
            pick: list == "queue" && self.queue_picks.contains(t.target()),
        }
    }

    fn thumb_px(&self, logical: f32) -> u32 {
        self.ui().map(|u| px(&u, logical)).unwrap_or(logical as u32 * 2)
    }

    /// The size a cover drawn at `logical` is decoded at (and kept under).
    fn art_px(&self, logical: f32) -> u32 {
        self.thumb_px(logical.max(32.0)).div_ceil(16) * 16
    }

    /// Lazy artwork for a card/row that just became visible.
    /// `logical`: the size it's drawn at, so it's decoded at exactly the
    /// pixels it covers (16 px steps; a larger texture minified without
    /// mipmaps shimmers, a smaller one is soft).
    pub fn request_art(&mut self, list: &str, idx: usize, logical: f32) {
        let key = (list.to_string(), idx);
        if self.art_inflight.contains(&key) {
            return;
        }
        let art = match self.lists.get(list) {
            Some(ListData::Cards { items, .. }) => items.get(idx).map(|c| c.art.clone()),
            Some(ListData::Rows { items, .. }) => items.get(idx).map(|t| t.art.clone()),
            None => None,
        };
        let Some(art) = art.filter(|a| !a.is_none()) else { return };
        let size = self.art_px(logical);
        if matches!(self.lists.get(list), Some(ListData::Cards { .. })) && self.card_px.get(list) != Some(&size) {
            self.card_px.insert(list.to_string(), size);
        }
        if let Some(img) = self.images.get(&(art.key(), size)) {
            self.apply_art(list, idx, img);
            return;
        }
        self.art_inflight.insert(key);
        let here = self.svc.art.here(&art.for_px(size));
        self.art_queue.push((here, list.to_string(), idx, art, size));
        if self.art_queue.len() > ART_QUEUE_MAX {
            for (_, l, i, _, _) in self.art_queue.drain(..self.art_queue.len() - ART_QUEUE_MAX) {
                self.art_inflight.remove(&(l, i));
            }
        }
        self.pump_art();
    }

    /// Start queued artwork loads, newest first (see `next_cover`).
    fn pump_art(&mut self) {
        while let Some(at) = next_cover(self.art_queue.iter().map(|q| q.0), self.art_running) {
            let (here, list_s, idx, art, size) = self.art_queue.remove(at);
            // The list was replaced meanwhile: the row shows something else now.
            if self.art_at(&list_s, idx).as_ref() != Some(&art) {
                self.art_inflight.remove(&(list_s, idx));
                continue;
            }
            if let Some(img) = self.images.get(&(art.key(), size)) {
                self.art_inflight.remove(&(list_s.clone(), idx));
                self.apply_art(&list_s, idx, img);
                continue;
            }
            self.art_running[here as usize] += 1;
            let cache = self.svc.art.clone();
            // Fetched at a rendition at least as large as it's drawn.
            let a2 = art.for_px(size);
            self.spawn(async move { cache.load(&a2, size).await }, move |c, res| {
                c.art_running[here as usize] -= 1;
                c.art_inflight.remove(&(list_s.clone(), idx));
                match res {
                    Ok(p) => {
                        let img = to_image(&p);
                        c.images.put((art.key(), size), img.clone());
                        // The list may have been replaced or patched while this
                        // loaded: only paint the row if it still shows this art.
                        if c.art_at(&list_s, idx).as_ref() == Some(&art) {
                            c.apply_art(&list_s, idx, img);
                        }
                    }
                    Err(e) => log::debug!("artwork: {e}"),
                }
                c.pump_art();
            });
        }
    }

    fn art_at(&self, list: &str, idx: usize) -> Option<Art> {
        match self.lists.get(list)? {
            ListData::Cards { items, .. } => items.get(idx).map(|c| c.art.clone()),
            ListData::Rows { items, .. } => items.get(idx).map(|t| t.art.clone()),
        }
    }

    /// Row `idx` of `list` gets its cover, and rows far from it in a long list give theirs
    /// back: a list held every cover it ever showed (~37 KB a row, 0.5 MB a card at 2x). They
    /// ask again when they're scrolled back to.
    fn apply_art(&mut self, list: &str, idx: usize, img: slint::Image) {
        let budget = if matches!(self.lists.get(list), Some(ListData::Rows { .. })) { ROW_COVERS } else { CARD_COVERS };
        let far = cover_kept(self.covered.entry(list.to_string()).or_default(), idx, budget / ImageCache::size_of(&img).max(1));
        if !far.is_empty() {
            for i in far {
                self.set_cover(list, i, None);
            }
            self.schedule_trim();
        }
        self.set_cover(list, idx, Some(img));
    }

    fn set_cover(&self, list: &str, idx: usize, img: Option<slint::Image>) {
        let has = img.is_some();
        let img = img.unwrap_or_default();
        match self.lists.get(list) {
            Some(ListData::Cards { model, .. }) => {
                if let Some(mut c) = model.row_data(idx) {
                    c.image = img;
                    c.has_image = has;
                    model.set_row_data(idx, c);
                }
            }
            Some(ListData::Rows { model, .. }) => {
                if let Some(mut r) = model.row_data(idx) {
                    r.image = img;
                    r.has_image = has;
                    model.set_row_data(idx, r);
                }
            }
            None => {}
        }
    }

    /// Now Playing's heart (the player bar, the full player, the mini player and, on
    /// Android, the media notification) from the like cache: every change of the cache
    /// passes through here (via `refresh_rows`), so they never disagree with the rows.
    pub fn sync_np_liked(&mut self) {
        // (Any song: one whose account isn't signed in is liked on this device.)
        let t = &self.np.target;
        let can = self.np.active() && !self.np.ad && (t.starts_with("spotify:track:") || crate::core::youtube::is_streamed(t) || t.starts_with('/') || std::path::Path::new(t).is_absolute());
        let (liked, places, waiting) = if can { self.heart_of("", t, hearts::signed(self)) } else { (false, 0, false) };
        if let Some(ui) = self.ui() {
            let s = ui.global::<State>();
            s.set_np_can_like(can);
            s.set_np_liked(liked);
            s.set_np_places(places);
            s.set_np_like_waiting(waiting);
        }
        #[cfg(target_os = "android")]
        crate::android::media_like(can, liked);
    }

    /// Refresh the "playing" highlight and like flags in every row list.
    pub fn refresh_rows(&mut self) {
        self.sync_np_liked();
        let target = if self.np.active() { self.np.target.clone() } else { String::new() };
        // Downloaded (or no longer): its words change too, not only a flag.
        let mut stale: Vec<(String, usize, Track)> = vec![];
        let signed = hearts::signed(self);
        for (list, data) in &self.lists {
            if let ListData::Rows { model, items, .. } = data {
                for (i, t) in items.iter().enumerate() {
                    let Some(mut r) = model.row_data(i) else { continue };
                    if r.downloaded != self.downloaded.contains(&t.uri) {
                        stale.push((list.clone(), i, t.clone()));
                        continue;
                    }
                    let active = t.plays_as(&target);
                    let (liked, places, waiting) = self.heart_of(list, t.target(), signed);
                    if r.active != active || (r.liked, r.places, r.waiting) != (liked, places, waiting) {
                        r.active = active;
                        (r.liked, r.places, r.waiting) = (liked, places, waiting);
                        model.set_row_data(i, r);
                    }
                }
            }
        }
        for (list, i, t) in stale {
            let row = self.ui_row(&list, i, &t);
            if let Some(ListData::Rows { model, .. }) = self.lists.get(&list) {
                model.set_row_data(i, row);
            }
        }
        hearts::show_card(self);
    }

    /// "Saved in library" flags for a list's first rows (and optionally the
    /// page's album/playlist itself) in ONE request — the Web API accepts up
    /// to 40 mixed URIs. Rows further down keep their cached flag.
    pub fn load_liked_flags(&mut self, list: &str, header: Option<String>) {
        let Some((tracks, _)) = self.rows(list) else { return };
        let mut uris: Vec<String> = header.iter().cloned().collect();
        uris.extend(tracks.iter().filter(|t| t.uri.starts_with("spotify:track:") && !self.likes.known(&t.uri)).map(|t| t.uri.clone()).take(5000));
        if uris.is_empty() || !self.svc.spotify.has_refresh_token() {
            self.refresh_rows();
            return;
        }
        let sp = self.svc.spotify.clone();
        self.spawn_page(
            async move {
                let flags = catalog::library_contains(&sp, &uris).await;
                (uris, flags)
            },
            move |c, (uris, flags)| match flags {
                Ok(flags) => {
                    for (u, f) in uris.iter().zip(flags) {
                        if header.as_deref() == Some(u.as_str()) {
                            if let Some(ui) = c.ui() {
                                ui.global::<State>().set_d_saved(f);
                            }
                        } else {
                            c.likes.heard(u, f);
                        }
                    }
                    c.refresh_rows();
                }
                Err(e) => log::info!("liked flags: {e}"),
            },
        );
    }

    // ------------------------------------------------------------ memory

    /// The window went to the tray (a phone: Liquify isn't in front anymore): covers kept for pages not on screen
    /// go (what the page shown holds stays), then the freed heap is handed
    /// back to the OS.
    pub fn hidden_to_tray(&mut self) {
        self.images.clear();
        self.schedule_trim();
    }

    /// Hands freed heap back to the OS once the UI has been quiet for 4 s
    /// (after startup, a page switch, closing to the tray): glibc keeps
    /// what a page's models and decoded artwork freed until then. One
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

    // ------------------------------------------------------------ navigation

    pub fn navigate(&mut self, page: Page, push: bool) {
        self.navigate_dir(page, push, 1);
    }

    pub fn navigate_dir(&mut self, page: Page, push: bool, dir: i32) {
        self.page_failed = false;
        if self.page != page && let Some(ui) = self.ui() {
            ui.global::<State>().set_menu_open(false);
            ui.global::<UiHearts>().set_card_open(false);
            ui.global::<UiHearts>().set_tip_shown(false);
        }
        if self.page == Page::Games && page != Page::Games {
            games::leave(self);
        }
        // Another page starts with its whole list, in its own order.
        if self.page != page && self.sort != Default::default() {
            self.set_sort(Default::default());
        }
        if self.page != page && !self.find.is_empty() {
            if let Some(ui) = self.ui() {
                ui.global::<State>().set_find(ss(""));
            }
            self.set_find("");
        }
        // A list (album, playlist, artist…) opening or closing slides in; tabs swap at once.
        let tab = |p: &Page| matches!(p, Page::Home | Page::Search | Page::Library | Page::Local | Page::Settings | Page::Wrapped | Page::Downloads | Page::Games);
        let slide = !(tab(&page) && tab(&self.page)) && !matches!((&page, &self.page), (Page::Liked(_), Page::Liked(_)));
        if push && self.page != page && phone::is_place(&page) && self.ui().is_some_and(|ui| ui.global::<State>().get_phone()) {
            // A phone's places aren't a trail: Back from any of them is Home, then out.
            self.back = if page == Page::Home { vec![] } else { vec![(Page::Home, Left::default())] };
            self.fwd.clear();
            self.page = page.clone();
        } else if push && self.page != page {
            let left = self.left();
            let prev = std::mem::replace(&mut self.page, page.clone());
            self.back.push((prev, left));
            if self.back.len() > 50 {
                self.back.remove(0);
            }
            self.fwd.clear();
        } else {
            self.page = page.clone();
        }
        self.nav_gen += 1;
        self.schedule_trim();
        let Some(ui) = self.ui() else { return };
        let s = ui.global::<State>();
        s.set_can_back(!self.back.is_empty());
        s.set_can_forward(!self.fwd.is_empty());
        s.set_error(ss(""));
        s.set_error_kind(ss(""));
        s.set_nav_dir(dir);
        s.set_np_expanded(false);
        // enter transition: jump to the "entering" pose, then animate in
        s.set_entering(slide);
        if page.slint_name() == "detail" {
            s.set_d_scroll(0.0);
            s.set_d_every(false);
            s.set_d_back_to(0.0);
        }
        s.set_page(ss(page.slint_name()));
        slint::Timer::single_shot(std::time::Duration::from_millis(16), || {
            on(|c| {
                if let Some(ui) = c.ui() {
                    ui.global::<State>().set_entering(false);
                }
            });
        });
        if page != Page::Search {
            ui.invoke_focus_root();
        }
        pages::load(self, page);
        show_starting(self);
    }

    pub fn go_back(&mut self) {
        if let Some((p, left)) = self.back.pop() {
            let here = self.left();
            let cur = std::mem::replace(&mut self.page, p.clone());
            self.fwd.push((cur, here));
            self.navigate_dir(p, false, -1);
            self.return_to(left);
        }
    }

    pub fn go_forward(&mut self) {
        if let Some((p, left)) = self.fwd.pop() {
            let here = self.left();
            let cur = std::mem::replace(&mut self.page, p.clone());
            self.back.push((cur, here));
            self.navigate(p, false);
            self.return_to(left);
        }
    }

    pub fn reload(&mut self) {
        let (p, left) = (self.page.clone(), self.left());
        self.navigate(p, false);
        self.return_to(left);
    }

    /// Where the open list stands, to find it like that again.
    fn left(&self) -> Left {
        let Some(ui) = self.ui().filter(|_| self.page.slint_name() == "detail") else { return Left::default() };
        let s = ui.global::<State>();
        Left { scroll: -s.get_d_scroll(), every: s.get_d_every() }
    }

    fn return_to(&self, left: Left) {
        let Some(ui) = self.ui() else { return };
        let s = ui.global::<State>();
        s.set_d_every(left.every);
        s.set_d_back_to(left.scroll);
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

/// Cover for "Liked Songs": a white heart on one plain red, drawn at 256 px so it stays
/// sharp on the phone's big tiles.
fn liked_cover() -> slint::Image {
    thread_local! {
        // Drawn once: every card list built afterwards shares it.
        static COVER: slint::Image = draw_liked_cover();
    }
    COVER.with(|c| c.clone())
}

fn draw_liked_cover() -> slint::Image {
    let n = 256u32;
    let mut buf = SharedPixelBuffer::<slint::Rgba8Pixel>::new(n, n);
    let nf = n as f32;
    // The heart (x² + y² − 1)³ − x²y³ ≤ 0, centred, ~44 % of the tile wide.
    let scale = nf * 0.19;
    let (cx, cy) = (nf * 0.5, nf * 0.53);
    let inside = |x: f32, y: f32| {
        let (hx, hy) = ((x - cx) / scale, (cy - y) / scale);
        let a = hx * hx + hy * hy - 1.0;
        a * a * a - hx * hx * hy * hy * hy <= 0.0
    };
    const SS: u32 = 4; // 4×4 samples a pixel: a smooth edge
    for (i, px) in buf.make_mut_slice().iter_mut().enumerate() {
        let (ix, iy) = (i as u32 % n, i as u32 / n);
        let bg = [214.0, 58.0, 72.0];
        let mut cover = 0u32;
        for sy in 0..SS {
            for sx in 0..SS {
                let (x, y) = (ix as f32 + (sx as f32 + 0.5) / SS as f32, iy as f32 + (sy as f32 + 0.5) / SS as f32);
                cover += u32::from(inside(x, y));
            }
        }
        let k = cover as f32 / (SS * SS) as f32;
        let mix = |c: f32| (c + (255.0 - c) * k).round().clamp(0.0, 255.0) as u8;
        *px = slint::Rgba8Pixel { r: mix(bg[0]), g: mix(bg[1]), b: mix(bg[2]), a: 255 };
    }
    slint::Image::from_rgba8(buf)
}

/// Build the window, wire callbacks and start background sync.
pub fn build(svc: Services, np_rx: tokio::sync::watch::Receiver<NowPlaying>, notices: tokio::sync::mpsc::UnboundedReceiver<crate::playback::Notice>) -> anyhow::Result<AppWindow> {
    let ui = AppWindow::new()?;
    let settings = crate::core::config::load_settings();
    {
        let s = ui.global::<State>();
        s.set_version(ss(env!("CARGO_PKG_VERSION").replace("-beta", " beta")));
        s.set_windows(cfg!(windows));
        s.set_translucent(settings.window_blur);
        // Launch: the glass settles into place once the window is up (see AppWindow `boot`).
        if !settings.reduce_motion {
            s.set_launched(false);
            let weak = ui.as_weak();
            slint::Timer::single_shot(std::time::Duration::from_millis(90), move || {
                if let Some(ui) = weak.upgrade() {
                    ui.global::<State>().set_launched(true);
                }
            });
        }
        s.set_grain(to_image(&crate::core::art::grain_tile()));
        #[cfg(target_os = "android")]
        nowplaying::last_light(&s);
        s.set_volume(settings.local_volume as i32);
        s.set_greeting(ss(home_greeting()));
        s.set_logged_in(svc.spotify.has_refresh_token());
        if !settings.last_tier.is_empty() {
            s.set_plan(ss(plan_label(&settings.last_tier)));
            s.set_free_plan(!crate::playback::spotify_engine::tier_uses_librespot(Some(&settings.last_tier)));
        }
    }
    let ctx = Ctx {
        ui: ui.as_weak(),
        svc,
        page: Page::Home,
        back: vec![],
        fwd: vec![],
        nav_gen: 0,
        lists: HashMap::new(),
        art_inflight: HashSet::new(),
        card_px: HashMap::new(),
        art_queue: Vec::new(),
        art_running: [0; 2],
        images: ImageCache::default(),
        covered: HashMap::new(),
        me: None,
        detail: DetailCtx::default(),
        menu_target: None,
        menu_mode: String::new(),
        prompt: None,
        np: NowPlaying::default(),
        lyrics: vec![],
        lyrics_for: String::new(),
        muted_from: None,
        bg_slot_a: true,
        art_serial: 0,
        search_gen: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        page_failed: false,
        home_spotify: Default::default(),
        home_local: vec![],
        home_shown: Vec::new(),
        home_youtube: vec![],
        hovered: None,
        home_youtube_shelves: vec![],
        home_youtube_at: None,
        queue_picks: Default::default(),
        home_pending: 0,
        home_failures: vec![],
        covers: Default::default(),
        np_dir: (1, None),
        toast_gen: 0,
        toast_link: None,
        toast_link_shown: None,
        saved_size: None,
        #[cfg(not(target_os = "android"))]
        saved_pos: None,
        my_playlists: vec![],
        likes: Default::default(),
        hearts: Default::default(),
        games: Default::default(),
        sort: Default::default(),
        starting: None,
        update: None,
        downloaded: crate::core::youtube::downloaded_uris(),
        find: String::new(),
        sleep: None,
        devices: vec![],
        intents: interaction::Intents::default(),
        volume_pending: None,
        volume_sending: false,
        system_dark: true,
        system_reduce_motion: false,
        jobs: Default::default(),
    };
    ui.global::<State>().set_covers(ctx.covers.model.clone().into());
    CTX.with(|c| *c.borrow_mut() = Some(ctx));
    actions::wire(&ui);
    hearts::wire(&ui);
    games::wire(&ui);
    jam::wire(&ui);
    install_input_hook(&ui);
    wake_snow(&ui.global::<State>());
    watch_system_preferences();
    nowplaying::start(&ui, np_rx, notices);
    net::start();
    actions::load_settings_into_ui();
    if let Some(rt) = with(|c| c.svc.rt.clone()) {
        updates::start(&rt);
    }
    with(|c| {
        if c.svc.library.lock().rescued {
            c.toast("Your library's file was damaged. Liquify saved what it could read of your playlists and history, and kept the old file.", true);
        }
        if c.svc.library.lock().unsaved {
            c.toast("Your library can't be saved: is the drive full? What you change now is gone when Liquify closes.", true);
        }
        c.svc.rt.spawn(async {
            // (Out of the start's way.)
            tokio::time::sleep(std::time::Duration::from_secs(90)).await;
            let path = crate::core::config::data_dir().join("library.sqlite3");
            if let Ok(Err(e)) = tokio::task::spawn_blocking(move || crate::core::library::check_file(&path)).await {
                log::warn!("the library's file couldn't be checked: {e:#}");
            }
        });
        hearts::load(c);
        // The song played last, paused, when it was from Liquify's own queue (YouTube
        // Music or local music; Spotify's player restores its own).
        let last = c.svc.library.lock().history_recent(1).ok().and_then(|h| h.into_iter().next());
        if let Some(h) = last {
            c.svc.player.restore_queue(&h.target);
        }
        c.navigate(Page::Home, false);
        pages::refresh_me(c);
        // Signed out by Spotify (not by the person: their sign-out clears
        // the saved session), e.g. while Liquify was closed: sign in again
        // quietly. Never in tests, which run on their own profiles.
        if !c.svc.spotify.has_refresh_token() && !crate::core::config::load_settings().signed_out && std::env::var_os("LIQUIFY_TEST_NO_SIGNIN").is_none() {
            actions::sign_in(c, actions::SignInVia::Silent);
        }
        // Incremental: only files whose mtime changed are re-read.
        actions::rescan(c);
        // Testing: start on Search with a query (screenshots without typing).
        if let Some(q) = std::env::var("LIQUIFY_TEST_SEARCH").ok().filter(|q| !q.is_empty()) {
            if let Some(ui) = c.ui() {
                ui.global::<State>().set_search_text(ss(&q));
            }
            c.navigate(Page::Search, true);
        }
        test_hooks(c);
        // Testing: open a playlist and play one of its rows, exactly as a
        // click on that row does (`spotify:playlist:<id>#<row>`).
        if let Some((uri, row)) = std::env::var("LIQUIFY_TEST_PLAY").ok().and_then(|v| {
            let (u, r) = v.split_once('#')?;
            Some((u.to_string(), r.parse::<usize>().ok()?))
        }) && let Some((_, id)) = crate::core::model::split_uri(&uri)
        {
            c.navigate(Page::Playlist(id.to_string()), true);
            test_play_row("detail", row, 0);
        }
        // Testing: `local#<row>` plays a row of Local Music's song list.
        if let Some(row) = std::env::var("LIQUIFY_TEST_PLAY").ok().and_then(|v| v.strip_prefix("local#")?.parse::<usize>().ok()) {
            if let Some(ui) = c.ui() {
                ui.global::<State>().set_local_tab(ss("tracks"));
            }
            c.navigate(Page::Local, true);
            test_play_row("grid-rows", row, 0);
        }
        // Testing: `local#<row>@<seconds>` switches to a local song later
        // (Spotify to local music, as a click on that row does).
        if let Some((row, secs)) = std::env::var("LIQUIFY_TEST_SWITCH").ok().and_then(|v| {
            let (r, s) = v.strip_prefix("local#")?.split_once('@')?;
            Some((r.parse::<usize>().ok()?, s.parse::<u64>().ok()?))
        }) {
            slint::Timer::single_shot(std::time::Duration::from_secs(secs), move || {
                on(move |c| {
                    if let Some(ui) = c.ui() {
                        ui.global::<State>().set_local_tab(ss("tracks"));
                    }
                    c.navigate(Page::Local, true);
                    test_play_row("grid-rows", row, 0);
                })
            });
        }
        // Testing: open the context menu of Local Music's song `<row>`.
        if let Some(row) = std::env::var("LIQUIFY_TEST_MENU").ok().and_then(|v| v.parse::<usize>().ok()) {
            slint::Timer::single_shot(std::time::Duration::from_millis(1800), move || {
                on(move |c| {
                    if let Some(ui) = c.ui() {
                        let s = ui.global::<State>();
                        s.set_sel_list(ss("grid-rows"));
                        s.set_sel_index(row as i32);
                        s.invoke_row_menu(ss("grid-rows"), row as i32, 560.0, 260.0 + row as f32 * 56.0);
                    }
                })
            });
        }
    });
    Ok(ui)
}

/// Screenshot and layout hooks for testing (no effect unless set):
/// LIQUIFY_TEST_PAGE=home|search|library|local|settings[:section],
/// LIQUIFY_TEST_EXPAND=1 (Now Playing), LIQUIFY_TEST_PANEL=queue|lyrics,
/// LIQUIFY_TEST_SNAPSHOT=<png> after LIQUIFY_TEST_SNAPSHOT_MS (default 3000),
/// LIQUIFY_TEST_QUIT=1 to quit after it. LIQUIFY_TEST_APPEARANCE is read by
/// apply_appearance.
fn test_hooks(c: &mut Ctx) {
    #[cfg(not(target_os = "android"))]
    crate::record::set_epoch();
    let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    if let Some((w, h)) = var("LIQUIFY_TEST_SIZE").and_then(|v| {
        let (w, h) = v.split_once('x')?;
        Some((w.parse::<f32>().ok()?, h.parse::<f32>().ok()?))
    }) {
        slint::Timer::single_shot(std::time::Duration::from_millis(300), move || {
            on(move |c| {
                if let Some(ui) = c.ui() {
                    ui.window().set_size(slint::LogicalSize::new(w, h));
                }
            })
        });
    }
    // LIQUIFY_TEST_RESIZE=<steps>[@<start ms>]: a live window resize, one new
    // width every 8 ms (1500 → 900 → 1500 logical px), timed as one frame
    // burst by LIQUIFY_FRAME_STATS; quits after it with LIQUIFY_TEST_QUIT.
    if let Some((steps, at)) = var("LIQUIFY_TEST_RESIZE").and_then(|v| {
        let (s, a) = v.split_once('@').unwrap_or((v.as_str(), "2500"));
        Some((s.parse::<u32>().ok()?, a.parse::<u64>().ok()?))
    }) {
        slint::Timer::single_shot(std::time::Duration::from_millis(at), move || {
            let step = std::cell::Cell::new(0u32);
            let timer = slint::Timer::default();
            crate::RESIZING.store(true, std::sync::atomic::Ordering::Relaxed);
            timer.start(slint::TimerMode::Repeated, std::time::Duration::from_millis(8), move || {
                let i = step.get();
                step.set(i + 1);
                on(move |c| {
                    let Some(ui) = c.ui() else { return };
                    if i >= steps {
                        crate::RESIZING.store(false, std::sync::atomic::Ordering::Relaxed);
                        if std::env::var_os("LIQUIFY_TEST_QUIT").is_some() {
                            slint::Timer::single_shot(std::time::Duration::from_millis(700), || {
                                let _ = slint::quit_event_loop();
                            });
                        }
                        return;
                    }
                    let phase = (i as f32 / steps as f32 * std::f32::consts::TAU).cos();
                    let w = 1200.0 + 300.0 * phase;
                    ui.window().set_size(slint::LogicalSize::new(w.round(), 900.0 + (60.0 * phase).round()));
                });
            });
            std::mem::forget(timer);
        });
    }
    if let Some(p) = var("LIQUIFY_TEST_PAGE") {
        let (page, section) = p.split_once(':').unwrap_or((p.as_str(), ""));
        if let Some(ui) = c.ui() {
            match page {
                "settings" if !section.is_empty() => ui.global::<State>().set_settings_section(ss(section)),
                "local" if !section.is_empty() => ui.global::<State>().set_local_tab(ss(section)),
                "library" if !section.is_empty() => ui.global::<State>().set_library_tab(ss(section)),
                _ => {}
            }
        }
        let page = match page {
            "search" => Page::Search,
            "library" => Page::Library,
            "local" => Page::Local,
            "settings" => Page::Settings,
            "liked" => Page::Liked(liked::Shelf::parse(section)),
            "wrapped" => Page::Wrapped,
            "games" => Page::Games,
            "downloads" => Page::Downloads,
            _ => Page::Home,
        };
        c.navigate(page, true);
    }
    // LIQUIFY_TEST_POINTER=<x>,<y>: where the glass's light comes from.
    if let Some((x, y)) = var("LIQUIFY_TEST_POINTER").and_then(|v| {
        let (x, y) = v.split_once(',')?;
        Some((x.parse::<f32>().ok()?, y.parse::<f32>().ok()?))
    }) && let Some(ui) = c.ui()
    {
        let s = ui.global::<State>();
        s.set_pointer_in(true);
        s.set_pointer_x(x);
        s.set_pointer_y(y);
    }
    // LIQUIFY_TEST_OPEN=localalbum:<artist>/<album> opens a local album page.
    if let Some(rest) = var("LIQUIFY_TEST_OPEN").and_then(|v| v.strip_prefix("localalbum:").map(str::to_string))
        && let Some((artist, album)) = rest.split_once('/')
    {
        c.navigate(Page::LocalAlbum(format!("{artist}\u{1f}{album}")), true);
    }
    // LIQUIFY_TEST_DRAG=<x1>,<y1>,<x2>,<y2>@<ms>[,<shot.png>]: a pointer drag
    // (press, 12 moves, release), optionally snapshotted before the release.
    if let Some((coords, rest)) = var("LIQUIFY_TEST_DRAG").and_then(|v| v.split_once('@').map(|(a, b)| (a.to_string(), b.to_string()))) {
        let c4: Vec<f32> = coords.split(',').filter_map(|x| x.parse().ok()).collect();
        let (ms, shot) = rest.split_once(',').map(|(a, b)| (a.to_string(), Some(b.to_string()))).unwrap_or((rest.clone(), None));
        if c4.len() == 4
            && let Ok(ms) = ms.parse::<u64>()
        {
            slint::Timer::single_shot(std::time::Duration::from_millis(ms), move || test_drag(0, c4.clone(), shot.clone()));
        }
    }
    // LIQUIFY_TEST_FX=off@<ms>,on@<ms>,reverb<n>@<ms>,bass<db>@<ms>: the Sound
    // settings' own handlers on a timeline.
    if let Some(plan) = var("LIQUIFY_TEST_FX") {
        for item in plan.split(',') {
            let Some((what, ms)) = item.split_once('@') else { continue };
            let Ok(ms) = ms.parse::<u64>() else { continue };
            let what = what.to_string();
            slint::Timer::single_shot(std::time::Duration::from_millis(ms), move || {
                on(move |c| {
                    let Some(ui) = c.ui() else { return };
                    let s = ui.global::<State>();
                    match what.as_str() {
                        "off" => s.invoke_set_toggle(ss("effects"), false),
                        "on" => s.invoke_set_toggle(ss("effects"), true),
                        w if w.starts_with("reverb") => s.invoke_fx_value(ss("reverb"), w[6..].parse().unwrap_or(0.0), true),
                        w if w.starts_with("bass") => s.invoke_fx_value(ss("bass"), w[4..].parse().unwrap_or(0.0), true),
                        _ => {}
                    }
                })
            });
        }
    }
    // LIQUIFY_TEST_UI=<step>@<ms>,…: the interface's own handlers on a
    // timeline, as clicks reach them. Steps: open:<playlist id>, play and
    // shuffleplay (the open list's Play / Shuffle buttons), card:<playlist
    // id> (a card's play button), shuffle and repeat (the player bar's
    // buttons), next, login and logout (the Sign in / Sign out buttons),
    // hover:<x>:<y> (the pointer moves there), page:<page>[:<tab>],
    // find:<words> (in the open list), expand:[<panel>] (the full player),
    // localalbum:<artist>/<album>, toast:<text> (a message), key:<up|esc|ctrl|a…>
    // (ctrl stays down), snap:<png> (a snapshot).
    if let Some(plan) = var("LIQUIFY_TEST_UI") {
        for item in plan.split(',') {
            let Some((what, ms)) = item.rsplit_once('@') else { continue };
            let Ok(ms) = ms.parse::<u64>() else { continue };
            let what = what.to_string();
            slint::Timer::single_shot(std::time::Duration::from_millis(ms), move || {
                log::info!("test step: {what}");
                on(move |c| {
                    let Some(ui) = c.ui() else { return };
                    let s = ui.global::<State>();
                    match what.split_once(':') {
                        Some(("open", id)) => c.navigate(Page::Playlist(id.to_string()), true),
                        // The phone's layout on a computer, and a YouTube Music account without one.
                        Some(("state", "touch")) => s.set_touch(true),
                        Some(("state", "mini")) => actions::toggle_mini(c),
                        Some(("state", "settings-section")) => s.set_settings_list(false),
                        // The card of the heart under the pointer (after hover:), as a right click.
                        Some(("state", "heart-card")) => hearts::open_hot(&ui),
                        Some(("state", "keys")) => ui.global::<slint_ui::Games>().set_keys_open(true),
                        Some(("state", "puzzle")) => ui.global::<slint_ui::Games>().invoke_puzzle_start(3),
                        Some(("state", "first-notes")) => ui.global::<slint_ui::Games>().invoke_tune_start(),
                        Some(("state", "sort")) => s.invoke_sort_menu(700.0, 330.0),
                        Some(("state", "yt-signing-in")) => s.set_yt_signing_in(true),
                        Some(("state", "yt-signed-in")) => {
                            s.set_yt_signing_in(false);
                            s.set_yt_signed_in(true);
                            s.set_yt_name(ss("AG"));
                        }
                        // jam:start, jam:join, jam:listen:<on|off>, jam:open (joining: the code
                        // the host wrote to LIQUIFY_TEST_JAM_OUT).
                        Some(("jam", what)) => {
                            let j = ui.global::<slint_ui::Jam>();
                            match what {
                                "start" => j.invoke_start(),
                                "join" => j.invoke_join(ss(std::env::var("LIQUIFY_TEST_JAM_CODE").ok().and_then(|f| std::fs::read_to_string(f).ok()).unwrap_or_default())),
                                "listen:on" => j.invoke_listen(true),
                                "listen:off" => j.invoke_listen(false),
                                "leave" => j.invoke_leave(),
                                "open" => j.invoke_show(),
                                "people" | "invite" | "main" => j.set_view(ss(if what == "main" { "" } else { what })),
                                "allow" => j.invoke_allow(true, true),
                                "add" => {
                                    if let Some(t) = c.rows("search:tracks").and_then(|(r, _)| r.first().cloned()) {
                                        log::info!("jam add: {} “{}”", jam::add(c, &t), t.title);
                                    }
                                }
                                w => j.invoke_ask(ss(w)),
                            }
                        }
                        // A theme by its id, as a click in the picker (or at once: theme-now).
                        Some(("visual", n)) => {
                            let now = ui.global::<slint_ui::Visual>().get_kind();
                            visuals::turn(c, n.parse().unwrap_or(0) - now);
                        }
                        Some((how @ ("theme" | "theme-now"), id)) => {
                            let all = ui.global::<slint_ui::Looks>().get_all();
                            let i = all.iter().position(|l| l.id == id).unwrap_or(0);
                            themes::pick(c, i, 640.0, 400.0);
                            if how == "theme-now" {
                                s.set_veil_on(false);
                            }
                        }
                        Some(("appearance", v)) => s.invoke_set_appearance((v == "light") as i32),
                        // A row's menu: menu:<list>:<row>:<x>:<y>.
                        Some(("menu", at)) => {
                            let p: Vec<&str> = at.split(':').collect();
                            if let [list, row, x, y] = p[..] {
                                let row = row.parse().unwrap_or(0);
                                s.set_sel_list(ss(list));
                                s.set_sel_index(row);
                                s.invoke_row_menu(ss(list), row, x.parse().unwrap_or(0.0), y.parse().unwrap_or(0.0));
                            }
                        }
                        Some(("find", q)) => {
                            s.set_find(ss(q));
                            c.set_find(q);
                        }
                        Some(("expand", panel)) => {
                            s.set_np_panel(ss(panel));
                            s.set_np_expanded(true);
                        }
                        Some(("m3u", file)) => actions::import_playlists(c, Some(vec![file.to_string()])),
                        Some(("queue-move", p)) => {
                            if let Some((a, b)) = p.split_once(':') {
                                s.invoke_queue_move(a.parse().unwrap_or(0), b.parse().unwrap_or(0));
                            }
                        }
                        Some(("seek", ms)) => actions::seek_to(c, ms.parse().unwrap_or(0)),
                        Some(("toggle-setting", t)) => {
                            if let Some((name, v)) = t.split_once(':') {
                                s.invoke_set_toggle(ss(name), v == "on");
                            }
                        }
                        Some(("link", uri)) => actions::sys(c, crate::system::SysCmd::OpenUri(uri.replace("%3A", ":"))),
                        Some(("card", id)) => pages::play_card(c, Card { kind: CardKind::Playlist, id: id.into(), uri: format!("spotify:playlist:{id}"), title: String::new(), subtitle: String::new(), art: Art::None }),
                        Some(("page", p)) => {
                            let (page, section) = p.split_once(':').unwrap_or((p, ""));
                            match page {
                                "settings" if !section.is_empty() => s.set_settings_section(ss(section)),
                                "local" if !section.is_empty() => s.set_local_tab(ss(section)),
                                _ => {}
                            }
                            let pg = match page {
                                "search" => Page::Search,
                                "library" => Page::Library,
                                "local" => Page::Local,
                                "settings" => Page::Settings,
                                "liked" => Page::Liked(liked::Shelf::parse(section)),
                                "wrapped" => Page::Wrapped,
                                "games" => Page::Games,
                                "downloads" => Page::Downloads,
                                _ => Page::Home,
                            };
                            c.navigate(pg, true);
                        }
                        Some(("localalbum", a)) => {
                            if let Some((artist, album)) = a.split_once('/') {
                                c.navigate(Page::LocalAlbum(format!("{artist}\u{1f}{album}")), true);
                            }
                        }
                        Some(("click", at)) | Some(("press", at)) | Some(("release", at)) | Some(("move", at)) => {
                            use slint::platform::{PointerEventButton, WindowEvent};
                            let Some((x, y)) = at.split_once(':').and_then(|(x, y)| Some((x.parse::<f32>().ok()?, y.parse::<f32>().ok()?))) else { return };
                            let position = slint::LogicalPosition::new(x, y);
                            let w = ui.window();
                            w.dispatch_event(WindowEvent::PointerMoved { position });
                            let kind = what.split(':').next().unwrap_or("");
                            if kind == "click" || kind == "press" {
                                w.dispatch_event(WindowEvent::PointerPressed { position, button: PointerEventButton::Left });
                            }
                            if kind == "click" || kind == "release" {
                                w.dispatch_event(WindowEvent::PointerReleased { position, button: PointerEventButton::Left });
                            }
                        }
                        Some(("drag", spec)) | Some(("path", spec)) => {
                            // x1:y1:x2:y2:ms — eased; drag presses at the start
                            // and releases at the end, path only moves.
                            let n: Vec<f32> = spec.split(':').filter_map(|v| v.parse().ok()).collect();
                            if n.len() == 5 {
                                test_pointer_path(what.starts_with("drag"), [n[0], n[1], n[2], n[3]], n[4] as u64);
                            }
                        }
                        Some(("wheel", spec)) => {
                            let n: Vec<f32> = spec.split(':').filter_map(|v| v.parse().ok()).collect();
                            if n.len() == 3 {
                                ui.window().dispatch_event(slint::platform::WindowEvent::PointerScrolled { position: slint::LogicalPosition::new(n[0], n[1]), delta_x: 0.0, delta_y: n[2] });
                            }
                        }
                        Some(("hover", at)) => {
                            if let Some((x, y)) = at.split_once(':').and_then(|(x, y)| Some((x.parse::<f32>().ok()?, y.parse::<f32>().ok()?))) {
                                ui.window().dispatch_event(slint::platform::WindowEvent::PointerMoved { position: slint::LogicalPosition::new(x, y) });
                            }
                        }
                        Some(("toast", text)) => c.toast(text, false),
                        Some(("key", name)) => {
                            use slint::platform::{Key, WindowEvent};
                            let text: slint::SharedString = match name {
                                "up" => Key::UpArrow.into(),
                                "down" => Key::DownArrow.into(),
                                "left" => Key::LeftArrow.into(),
                                "right" => Key::RightArrow.into(),
                                "ctrl" => Key::Control.into(),
                                "esc" => Key::Escape.into(),
                                t => t.into(),
                            };
                            // (Not from in here: the key's handler needs `c` itself.)
                            let hold = name == "ctrl";
                            slint::Timer::single_shot(std::time::Duration::ZERO, move || {
                                ui.window().dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
                                if !hold {
                                    ui.window().dispatch_event(WindowEvent::KeyReleased { text });
                                }
                            });
                        }
                        Some(("snap", path)) => {
                            if let Ok(shot) = ui.window().take_snapshot() {
                                let r = image::RgbaImage::from_raw(shot.width(), shot.height(), shot.as_bytes().to_vec()).map(|img| img.save(path));
                                log::info!("test snapshot {path}: {:?}", r.map(|r| r.is_ok()));
                            }
                        }
                        _ => match what.as_str() {
                            "play" => s.invoke_detail_play(),
                            "shuffleplay" => s.invoke_detail_shuffle(),
                            "smartplay" => s.invoke_detail_smart(),
                            "shuffle" => s.invoke_toggle_shuffle(),
                            "repeat" => s.invoke_cycle_repeat(),
                            "next" => s.invoke_next(),
                            "new-playlist" => s.invoke_new_playlist(),
                            "login" => s.invoke_login(),
                            "recheck" => s.invoke_recheck_plan(),
                            "logout" => s.invoke_logout(),
                            "prev" => s.invoke_prev(),
                            // The player bar's play/pause button.
                            "toggle" => s.invoke_toggle_play(),
                            // What the window's focus or pointer does (see install_input_hook).
                            "prewarm" => {
                                let player = c.svc.player.clone();
                                c.svc.rt.spawn(async move { player.prewarm().await });
                            }
                            "expand" => s.set_np_expanded(true),
                            "collapse" => s.set_np_expanded(false),
                            // Settings → Account → Set up your phone → Show code.
                            "pair" => s.invoke_pair_phone(),
                            // The loading state of a song on its way (spinners).
                            "busy" => {
                                s.set_np_active(true);
                                s.set_np_buffering(true);
                            }
                            "export" => s.invoke_detail_export(),
                            "quit" => actions::quit(),
                            _ => {}
                        },
                    }
                })
            });
        }
    }
    // LIQUIFY_TEST_PLAYAT=<list>#<row>@<ms>[,<row>@<ms>…]: play rows of a list
    // already on screen (a double-click on the row; no navigation).
    if let Some((list, plan)) = var("LIQUIFY_TEST_PLAYAT").and_then(|v| v.split_once('#').map(|(l, p)| (l.to_string(), p.to_string()))) {
        let list: &'static str = Box::leak(list.into_boxed_str());
        for item in plan.split(',') {
            if let Some((row, ms)) = item.split_once('@')
                && let (Ok(row), Ok(ms)) = (row.parse::<usize>(), ms.parse::<u64>())
            {
                slint::Timer::single_shot(std::time::Duration::from_millis(ms), move || on(move |c| actions::play_row(c, list, row)));
            }
        }
    }
    // LIQUIFY_TEST_SCROLL=<delay ms>,<steps>,<interval ms>,<dy px>[,<shot every n>,<dir>]:
    // wheel events at the window's centre, as a mouse wheel sends them,
    // optionally saving a snapshot every n steps (scroll artefacts).
    if let Some(spec) = var("LIQUIFY_TEST_SCROLL") {
        let p: Vec<String> = spec.split(',').map(str::to_string).collect();
        let num = |i: usize, d: f32| p.get(i).and_then(|v| v.parse::<f32>().ok()).unwrap_or(d);
        let (delay, steps, every, dy) = (num(0, 2500.0) as u64, num(1, 40.0) as u32, num(2, 16.0) as u64, num(3, -40.0));
        let shot_every = num(4, 0.0) as u32;
        let dir = p.get(5).cloned();
        slint::Timer::single_shot(std::time::Duration::from_millis(delay), move || test_scroll(0, steps, every, dy, shot_every, dir.clone()));
    }
    if var("LIQUIFY_TEST_EXPAND").is_some() {
        // After any navigation the other hooks make (navigating closes it).
        slint::Timer::single_shot(std::time::Duration::from_millis(1500), move || {
            on(move |c| {
                let panel = std::env::var("LIQUIFY_TEST_PANEL").unwrap_or_default();
                if !panel.is_empty() {
                    actions::set_panel(c, &panel);
                } else if let Some(ui) = c.ui() {
                    ui.global::<State>().set_np_expanded(true);
                }
            })
        });
    }
    if let Some(cycles) = var("LIQUIFY_TEST_ANIMATE").and_then(|v| v.parse::<u32>().ok()) {
        animate_step(0, cycles * 7);
    }
    // LIQUIFY_TEST_NAVLOOP=<n>: Home and Local Music alternately, n times,
    // 700 ms apart, then quit (profiling page switches).
    if let Some(n) = var("LIQUIFY_TEST_NAVLOOP").and_then(|v| v.parse::<u32>().ok()) {
        fn nav(i: u32, n: u32) {
            slint::Timer::single_shot(std::time::Duration::from_millis(700), move || {
                on(move |c| {
                    if i >= n {
                        let _ = slint::quit_event_loop();
                        return;
                    }
                    c.navigate(if i % 2 == 0 { Page::Home } else { Page::Local }, true);
                    nav(i + 1, n);
                })
            });
        }
        nav(0, n);
    }
    // LIQUIFY_TEST_HIDE=<ms>: close the window to the tray then, as the
    // close button does with close-to-tray on (measuring the tray state).
    if let Some(ms) = var("LIQUIFY_TEST_HIDE").and_then(|v| v.parse::<u64>().ok()) {
        slint::Timer::single_shot(std::time::Duration::from_millis(ms), || {
            on(|c| {
                if let Some(ui) = c.ui() {
                    let _ = ui.window().hide();
                    log::info!("test hide");
                }
            })
        });
    }
    // LIQUIFY_TEST_TRIM=<ms>: hand freed heap back to the OS then (measuring).
    if let Some(ms) = var("LIQUIFY_TEST_TRIM").and_then(|v| v.parse::<u64>().ok()) {
        slint::Timer::single_shot(std::time::Duration::from_millis(ms), || {
            let r = trim_heap();
            log::info!("test trim: {r}");
        });
    }
    // LIQUIFY_TEST_AVATAR=<image file>: signed in as "Test Listener" with
    // that profile picture (the sidebar chip and Settings → Account).
    if let Some(path) = var("LIQUIFY_TEST_AVATAR") {
        on(move |c| {
            let Some(ui) = c.ui() else { return };
            let s = ui.global::<State>();
            if let Ok(img) = slint::Image::load_from_path(std::path::Path::new(&path)) {
                s.set_user_avatar(img);
                s.set_has_user_avatar(true);
            }
            s.set_user_name(ss("Test Listener"));
            s.set_plan(ss("Premium"));
            s.set_logged_in(true);
        });
    }
    if let Some(path) = var("LIQUIFY_TEST_SNAPSHOT") {
        let ms = var("LIQUIFY_TEST_SNAPSHOT_MS").and_then(|v| v.parse().ok()).unwrap_or(3000);
        let quit = var("LIQUIFY_TEST_QUIT").is_some();
        slint::Timer::single_shot(std::time::Duration::from_millis(ms), move || {
            on(move |c| {
                let Some(ui) = c.ui() else { return };
                match ui.window().take_snapshot() {
                    Ok(shot) => {
                        let saved = image::RgbaImage::from_raw(shot.width(), shot.height(), shot.as_bytes().to_vec()).map(|img| img.save(&path));
                        log::info!("test snapshot {path}: {:?}", saved.map(|r| r.is_ok()));
                    }
                    Err(e) => log::warn!("test snapshot failed: {e}"),
                }
                if quit {
                    let _ = slint::quit_event_loop();
                }
            })
        });
    }
}

/// A pointer moving from one point to another over `ms` (ease in-out, one
/// step per 16 ms), pressed on the way when `press` (a drag).
fn test_pointer_path(press: bool, p: [f32; 4], ms: u64) {
    use slint::platform::{PointerEventButton, WindowEvent};
    let steps = (ms / 16).max(1) as u32;
    fn step(i: u32, steps: u32, press: bool, p: [f32; 4]) {
        on(move |c| {
            let Some(ui) = c.ui() else { return };
            let w = ui.window();
            let t = i as f32 / steps as f32;
            let e = if t < 0.5 { 4.0 * t * t * t } else { 1.0 - (-2.0 * t + 2.0).powi(3) / 2.0 };
            let position = slint::LogicalPosition::new(p[0] + (p[2] - p[0]) * e, p[1] + (p[3] - p[1]) * e);
            w.dispatch_event(WindowEvent::PointerMoved { position });
            if i == 0 && press {
                w.dispatch_event(WindowEvent::PointerPressed { position, button: PointerEventButton::Left });
            }
            if i >= steps {
                if press {
                    w.dispatch_event(WindowEvent::PointerReleased { position, button: PointerEventButton::Left });
                }
                return;
            }
            slint::Timer::single_shot(std::time::Duration::from_millis(16), move || step(i + 1, steps, press, p));
        });
    }
    step(0, steps, press, p);
}

fn test_drag(step: u32, c4: Vec<f32>, shot: Option<String>) {
    use slint::platform::{PointerEventButton, WindowEvent};
    on(move |c| {
        let Some(ui) = c.ui() else { return };
        let w = ui.window();
        let t = step as f32 / 12.0;
        let pos = slint::LogicalPosition::new(c4[0] + (c4[2] - c4[0]) * t, c4[1] + (c4[3] - c4[1]) * t);
        match step {
            0 => {
                w.dispatch_event(WindowEvent::PointerMoved { position: pos });
                w.dispatch_event(WindowEvent::PointerPressed { position: pos, button: PointerEventButton::Left });
            }
            1..=12 => w.dispatch_event(WindowEvent::PointerMoved { position: pos }),
            _ => {
                if let Some(path) = shot.as_ref()
                    && let Ok(s) = w.take_snapshot()
                    && let Some(img) = image::RgbaImage::from_raw(s.width(), s.height(), s.as_bytes().to_vec())
                {
                    let _ = img.save(path);
                }
                w.dispatch_event(WindowEvent::PointerReleased { position: pos, button: PointerEventButton::Left });
                return;
            }
        }
        let shot = shot.clone();
        let c4 = c4.clone();
        slint::Timer::single_shot(std::time::Duration::from_millis(30), move || test_drag(step + 1, c4, shot));
    });
}

fn test_scroll(step: u32, steps: u32, every: u64, dy: f32, shot_every: u32, dir: Option<String>) {
    on(move |c| {
        let Some(ui) = c.ui() else { return };
        let w = ui.window();
        let size = w.size().to_logical(w.scale_factor());
        let fy = std::env::var("LIQUIFY_TEST_SCROLL_Y").ok().and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.5);
        let pos = slint::LogicalPosition::new(size.width * 0.55, size.height * fy);
        if step == 0 {
            w.dispatch_event(slint::platform::WindowEvent::PointerMoved { position: pos });
        }
        if step >= steps {
            if std::env::var_os("LIQUIFY_TEST_QUIT").is_some() {
                slint::Timer::single_shot(std::time::Duration::from_millis(600), || {
                    let _ = slint::quit_event_loop();
                });
            }
            return;
        }
        w.dispatch_event(slint::platform::WindowEvent::PointerScrolled { position: pos, delta_x: 0.0, delta_y: dy });
        if shot_every > 0
            && step % shot_every == 0
            && let Some(d) = dir.as_ref()
            && let Ok(shot) = w.take_snapshot()
            && let Some(img) = image::RgbaImage::from_raw(shot.width(), shot.height(), shot.as_bytes().to_vec())
        {
            let _ = img.save(format!("{d}/scroll-{step:03}.png"));
        }
        let dir = dir.clone();
        slint::Timer::single_shot(std::time::Duration::from_millis(every), move || test_scroll(step + 1, steps, every, dy, shot_every, dir));
    });
}

/// LIQUIFY_TEST_ANIMATE=<cycles>: glass-heavy transitions one after another
/// (the sidebar lens and pages, the Now Playing sheet and its panel), for
/// frame timing with LIQUIFY_FRAME_STATS=1; quits after the last.
fn animate_step(step: u32, total: u32) {
    slint::Timer::single_shot(std::time::Duration::from_millis(1100), move || {
        on(move |c| {
            if step >= total {
                let _ = slint::quit_event_loop();
                return;
            }
            let Some(ui) = c.ui() else { return };
            let s = ui.global::<State>();
            log::info!("animate step {step}");
            match step % 7 {
                0 => c.navigate(Page::Search, true),
                1 => c.navigate(Page::Local, true),
                2 => c.navigate(Page::Settings, true),
                3 => s.set_np_expanded(true),
                4 => s.set_np_panel(ss("queue")),
                5 => {
                    s.set_np_panel(ss(""));
                    s.set_np_expanded(false);
                }
                _ => c.navigate(Page::Home, true),
            }
            animate_step(step + 1, total);
        })
    });
}

/// LIQUIFY_TEST_PLAY: wait for the playlist's rows, then play `row`.
fn test_play_row(list: &'static str, row: usize, tries: u32) {
    slint::Timer::single_shot(std::time::Duration::from_millis(500), move || {
        on(move |c| {
            let ready = c.rows(list).is_some_and(|(r, _)| r.len() > row);
            if ready {
                actions::play_row(c, list, row);
                // Testing: open a Now Playing panel once playback has started.
                if let Ok(panel) = std::env::var("LIQUIFY_TEST_PANEL")
                    && std::env::var_os("LIQUIFY_TEST_EXPAND").is_none()
                {
                    slint::Timer::single_shot(std::time::Duration::from_secs(15), move || on(move |c| actions::set_panel(c, &panel)));
                }
            } else if tries < 60 {
                test_play_row(list, row, tries + 1);
            }
        })
    });
}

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

/// The time here and now (through libc: no time zone crate needed).
fn local_tm() -> libc::tm {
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

const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

/// `2026-12-17` as "17 Dec".
pub(crate) fn day_text(date: &str) -> String {
    let mut p = date.split('-').skip(1).filter_map(|x| x.parse::<usize>().ok());
    match (p.next(), p.next()) {
        (Some(m @ 1..=12), Some(d)) => format!("{d} {}", &MONTHS[m - 1][..3]),
        _ => date.to_string(),
    }
}

/// "Thursday, 19 November" in the local time zone.
pub(crate) fn date_text() -> String {
    let tm = local_tm();
    const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
    format!("{}, {} {}", DAYS[tm.tm_wday.clamp(0, 6) as usize], tm.tm_mday, MONTHS[tm.tm_mon.clamp(0, 11) as usize])
}

/// (month 1-12, day, hour) here and now.
fn local_time() -> (u32, u32, u32) {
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

pub fn shutdown() {
    CTX.with(|c| *c.borrow_mut() = None);
}

pub(crate) fn icons(ui: &AppWindow) -> Icons<'_> {
    ui.global::<Icons>()
}

pub(crate) fn menu_entry(id: &str, label: &str, icon: slint::Image, danger: bool) -> MenuEntry {
    MenuEntry { id: ss(id), label: ss(label), icon, danger, checked: false }
}

pub(crate) fn menu_choice(id: &str, label: &str, icon: slint::Image, checked: bool) -> MenuEntry {
    MenuEntry { id: ss(id), label: ss(label), icon, danger: false, checked }
}

/// The window's input hook (see interaction.rs): follows the pointer for
/// the glass's specular light, and closes an open menu on a press outside
/// it while letting that press go on to what's beneath.
#[cfg(not(target_os = "android"))]
fn install_input_hook(ui: &AppWindow) {
    use slint::winit_030::winit::event::{ElementState, WindowEvent};
    use slint::winit_030::{EventResult, WinitWindowAccessor};
    let weak = ui.as_weak();
    let mut cursor = (f32::NAN, f32::NAN);
    let mut shown = (f32::NAN, f32::NAN);
    // Someone is at Liquify: Spotify's player starts ahead of the first
    // song, or one stopped while idle gets ready to play on (asked at most
    // every 5 s; the player decides).
    let mut asked: Option<std::time::Instant> = None;
    // `sure`: the window got the focus or a click (someone is certainly there; a pointer
    // only passing over it isn't, and an unused pre-warm holds those back for a while).
    let mut prewarm = move |sure: bool| {
        if asked.is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(5)) {
            return;
        }
        asked = Some(std::time::Instant::now());
        if let Some((rt, player)) = with(|c| (c.svc.rt.clone(), c.svc.player.clone())) {
            rt.spawn(async move { player.prewarm_if(sure).await });
        }
    };
    ui.window().on_winit_window_event(move |window, event| {
        let Some(ui) = weak.upgrade() else { return EventResult::Propagate };
        let s = ui.global::<State>();
        match event {
            WindowEvent::Focused(true) | WindowEvent::MouseInput { state: ElementState::Pressed, .. } => prewarm(true),
            WindowEvent::CursorMoved { .. } => prewarm(false),
            _ => {}
        }
        if matches!(event, WindowEvent::Focused(true) | WindowEvent::MouseInput { .. } | WindowEvent::CursorMoved { .. } | WindowEvent::KeyboardInput { .. } | WindowEvent::MouseWheel { .. }) {
            wake_snow(&s);
        }
        if let WindowEvent::Resized(size) = event {
            // A mini player switch waiting for this size (actions::toggle_mini).
            let scale = window.scale_factor().max(0.1);
            let (w, h) = (size.width as f32 / scale, size.height as f32 / scale);
            on(move |c| actions::mini_resized(c, w, h));
            // The system's own word: Slint's copy is brought up to date only after this hook,
            // so read here it still said "maximized" just after a restore (square corners).
            #[cfg(not(target_os = "android"))]
            {
                use slint::winit_030::WinitWindowAccessor;
                let maximized = window.with_winit_window(|w| w.is_maximized()).unwrap_or(false);
                if s.get_maximized() != maximized {
                    s.set_maximized(maximized);
                }
                #[cfg(target_os = "linux")]
                window.with_winit_window(|w| frame(w, s.get_mini_mode(), s.get_translucent()));
            }
        }
        match event {
            WindowEvent::CursorMoved { position, .. } => {
                let scale = window.scale_factor().max(0.1);
                cursor = (position.x as f32 / scale, position.y as f32 / scale);
                if !s.get_pointer_in() {
                    s.set_pointer_in(true);
                }
                let step = interaction::POINTER_STEP;
                if shown.0.is_nan() || (cursor.0 - shown.0).abs() >= step || (cursor.1 - shown.1).abs() >= step {
                    shown = cursor;
                    s.set_pointer_x(cursor.0);
                    s.set_pointer_y(cursor.1);
                }
            }
            WindowEvent::CursorLeft { .. } => s.set_pointer_in(false),
            WindowEvent::MouseInput { state: ElementState::Pressed, .. } if s.get_menu_open() => {
                let menu = open_menu_rect(&s);
                if cursor.0.is_nan() || interaction::press_dismisses_menu(menu, cursor.0, cursor.1) {
                    s.set_menu_open(false);
                }
            }
            WindowEvent::Focused(false) if s.get_menu_open() => s.set_menu_open(false),
            // A right click on a heart: its card. (The rows beneath have a menu of their own,
            // and the heart's own touch area takes only the left button.)
            WindowEvent::MouseInput { state: ElementState::Pressed, button: slint::winit_030::winit::event::MouseButton::Right, .. } if ui.global::<UiHearts>().get_hot() => {
                hearts::open_hot(&ui);
                return EventResult::PreventDefault;
            }
            WindowEvent::MouseInput { state: ElementState::Pressed, .. } if ui.global::<UiHearts>().get_card_open() => close_card(&ui, cursor.0, cursor.1),
            WindowEvent::MouseWheel { .. } => {
                ui.global::<UiHearts>().set_tip_shown(false);
                ui.global::<UiHearts>().set_card_open(false);
            }
            _ => {}
        }
        // Slint handles every event as usual: nothing here swallows input.
        EventResult::Propagate
    });
}

/// Android: touches come through the vendored Android backend's pointer hook, which sees
/// each one before a control does. A touch screen gets the touch motion (Motion.touch:
/// drags track the finger, highlights stay at rest), and a press outside an open menu
/// closes it, as a click does on the desktop.
#[cfg(target_os = "android")]
fn install_input_hook(ui: &AppWindow) {
    use i_slint_backend_android_activity::PointerPhase;
    ui.global::<State>().set_touch(true);
    let weak = ui.as_weak();
    i_slint_backend_android_activity::set_pointer_hook(move |p, phase| {
        let Some(ui) = weak.upgrade() else { return };
        let s = ui.global::<State>();
        wake_snow(&s);
        // A finger on Liquify: Spotify's player gets ready if it was stopped while idle,
        // so the song about to be picked doesn't wait for it (it did, seconds to half a
        // minute, when only Liquify's start warmed it).
        if phase == PointerPhase::Down {
            prewarm_now();
        }
        // (A phone's sheets lie on a ground of their own, which takes the press.)
        if s.get_phone() {
            return;
        }
        if phase == PointerPhase::Down && ui.global::<UiHearts>().get_card_open() {
            close_card(&ui, p.x, p.y);
        }
        if phase == PointerPhase::Down && s.get_menu_open() {
            let menu = open_menu_rect(&s);
            if interaction::press_dismisses_menu(menu, p.x, p.y) {
                s.set_menu_open(false);
            }
        }
    });
}

/// Android: Liquify left the screen. A text field that kept the focus (Search) would bring
/// the keyboard back up by itself on return, over the player bar; the focus goes back to
/// the window instead.
#[cfg(target_os = "android")]
pub(crate) fn release_text_focus() {
    with_ctx(|c| {
        if let Some(ui) = c.ui() {
            ui.invoke_focus_root();
        }
    });
}

thread_local! {
    /// Settles the snow 20 s after the last touch or pointer move (see `wake_snow`).
    static SNOW_SLEEP: slint::Timer = slint::Timer::default();
    static SNOW_WOKEN: std::cell::Cell<Option<std::time::Instant>> = const { std::cell::Cell::new(None) };
}

/// Someone touched or pointed at Liquify: the snow falls (again), for 20 s from now.
fn wake_snow(s: &State) {
    if !s.get_snow_awake() {
        s.set_snow_awake(true);
    }
    // The timer restarts at most once a second (a drag sends many events).
    let now = std::time::Instant::now();
    if SNOW_WOKEN.with(|w| w.get().is_some_and(|t| now.duration_since(t) < std::time::Duration::from_secs(1))) {
        return;
    }
    SNOW_WOKEN.with(|w| w.set(Some(now)));
    SNOW_SLEEP.with(|t| {
        t.start(slint::TimerMode::SingleShot, std::time::Duration::from_secs(20), || {
            on(|c| {
                if let Some(ui) = c.ui() {
                    ui.global::<State>().set_snow_awake(false);
                }
            })
        })
    });
}

/// The person is at Liquify (Android: back in it, or a finger on it): Spotify's player
/// starts ahead of play if it was stopped (asked at most every 5 s; the player decides).
#[cfg(target_os = "android")]
pub(crate) fn prewarm_now() {
    use std::sync::atomic::{AtomicU64, Ordering};
    static ASKED: AtomicU64 = AtomicU64::new(0);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    if now.saturating_sub(ASKED.load(Ordering::Relaxed)) < 5 {
        return;
    }
    ASKED.store(now, Ordering::Relaxed);
    if let Some((rt, player)) = with(|c| (c.svc.rt.clone(), c.svc.player.clone())) {
        rt.spawn(async move { player.prewarm_if(true).await });
    }
}

/// Android: the phone's dark theme (its night mode, read at start by `android_main`).
#[cfg(target_os = "android")]
fn watch_system_preferences() {
    let dark = crate::android::night_mode();
    on(move |c| {
        if let Some(d) = dark {
            c.system_dark = d;
        }
        actions::apply_appearance(c);
    });
}

/// Windows' light/dark and "animation effects" settings: now, and when Windows says one
/// changed (windows_shell.rs).
#[cfg(windows)]
fn watch_system_preferences() {
    follow_windows_preferences();
}
#[cfg(windows)]
pub fn follow_windows_preferences() {
    on(|c| {
        (c.system_dark, c.system_reduce_motion) = crate::system::windows_shell::preferences();
        actions::apply_appearance(c);
    });
}

/// Follows the desktop's light/dark preference and its "no animations"
/// setting through the XDG settings portal, at start and as they change.
#[cfg(target_os = "linux")]
fn watch_system_preferences() {
    let Some(rt) = with(|c| c.svc.rt.clone()) else { return };
    rt.spawn(async move {
        use futures_util::StreamExt;
        let Ok(conn) = zbus::Connection::session().await else { return };
        let Ok(proxy) = zbus::Proxy::new(&conn, "org.freedesktop.portal.Desktop", "/org/freedesktop/portal/desktop", "org.freedesktop.portal.Settings").await else { return };
        let read = |ns: &'static str, key: &'static str| {
            let proxy = proxy.clone();
            async move {
                let v: zbus::zvariant::OwnedValue = proxy.call("ReadOne", &(ns, key)).await.ok()?;
                Some(v)
            }
        };
        let dark = read("org.freedesktop.appearance", "color-scheme").await.and_then(|v| u32::try_from(&v).ok()).map(|v| v != 2);
        // KDE's portal may hand the factor over as a number or as text.
        let factor = |v: &zbus::zvariant::OwnedValue| -> Option<f64> {
            f64::try_from(v).ok().or_else(|| String::try_from(v.try_clone().ok()?).ok()?.trim().parse().ok())
        };
        let reduce = match read("org.kde.kdeglobals.KDE", "AnimationDurationFactor").await.as_ref().and_then(factor) {
            Some(f) => Some(f <= 0.0),
            None => std::fs::read_to_string(dirs::config_dir().unwrap_or_default().join("kdeglobals")).ok().map(|t| interaction::kde_animations_off(&t)),
        };
        let apply = move |dark: Option<bool>, reduce: Option<bool>| {
            let _ = slint::invoke_from_event_loop(move || {
                on(move |c| {
                    if let Some(d) = dark {
                        c.system_dark = d;
                    }
                    if let Some(r) = reduce {
                        c.system_reduce_motion = r;
                    }
                    actions::apply_appearance(c);
                })
            });
        };
        apply(dark, reduce);
        let Ok(mut changes) = proxy.receive_signal("SettingChanged").await else { return };
        while let Some(msg) = changes.next().await {
            let Ok((ns, key, value)) = msg.body().deserialize::<(String, String, zbus::zvariant::OwnedValue)>() else { continue };
            match (ns.as_str(), key.as_str()) {
                ("org.freedesktop.appearance", "color-scheme") => apply(u32::try_from(&value).ok().map(|v| v != 2), None),
                ("org.kde.kdeglobals.KDE", "AnimationDurationFactor") => apply(None, factor(&value).map(|f| f <= 0.0)),
                _ => {}
            }
        }
    });
}

/// Lyrics mostly written right to left (their lines' first letters are Arabic or Hebrew).
pub(crate) fn lyrics_rtl(lines: &[crate::core::lyrics::Line]) -> bool {
    let rtl = |t: &str| t.chars().find(|c| c.is_alphabetic()).is_some_and(|c| matches!(c as u32, 0x0590..=0x08FF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFF));
    let (r, all) = lines.iter().filter(|l| l.text.chars().any(char::is_alphabetic)).fold((0, 0), |(r, n), l| (r + rtl(&l.text) as usize, n + 1));
    all > 0 && r * 2 > all
}

pub(crate) fn lyric_lines(lines: &[crate::core::lyrics::Line]) -> ModelRc<LyricLine> {
    ModelRc::new(VecModel::from(lines.iter().map(|l| LyricLine { text: ss(&l.text), ms: l.ms.min(i32::MAX as u64) as i32 }).collect::<Vec<_>>()))
}

pub(crate) fn sections(v: Vec<UiSection>) -> ModelRc<UiSection> {
    ModelRc::new(VecModel::from(v))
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

#[cfg(test)]
mod lyrics_tests {
    #[test]
    fn right_to_left_lyrics_are_told_apart() {
        use crate::core::lyrics::Line;
        let l = |t: &str| Line { ms: 0, text: t.into() };
        assert!(super::lyrics_rtl(&[l("بتذكر آخر مرة"), l(""), l("Yeah"), l("كيفك إنت")]));
        assert!(!super::lyrics_rtl(&[l("Yeah"), l("I've been tryna call"), l("שלום")]));
        assert!(!super::lyrics_rtl(&[]));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cover_at_hand_doesnt_wait_for_a_slow_line() {
        let next = |waiting: &[bool], running| next_cover(waiting.iter().copied(), running);
        assert_eq!(next(&[true, false, false], [0, 0]), Some(2), "the newest first");
        assert_eq!(next(&[true, false, false], [ART_PARALLEL, 0]), Some(0));
        assert_eq!(next(&[false, true], [0, ART_PARALLEL]), Some(0));
        assert_eq!(next(&[false, true], [ART_PARALLEL, ART_PARALLEL]), None);
        assert_eq!(next(&[], [0, 0]), None);
    }

    #[test]
    fn a_long_list_keeps_only_covers_near_the_one_in_view() {
        let mut held = BTreeSet::new();
        for i in 0..3000 {
            for far in cover_kept(&mut held, i, 100) {
                assert!(i - far > 50, "a row in view kept its cover");
            }
            assert!(held.len() <= 101);
        }
        // A jump back to the top: only what's up there stays.
        for i in 0..60 {
            cover_kept(&mut held, i, 100);
        }
        assert!(held.iter().all(|i| *i <= 110), "{held:?}");
        // A short list keeps all of them.
        let mut held = BTreeSet::new();
        assert!((0..100).all(|i| cover_kept(&mut held, i, 100).is_empty()));
    }
}
