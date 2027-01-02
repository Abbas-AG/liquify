//! Settings and secrets persistence.
//!
//! Settings live in `~/.config/liquify/settings.json` (plain, non-secret).
//! Secrets (the Spotify refresh token) live in
//! `~/.config/liquify/secrets.json`, created with mode 0600 and never sent
//! to the frontend or written to logs.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// Tests never see (or change) the settings, library and caches of who runs them.
#[cfg(test)]
fn test_dir(name: &str) -> PathBuf {
    static DIR: std::sync::LazyLock<tempfile::TempDir> = std::sync::LazyLock::new(|| tempfile::tempdir().unwrap());
    DIR.path().join(name)
}

// On Android, everything lives in the app's private storage (`dirs` knows no folders
// there): files/config, files/data and the app's cache folder.
pub fn config_dir() -> PathBuf {
    #[cfg(target_os = "android")]
    return crate::android::files_dir().join("config");
    #[cfg(test)]
    return test_dir("config");
    #[cfg(not(any(test, target_os = "android")))]
    dirs::config_dir().unwrap_or_else(|| PathBuf::from(".")).join("liquify")
}
pub fn data_dir() -> PathBuf {
    #[cfg(target_os = "android")]
    return crate::android::files_dir().join("data");
    #[cfg(test)]
    return test_dir("data");
    #[cfg(not(any(test, target_os = "android")))]
    dirs::data_dir().unwrap_or_else(|| PathBuf::from(".")).join("liquify")
}
/// librespot's stored reusable credentials (shared by playback and browsing).
pub fn librespot_dir() -> PathBuf {
    data_dir().join("librespot")
}

/// The device id every librespot session presents (browsing and playback): one id,
/// kept with the credentials, for good, instead of librespot's default of a new random
/// one per session (as librespot's own player keeps one per device name).
pub fn librespot_device_id() -> String {
    static ID: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    ID.get_or_init(|| {
        let path = librespot_dir().join("device_id");
        if let Ok(id) = fs::read_to_string(&path) {
            let id = id.trim();
            if id.len() >= 16 && id.chars().all(|c| c.is_ascii_hexdigit()) {
                return id.to_string();
            }
        }
        let id: String = rand::random::<[u8; 20]>().iter().map(|b| format!("{b:02x}")).collect();
        let _ = fs::create_dir_all(librespot_dir());
        let _ = fs::write(&path, &id);
        id
    })
    .clone()
}

/// Whether Spotify refused a login's credentials (saved ones it no longer takes, such as
/// those issued under another client ID, or revoked): the account's token then signs in.
pub fn credentials_refused(e: &impl std::fmt::Display) -> bool {
    let e = e.to_string();
    e.contains("INVALID_CREDENTIALS") || e.contains("BadCredentials")
}
pub fn cache_dir() -> PathBuf {
    #[cfg(target_os = "android")]
    return crate::android::cache_dir();
    #[cfg(test)]
    return test_dir("cache");
    #[cfg(not(any(test, target_os = "android")))]
    dirs::cache_dir().unwrap_or_else(|| PathBuf::from(".")).join("liquify")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Spotify Connect device name shown in other Spotify apps.
    pub device_name: String,
    /// Spotify stream bitrate in kbps: 96, 160 or 320 (Ogg Vorbis).
    pub bitrate: u16,
    /// Every song at the same loudness (Spotify Premium's, and all Liquify plays itself).
    pub normalisation: bool,
    /// PipeWire node name for audio output ("" = system default).
    pub output_device: String,
    /// Spotify audio cache size in MB (0 = disabled).
    pub cache_size_mb: u32,
    /// Hide to tray instead of quitting when the window is closed.
    pub close_to_tray: bool,
    /// Folders scanned into the local library.
    pub music_dirs: Vec<String>,
    /// Destination for "import & organize".
    pub import_dir: String,
    /// Reopen the local output at the file's native sample rate.
    pub match_sample_rate: bool,
    /// The volume may go past 100 % (see playback/louder.rs).
    pub louder: bool,
    /// Last volume (0-100, 150 with `louder`) for the local engine.
    pub local_volume: u8,
    /// Last Spotify plan seen ("premium", "free", …; "" = unknown).
    pub last_tier: String,
    /// The person signed out (Liquify then doesn't sign in again by itself at start).
    pub signed_out: bool,
    /// Songs Spotify keeps from this country play from YouTube Music when Spotify has no
    /// other release of them and there's no copy in Local Music.
    pub youtube_fallback: bool,
    /// Everything plays from YouTube Music on Liquify's own engine, Spotify's songs too
    /// (found by name, artist and length): Spotify's player never starts for them.
    pub youtube_all: bool,
    /// The setting above went from off to on by default (0.2.1), once (see
    /// [`load_settings_at_start`]). Missing in a file = saved before that.
    #[serde(default)]
    pub youtube_all_moved: bool,
    /// Liquify's ad blocker in YouTube Music's player (player/ytm.js).
    pub youtube_adblock: bool,
    /// What Home and Search show: "spotify", "youtube" (YouTube Music) or "soundcloud"; "" = YouTube
    /// Music until Spotify is signed in.
    pub music_source: String,
    /// When librespot last failed to play for this (Premium) account (unix
    /// seconds, 0 = never): Spotify's web player plays for a few days.
    pub librespot_failed_at: u64,
    /// Desktop notification on track change while Liquify isn't focused.
    pub notifications: bool,
    /// Translucent window with KDE (KWin) background blur. Applied at startup.
    pub window_blur: bool,
    /// Stop Spotify's web player (its memory goes back to the system) after
    /// this many minutes without playback; play then starts it again where
    /// it was (0 = never).
    pub webplayer_idle_minutes: u32,
    /// The phone's idle time moved from 5 to 30 minutes once (see android.rs). Missing in a
    /// file = saved before that (as `phone_calm`): not what a new phone starts with.
    #[serde(default)]
    pub phone_idle_30: bool,
    /// Free plan: allow Spotify's own web player (a separate Chromium-based
    /// process) for Free playback. Off by default: Liquify then never starts a
    /// browser engine, and Free playback is handed to Spotify's own apps.
    pub free_web_player: bool,
    /// Pause playback when the system goes to sleep.
    pub pause_on_sleep: bool,
    /// The phone's graphics chip can't draw see-through glass at the screen's pace: found out
    /// once (android.rs), or chosen in Settings. None: not looked at yet.
    pub lite_glass: Option<bool>,
    /// Snow was turned off on phones once, with 0.8's calmer look (see android.rs).
    #[serde(default)]
    pub phone_calm: bool,
    /// Accessibility: no backdrop blur, more opaque glass (also lighter on the GPU).
    pub reduce_transparency: bool,
    /// Accessibility: no springs or slides; changes happen instantly.
    pub reduce_motion: bool,
    /// The light behind the window and the glass pulse with the music's bass.
    pub bass_visualizer: bool,
    /// Rolling Hills' picture that moves with the music (0: the song's cover), see ui/visuals.rs.
    pub visual: usize,
    /// The Frozen look: a winter-night backdrop, frost and snow on the glass, Christmas
    /// lights on Home.
    pub frozen_theme: bool,
    /// The setting above went from on to off by default (0.11), once (see
    /// `load_settings_at_start`). Missing in a file from before: false.
    #[serde(default)]
    pub frozen_moved: bool,
    /// The app's language (a code like "ar"). Empty: the system's.
    pub language: String,
    /// The theme, by its id in ui/looks.slint. Empty: Liquid Glass.
    pub theme: String,
    /// Snow falling behind the glass (with the Frozen look).
    pub snowfall: bool,
    /// The mini player's layout, by its id in ui/mini-layouts.slint. Empty: the classic one.
    pub mini_layout: String,
    /// Where new hearts go (core/likes.rs): "" the song's own account, "both" that and this
    /// device, "device" this device only.
    pub hearts_to: String,
    /// First Notes: the best score so far.
    pub tune_best: u32,
    /// Appearance: 0 dark (the default), 1 light, 2 follow the system.
    pub appearance: u8,
    /// What shuffle plays besides the list ([`crate::playback::Mix`]'s id; "": nothing).
    pub shuffle_mix: String,
    /// Music goes on after a list's last song, with YouTube Music's radio.
    pub keep_playing: bool,
    /// What lyrics are translated into ([`crate::core::lyrics::LANGUAGES`]; "": as they are).
    pub lyrics_language: String,
    /// Last window size (logical px).
    pub window_width: u32,
    pub window_height: u32,
    /// Recent searches, newest first (at most 8).
    pub recent_searches: Vec<String>,
    /// Free plan: block ads in Spotify's web player (ad requests are
    /// blocked; one that gets through is muted and run to its end).
    pub block_ads: bool,
    /// Bass boost, equaliser, stereo width and reverb (PipeWire filter chain), and slowed +
    /// reverb (in Liquify).
    pub effects: crate::playback::effects::EffectsSettings,
    /// Songs Liquify plays itself blend into each other (a DJ's crossfade) over
    /// `crossfade_seconds` (1–12).
    pub crossfade_on: bool,
    pub crossfade_seconds: u8,
    /// Discord shows what's playing ("Listening to …") while Discord runs (desktop).
    pub discord_status: bool,
    /// Look for a newer Liquify on GitHub (about once a day) and offer it.
    pub update_checks: bool,
    /// When that last happened (Unix seconds).
    pub update_checked_at: u64,
    /// The version last offered, and when: offered again after 3 days.
    pub update_offered: String,
    pub update_offered_at: u64,
}

impl Settings {
    /// The winter look shows (it belongs to Liquid Glass).
    pub fn winter(&self) -> bool {
        self.frozen_theme && self.theme.is_empty()
    }

    /// How long songs blend into each other, if they do.
    pub fn crossfade(&self) -> Option<std::time::Duration> {
        self.crossfade_on.then(|| std::time::Duration::from_secs(self.crossfade_seconds.clamp(1, 12) as u64))
    }
}

impl Default for Settings {
    fn default() -> Self {
        // The name Spotify Connect shows and the music folder: the phone's model and its
        // shared Music folder on Android.
        #[cfg(target_os = "android")]
        let (host, music_dirs) = (crate::android::device_name(), crate::android::music_dirs());
        #[cfg(target_os = "android")]
        let import_dir = music_dirs[0].clone();
        #[cfg(not(target_os = "android"))]
        let host = if cfg!(windows) {
            std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows".into())
        } else {
            fs::read_to_string("/etc/hostname").map(|s| s.trim().to_string()).unwrap_or_else(|_| "Linux".into())
        };
        #[cfg(not(target_os = "android"))]
        let music_dirs = vec![
            dirs::audio_dir().unwrap_or_else(|| dirs::home_dir().unwrap_or_default().join("Music")).to_string_lossy().into_owned(),
        ];
        // Imports land in the (first) music folder.
        #[cfg(not(target_os = "android"))]
        let import_dir = music_dirs[0].clone();
        Self {
            device_name: format!("Liquify ({host})"),
            bitrate: 320,
            normalisation: false,
            output_device: String::new(),
            cache_size_mb: 1024,
            close_to_tray: true,
            music_dirs,
            import_dir,
            // (Windows mixes everything at the device's own rate.)
            match_sample_rate: !cfg!(windows),
            louder: false,
            local_volume: 70,
            last_tier: String::new(),
            signed_out: false,
            youtube_fallback: true,
            youtube_all: true,
            youtube_all_moved: true,
            youtube_adblock: true,
            music_source: String::new(),
            librespot_failed_at: 0,
            notifications: true,
            window_blur: false,
            // A phone waits longer: Spotify's player boots in ~5 s there, and a song should
            // start in a few. Resting, its page uses no processor (Chromium freezes it).
            webplayer_idle_minutes: if cfg!(target_os = "android") { 30 } else { 5 },
            phone_idle_30: cfg!(target_os = "android"),
            free_web_player: false,
            pause_on_sleep: true,
            lite_glass: None,
            phone_calm: cfg!(target_os = "android"),
            reduce_transparency: false,
            reduce_motion: false,
            // It redraws the whole window with the beat: on a phone that is heat and
            // battery (measured ~45 % of a core and half the GPU), so it's asked for there.
            bass_visualizer: !cfg!(target_os = "android"),
            visual: 1,
            frozen_theme: false,
            frozen_moved: true,
            language: String::new(),
            theme: String::new(),
            // (It redraws the whole screen all the time: a phone's battery.)
            snowfall: !cfg!(target_os = "android"),
            mini_layout: String::new(),
            hearts_to: String::new(),
            tune_best: 0,
            appearance: 0,
            shuffle_mix: String::new(),
            keep_playing: true,
            lyrics_language: String::new(),
            window_width: 1280,
            window_height: 820,
            recent_searches: vec![],
            block_ads: true,
            effects: Default::default(),
            crossfade_on: false,
            crossfade_seconds: 6,
            discord_status: true,
            update_checks: true,
            update_checked_at: 0,
            update_offered: String::new(),
            update_offered_at: 0,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Secrets {
    /// OAuth refresh token for the Web API (library, search, metadata).
    pub refresh_token: Option<String>,
}

/// A file that doesn't read as it should is kept beside as `….damaged` (the next save writes
/// over it), and everything in it that's fine stays: one odd value cost all the settings.
pub(crate) fn read_json<T: for<'de> Deserialize<'de> + Serialize + Default>(path: &Path) -> T {
    let Ok(bytes) = fs::read(path) else { return T::default() };
    let e = match serde_json::from_slice(&bytes) {
        Ok(t) => return t,
        Err(e) => e,
    };
    log::warn!("could not read all of {}: {e}", path.display());
    let mut aside = path.as_os_str().to_owned();
    aside.push(".damaged");
    let _ = fs::copy(path, aside);
    let (Ok(serde_json::Value::Object(found)), Ok(serde_json::Value::Object(mut good))) = (serde_json::from_slice(&bytes), serde_json::to_value(T::default())) else { return T::default() };
    for (k, v) in found {
        let mut with = good.clone();
        with.insert(k, v);
        if serde_json::from_value::<T>(serde_json::Value::Object(with.clone())).is_ok() {
            good = with;
        }
    }
    serde_json::from_value(serde_json::Value::Object(good)).unwrap_or_default()
}

/// (On Windows the user's own folders are only theirs already.)
pub(crate) fn write_private(path: &Path, contents: &[u8], #[cfg_attr(windows, allow(unused_variables))] mode: u32) -> Result<()> {
    fs::create_dir_all(path.parent().unwrap())?;
    let tmp = path.with_extension("tmp");
    {
        let mut o = fs::OpenOptions::new();
        o.create(true).write(true).truncate(true);
        #[cfg(unix)]
        o.mode(mode);
        let mut f = o.open(&tmp)
            .with_context(|| format!("open {}", tmp.display()))?;
        f.write_all(contents)?;
        f.sync_all()?;
    }
    #[cfg(unix)]
    fs::set_permissions(&tmp, fs::Permissions::from_mode(mode))?;
    fs::rename(&tmp, path)?;
    Ok(())
}

/// The settings as last read or saved, by file (asked for at every song, report and click:
/// the file is read once).
static SETTINGS: parking_lot::Mutex<Option<(PathBuf, Settings)>> = parking_lot::Mutex::new(None);

pub fn load_settings() -> Settings {
    let path = config_dir().join("settings.json");
    let mut g = SETTINGS.lock();
    if let Some((p, s)) = g.as_ref()
        && *p == path
    {
        return s.clone();
    }
    let s: Settings = read_json(&path);
    *g = Some((path, s.clone()));
    s
}
/// The settings as Liquify starts, with what changed its default since they were saved.
pub fn load_settings_at_start() -> Settings {
    let mut s = load_settings();
    if (move_youtube_all(&mut s) | move_frozen(&mut s))
        && let Err(e) = save_settings(&s)
    {
        log::warn!("could not save the settings: {e:#}");
    }
    s
}
/// 0.2.0 wrote its default (off) into every settings file, so an "off" from then is
/// nobody's choice; one saved since is, and stays.
fn move_youtube_all(s: &mut Settings) -> bool {
    if s.youtube_all_moved {
        return false;
    }
    s.youtube_all = true;
    s.youtube_all_moved = true;
    true
}
/// Every settings file before 0.11 says "on", the default then: nobody's choice. One
/// switched on since stays.
fn move_frozen(s: &mut Settings) -> bool {
    if s.frozen_moved {
        return false;
    }
    s.frozen_theme = false;
    s.frozen_moved = true;
    true
}
/// Changes the settings: one change at a time, so none overwrites another.
pub fn change_settings(f: impl FnOnce(&mut Settings)) -> Result<()> {
    static CHANGING: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
    let _one = CHANGING.lock();
    let mut s = load_settings();
    f(&mut s);
    save_settings(&s)
}
pub fn save_settings(s: &Settings) -> Result<()> {
    let path = config_dir().join("settings.json");
    write_private(&path, &serde_json::to_vec_pretty(s)?, 0o644)?;
    *SETTINGS.lock() = Some((path, s.clone()));
    Ok(())
}
pub fn secrets_path() -> PathBuf {
    config_dir().join("secrets.json")
}
pub fn load_secrets_at(p: &Path) -> Secrets {
    read_json(p)
}
pub fn save_secrets_at(p: &Path, s: &Secrets) -> Result<()> {
    write_private(p, &serde_json::to_vec_pretty(s)?, 0o600)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tests_have_folders_of_their_own() {
        for d in [config_dir(), data_dir(), cache_dir()] {
            assert!(d.starts_with(std::env::temp_dir()), "{}", d.display());
        }
    }

    #[test]
    fn one_odd_value_doesnt_cost_the_other_settings() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("settings.json");
        let odd = r#"{"bitrate":"high","music_dirs":["/m"],"crossfade_on":true,"window_width":-4}"#;
        fs::write(&p, odd).unwrap();
        let s: Settings = read_json(&p);
        assert_eq!((s.bitrate, s.music_dirs, s.crossfade_on, s.window_width), (320, vec!["/m".to_string()], true, Settings::default().window_width));
        assert_eq!(fs::read_to_string(dir.path().join("settings.json.damaged")).unwrap(), odd);
        // Cut off or empty: the defaults, and the file is kept too.
        fs::write(&p, "{\"bitrate\":160,").unwrap();
        assert_eq!(read_json::<Settings>(&p).bitrate, 320);
        assert_eq!(read_json::<Settings>(&dir.path().join("none.json")).bitrate, 320);
    }
    #[cfg(unix)]
    #[test]
    fn secrets_file_is_private() {
        let dir = std::env::temp_dir().join(format!("liquify-test-{}", std::process::id()));
        let p = dir.join("s.json");
        write_private(&p, b"{}", 0o600).unwrap();
        let mode = fs::metadata(&p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        fs::remove_dir_all(dir).ok();
    }
    #[test]
    fn settings_roundtrip_defaults() {
        // unknown/legacy keys are ignored, missing ones defaulted
        let s: Settings = serde_json::from_str(r#"{"client_id":"abc","bitrate":160}"#).unwrap();
        assert_eq!(s.bitrate, 160);
        assert_eq!(s.cache_size_mb, 1024);
    }
    #[test]
    fn everything_from_youtube_music_turns_on_once_and_off_stays_off() {
        let mut s: Settings = serde_json::from_str(r#"{"youtube_all":false}"#).unwrap();
        assert!(move_youtube_all(&mut s) && s.youtube_all, "0.2.0's default");
        s.youtube_all = false;
        let mut s: Settings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert!(!move_youtube_all(&mut s) && !s.youtube_all, "switched off since");
        assert!(Settings::default().youtube_all && !move_youtube_all(&mut Settings::default()), "a new install");
    }
    #[test]
    fn the_frozen_look_goes_off_once_and_on_stays_on() {
        let mut s: Settings = serde_json::from_str(r#"{"frozen_theme":true}"#).unwrap();
        assert!(move_frozen(&mut s) && !s.frozen_theme, "the old default");
        s.frozen_theme = true;
        let mut s: Settings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert!(!move_frozen(&mut s) && s.frozen_theme, "switched on since");
        assert!(!Settings::default().frozen_theme && !move_frozen(&mut Settings::default()), "a new install");
    }
}
