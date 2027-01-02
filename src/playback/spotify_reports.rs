//! What Spotify's player (librespot, or its own web player) reports, and the watch over a
//! start asked of it.

use super::*;

/// How long the clicked song is shown on trust before Spotify must confirm it.
pub(super) const PENDING_START: std::time::Duration = std::time::Duration::from_secs(8);

/// The same for Next, Previous and a song ahead: the player is there already, so past this it
/// went on to another one than shown.
pub(super) const PENDING_SKIP: std::time::Duration = std::time::Duration::from_secs(4);

/// The same for play when Spotify's player first starts again (it was
/// stopped while idle): its page boots before the song goes on.
pub(super) const PENDING_WAKE: std::time::Duration = std::time::Duration::from_secs(16);

/// How long after a switch from Spotify to local music a Spotify start
/// counts as the late start of the abandoned request. Spotify's web player
/// can take several seconds to start a row (longer while it launches).
pub(super) const SUPERSEDE_WINDOW: std::time::Duration = std::time::Duration::from_secs(30);

/// A switch from Spotify to local music. Spotify may still start what it
/// was asked to play before the switch (its player starts rows
/// asynchronously); that late start must not take over from the newer
/// choice, while a real Spotify start later on (Spotify Connect from a
/// phone, a media key) still does.
#[derive(Debug, Clone, Copy)]
pub(super) struct Superseded {
    pub(super) at: Instant,
    /// Liquify paused the late start again and waits for Spotify to confirm.
    pub(super) repaused: bool,
}

/// What a "Spotify is playing" report means.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum SpotifyStart {
    /// Spotify is the current source: follow it.
    Follow,
    /// Spotify started while something else was chosen: Spotify wins.
    TakeOver,
    /// The abandoned request started late: pause it (once) and keep local music.
    PauseLate,
    /// More reports of that late start before Spotify confirms the pause.
    IgnoreLate,
}

pub(super) fn classify_spotify_start(source: Source, superseded: Option<Superseded>) -> SpotifyStart {
    match (source, superseded) {
        (Source::Spotify, _) => SpotifyStart::Follow,
        (Source::Local | Source::YouTube, Some(s)) if s.at.elapsed() < SUPERSEDE_WINDOW => {
            if s.repaused {
                SpotifyStart::IgnoreLate
            } else {
                SpotifyStart::PauseLate
            }
        }
        _ => SpotifyStart::TakeOver,
    }
}

impl Player {
    pub(super) fn on_engine(&self, e: EngineEvent) {
        match e {
            EngineEvent::Status(st) => {
                self.notice(Notice::Engine(st));
                self.publish();
            }
            EngineEvent::ShowLiquify => self.notice(Notice::ShowWindow),
            EngineEvent::Json(v) => self.on_engine_json(&v),
        }
    }

    /// Spotify plays a song that's neither the one before nor another one asked for lately:
    /// it's the one asked for, under a title worded another way (a translation). It was taken
    /// for a start that never came: the song started over and over, then stopped.
    pub(super) fn adopt_renamed(&self) -> bool {
        let report = {
            let mut g = self.inner.lock();
            let Some(v) = g.held.as_ref().filter(|v| v["status"] == "playing") else { return false };
            let t = v["item"]["decorations"]["identity"]["name"].as_str().unwrap_or("");
            if t.is_empty() || same_title(t, &g.reported_title) || g.asked.iter().any(|a| same_title(t, a)) {
                return false;
            }
            let mut v = g.held.take().unwrap();
            if v["item"]["uri"].as_str().is_none_or(str::is_empty) {
                v["item"]["uri"] = json!(g.np.target);
            }
            g.pending_start = None;
            if let Some((_, _, seen)) = g.start_watch.as_mut() {
                *seen = Some(Instant::now());
            }
            if let Some(si) = g.stand_in.as_mut() {
                si.title = v["item"]["decorations"]["identity"]["name"].as_str().unwrap_or("").to_string();
            }
            v
        };
        self.on_engine_json(&report);
        true
    }

    pub(super) fn on_engine_json(&self, v: &Value) {
        let kind = v["type"].as_str().unwrap_or("");
        log::debug!("engine event {kind} status={} source={:?}", v["status"], self.inner.lock().np.source);
        if kind == "takeover" {
            self.notice(Notice::PlayerTakesOver(v["message"].as_str().map(str::to_string)));
            return;
        }
        if kind == "notice" {
            if let Some(m) = v["message"].as_str() {
                self.notice(Notice::Info(m.to_string()));
            }
            return;
        }
        // Its page went and comes back with the song (seconds): shown as starting, and watched.
        if kind == "reloading" {
            {
                let mut g = self.inner.lock();
                if g.np.source != Source::Spotify {
                    return;
                }
                g.np.position_ms = g.np.position_now();
                g.np.position_at = Instant::now();
                g.np.buffering = true;
                g.pending_start = Some((g.np.title.clone(), Instant::now() + PENDING_WAKE));
            }
            self.publish();
            return self.watch_start(json!({"command": "play"}), true, false);
        }
        // The start asked for waits for the connection, and is asked again when it's back (for
        // 90 s): starting Spotify's player afresh meanwhile would only lose it.
        if kind == "waiting" {
            let mut g = self.inner.lock();
            let Some((_, until)) = g.pending_start.as_mut() else { return };
            let already = *until > Instant::now() + std::time::Duration::from_secs(60);
            *until = Instant::now() + std::time::Duration::from_secs(100);
            g.start_watch = None;
            drop(g);
            if already {
                return;
            }
            return self.notice(Notice::Info("No connection. The song starts when it's back.".into()));
        }
        if kind == "upnext" {
            let up = Upcoming {
                now: v["now"].as_str().unwrap_or("").to_string(),
                prev: ahead_track(&v["prev"]),
                next: v["next"].as_array().into_iter().flatten().filter_map(|x| Some((ahead_track(x)?, x["uid"].as_str().unwrap_or("").to_string()))).collect(),
            };
            let mut g = self.inner.lock();
            g.spotify_next = up;
            // Its row in Liquify's list, where it's one (its cover there is loaded already).
            let Inner { spotify_next, list, .. } = &mut *g;
            if let Some(l) = list {
                for t in spotify_next.next.iter_mut().map(|(t, _)| t).chain(&mut spotify_next.prev) {
                    if let Some(i) = row_of(&l.tracks, &t.uri) {
                        *t = l.tracks[i].clone();
                    }
                }
            }
            drop(g);
            self.notice(Notice::QueueChanged);
            return self.publish();
        }
        // Spotify's player couldn't load a song (librespot, for this account or country):
        // YouTube Music plays it in its place.
        if kind == "unavailable" {
            if let Some(uri) = v["uri"].as_str() {
                let (me, uri) = (self.clone(), uri.to_string());
                tokio::spawn(async move { me.unavailable_on_spotify(&uri).await });
            }
            return;
        }
        if kind == "error" {
            if let Some(m) = v["message"].as_str() {
                let mut g = self.inner.lock();
                // A start that failed doesn't stay shown as playing.
                if g.pending_start.take().is_some() && g.np.source == Source::Spotify {
                    g.np.playing = false;
                    g.np.buffering = false;
                    drop(g);
                    self.publish();
                    g = self.inner.lock();
                }
                if g.np.source == Source::Local && g.superseded.is_some_and(|s| s.at.elapsed() < SUPERSEDE_WINDOW) {
                    // About the Spotify request the listener left for local music.
                    log::debug!("ignoring Spotify error after the switch to local music: {m}");
                } else {
                    drop(g);
                    self.notice(Notice::Error(m.to_string()));
                }
            }
            return;
        }
        // Another device plays Spotify, and this player only says so: what plays here goes on.
        if v["remote"] == true && matches!(self.source(), Source::Local | Source::YouTube) {
            return;
        }
        let mut started = false;
        let mut adopted = false;
        let mut unrepeat = false;
        let target_before = self.inner.lock().np.target.clone();
        {
            let mut g = self.inner.lock();
            // Liquify plays nothing yet this run, and Spotify's player restored its last
            // song (paused) as it started: that's shown, and Play goes on with it (as
            // Spotify's apps do). Not a play: no history, no "now playing" notice.
            if g.np.source == Source::None && kind == "playback_state" && v["status"] == "paused" && !v["item"].is_null() && v["ad"] != true && g.superseded.is_none() {
                g.np.source = Source::Spotify;
                g.np.restored = true;
                adopted = true;
                log::info!("showing the song Spotify's player restored");
            }
            let status = match kind {
                "playback_state" | "playback_changed" => v["status"].as_str(),
                _ => None,
            };
            if matches!(status, Some("playing") | Some("buffering")) {
                g.np.restored = false;
                match classify_spotify_start(g.np.source, g.superseded) {
                    SpotifyStart::Follow => {}
                    // Spotify started playing while something else was
                    // active, e.g. from a phone via Spotify Connect.
                    SpotifyStart::TakeOver => {
                        if g.np.source == Source::Local {
                            self.local.stop();
                        }
                        if g.np.source == Source::YouTube {
                            g.stand_in = None;
                            self.ytm.stop();
                        }
                        g.np.source = Source::Spotify;
                        g.superseded = None;
                    }
                    SpotifyStart::PauseLate => {
                        if let Some(s) = g.superseded.as_mut() {
                            s.repaused = true;
                        }
                        drop(g);
                        log::info!("Spotify started what it was asked for before the switch to local music; pausing it");
                        let engine = self.engine.clone();
                        tokio::spawn(async move {
                            if let Err(e) = engine.send(json!({"command": "pause"})).await {
                                log::warn!("pausing the late Spotify start: {e:#}");
                            }
                        });
                        return;
                    }
                    SpotifyStart::IgnoreLate => return,
                }
            }
            if g.np.source != Source::Spotify {
                // Spotify confirmed the pause of a late start: a start from
                // now on is a new one.
                if matches!(status, Some("paused") | Some("idle")) && g.superseded.is_some_and(|s| s.repaused) {
                    g.superseded = None;
                }
                return;
            }
            let web = self.engine.is_webplayer();
            // The clicked song is already shown: a report still about the
            // previous one (Spotify hasn't switched yet) is skipped.
            if kind == "playback_state"
                && let Some((want, until)) = g.pending_start.as_ref()
            {
                let title = v["item"]["decorations"]["identity"]["name"].as_str().unwrap_or("");
                // The clicked song shown paused is still the state before
                // the start when it was the song loaded (Spotify resumes it
                // a few seconds later, seen live after a session restore).
                // (By its ID too: its player can word a title another way than the list.)
                let uri = v["item"]["uri"].as_str().unwrap_or("");
                let same = same_title(title, want) || (!uri.is_empty() && uri == g.np.target);
                // (One still watched for isn't given up yet: the song before came back on screen
                // for a moment, cover and all.)
                let late = Instant::now() > *until && !matches!(g.start_watch, Some((_, _, None)));
                if late || v["ad"] == true || (same && v["status"] == "playing") {
                    g.pending_start = None;
                    g.held = None;
                } else {
                    g.held = Some(v.clone());
                    return;
                }
            }
            if kind == "playback_state"
                && let Some(t) = v["item"]["decorations"]["identity"]["name"].as_str()
            {
                g.reported_title = t.to_string();
            }
            // The watched start plays (see watch_start).
            if kind == "playback_state" && v["status"] == "playing" {
                let title = v["item"]["decorations"]["identity"]["name"].as_str().unwrap_or("");
                let it = v["item"]["uri"].as_str().is_some_and(|u| !u.is_empty() && u == g.np.target);
                if let Some((_, want, seen @ None)) = g.start_watch.as_mut()
                    && (it || same_title(title, want))
                {
                    *seen = Some(Instant::now());
                }
            }
            // Spotify's page can undo a start for a moment (paused at 0:00) and play it
            // again (bridge.js presses play once more): not shown, so play doesn't flicker
            // to pause, unless the listener paused.
            if kind == "playback_state" && v["status"] == "paused" && v["position"]["position_ms"].as_u64().unwrap_or(0) < 3000 {
                let fresh = matches!(&g.start_watch, Some((_, _, Some(at))) if at.elapsed() < std::time::Duration::from_secs(6))
                    || matches!(&g.start_watch, Some((_, _, None)));
                let theirs = g.paused_at.is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(8));
                if fresh && !theirs && g.np.playing {
                    return;
                }
            }
            // Its row in the list, for its name and cover: its player can have other ones for it
            // (a later release) than the list the listener knows, or a report comes without.
            let listed = v["item"]["uri"].as_str().filter(|u| !u.is_empty()).and_then(|u| {
                let find = |l: &[Track]| row_of(l, u).map(|i| l[i].clone());
                find(&g.web_list).or_else(|| find(&g.list.as_ref()?.tracks))
            });
            // One lent from Liquify's own queue: shuffle and repeat stay that one's.
            let lent = g.own_queue();
            let np = &mut g.np;
            let apply_item = |item: &Value, np: &mut NowPlaying| {
                if let Some((title, artist, album, art, uri, album_uri, artist_uri, dur)) = entity_fields(item) {
                    let (title, artist, album) = match &listed {
                        Some(t) if !same_title(&title, &t.title) => (t.title.clone(), t.artist_names(), t.album.clone()),
                        _ => (title, artist, album),
                    };
                    let changed = np.title != title || np.target != uri;
                    np.title = title;
                    np.artist = artist;
                    np.main_artist = item["decorations"]["creators"][0]["entity"]["decorations"]["identity"]["name"].as_str().unwrap_or("").to_string();
                    np.album = album;
                    // (The list's cover, as it was shown when the song was picked; without any
                    // it's never the one of the song before.)
                    let own = listed.as_ref().map(|t| t.art.for_px(640)).filter(|a| !a.is_none());
                    if changed || own.is_some() || !art.is_none() {
                        np.art = own.unwrap_or(art);
                    }
                    // Spotify Free names the track when it can; an unknown one
                    // must not keep the previous track's identity.
                    if !uri.is_empty() || web {
                        np.target = uri;
                    }
                    if !album_uri.is_empty() {
                        np.album_uri = album_uri;
                    }
                    np.artist_uri = artist_uri;
                    np.duration_ms = dur;
                    np.quality = if web {
                        if config::load_settings().last_tier == "premium" { "Spotify Premium".into() } else { "Spotify Free".into() }
                    } else {
                        format!("Spotify · {} kbps Ogg Vorbis", config::load_settings().bitrate)
                    };
                    changed
                } else {
                    false
                }
            };
            let set_status = |s: &str, np: &mut NowPlaying| {
                np.position_ms = np.position_now();
                np.position_at = Instant::now();
                np.playing = matches!(s, "playing" | "buffering");
                np.buffering = s == "buffering";
            };
            let set_pos = |p: &Value, np: &mut NowPlaying| {
                if let Some(ms) = p["position_ms"].as_u64() {
                    let ts = p["timestamp_ms"].as_u64().unwrap_or(0);
                    let now_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
                    let age = now_ms.saturating_sub(ts).min(5_000);
                    np.position_ms = ms;
                    np.position_at = Instant::now() - std::time::Duration::from_millis(if p["speed"].as_f64().unwrap_or(0.0) > 0.0 { age } else { 0 });
                }
            };
            match kind {
                "playback_state" => {
                    if v["item"].is_null() {
                        if v["status"] == "idle" {
                            np.playing = false;
                        }
                    } else {
                        started |= apply_item(&v["item"], np);
                    }
                    set_status(v["status"].as_str().unwrap_or("idle"), np);
                    set_pos(&v["position"], np);
                    // Android: the slider is the phone's media volume (volume_from_system);
                    // the player's own figure (Liquify's old level, 100) isn't. It used to
                    // put the slider at full every few seconds, at each report.
                    if let Some(vol) = v["volume"].as_u64().filter(|_| !cfg!(target_os = "android")) {
                        np.volume = louder::reported(np.volume, vol.min(100) as u8);
                    }
                    // Free: read from the player's own buttons by the bridge.
                    let repeat = repeat_of(v["options"]["repeat"].as_str());
                    if lent {
                        // (Repeating the one song it has, it would never be over.)
                        unrepeat = repeat != Repeat::Off;
                    } else {
                        np.shuffle = v["options"]["shuffle"].as_bool().unwrap_or(np.shuffle);
                        np.smart = np.shuffle && v["options"]["smart_shuffle"].as_bool().unwrap_or(false);
                        if !web {
                            np.smart_ok = Some(false); // librespot has no Smart Shuffle
                        } else if let Some(ok) = v["options"]["smart_ok"].as_bool() {
                            np.smart_ok = Some(ok);
                        }
                        np.repeat = repeat;
                    }
                    // Spotify Free: ads, and the controls Spotify allows right now.
                    np.ad = web && v["ad"].as_bool().unwrap_or(false);
                    let allowed = |k: &str| !web || v["controls"][k].as_bool().unwrap_or(true);
                    np.can_next = lent || allowed("next");
                    np.can_prev = lent || allowed("prev");
                    np.can_seek = allowed("seek");
                }
                "track_changed" => started |= apply_item(&v["item"], np),
                "playback_changed" => set_status(v["status"].as_str().unwrap_or("idle"), np),
                "position_sync" => set_pos(&v["position"], np),
                "volume_changed" => {
                    if let Some(vol) = v["volume"].as_u64().filter(|_| !cfg!(target_os = "android")) {
                        np.volume = louder::reported(np.volume, vol.min(100) as u8);
                    }
                }
                "options_changed" if !lent => {
                    np.shuffle = v["options"]["shuffle"].as_bool().unwrap_or(false);
                    np.smart = np.shuffle && v["options"]["smart_shuffle"].as_bool().unwrap_or(false);
                    np.repeat = repeat_of(v["options"]["repeat"].as_str());
                }
                _ => {}
            }
            if kind == "playback_state" && v["status"] == "playing" && !g.np.ad {
                started |= std::mem::take(&mut g.unheard);
            }
        }
        if unrepeat {
            let me = self.clone();
            tokio::spawn(async move {
                let _ = me.spotify_repeat(Repeat::Off).await;
            });
        }
        // After a song played in place of an unavailable one: the list goes on when it
        // ends, or when Spotify moves on to something else (its autoplay, Next).
        let over = {
            let mut g = self.inner.lock();
            let g = &mut *g;
            g.stand_in.as_mut().is_some_and(|si| {
                let np = &g.np;
                // Spotify may name it by another of its IDs: the title says it's the one.
                let it = np.target == si.uri || same_title(&np.title, &si.title);
                if it && np.playing && g.pending_start.is_none() {
                    si.seen = true;
                }
                let elsewhere = si.seen && started && !it && !np.ad;
                let ended = si.seen && it && !np.playing && np.duration_ms > 0 && np.position_now() + 2000 >= np.duration_ms;
                elsewhere || ended
            })
        };
        if over {
            self.stand_in_over();
        }
        if adopted {
            started = false;
        }
        // Spotify moved on by itself (a song ended, or its own Next) past a song it keeps
        // from this country: that one plays first, in its place, and the list goes on after.
        if started && !over {
            let skipped = {
                let g = self.inner.lock();
                let mine = g.started_at.is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(10));
                match g.list.as_ref() {
                    Some(l) if g.np.source == Source::Spotify && !g.np.shuffle && !g.np.ad && g.stand_in.is_none() && !mine => {
                        let (from, to) = (row_of(&l.tracks, &target_before), row_of(&l.tracks, &g.np.target));
                        match (from, to) {
                            (Some(a), b) if b.is_none_or(|b| b > a + 1) && l.tracks.get(a + 1).is_some_and(is_banned) => Some((l.tracks.clone(), a + 1, l.context.clone())),
                            _ => None,
                        }
                    }
                    _ => None,
                }
            };
            if let Some((tracks, row, context)) = skipped {
                log::info!("Spotify went past a song it keeps from this country; playing it in its place");
                let me = self.clone();
                tokio::spawn(async move {
                    if let Err(e) = me.go_to(tracks, row, context).await {
                        log::warn!("playing a song Spotify keeps from this country: {e:#}");
                    }
                });
            }
        }
        if started {
            let np = self.now();
            // Ads aren't plays: they stay out of Recently played.
            if !np.ad {
                self.record_history("spotify", &np);
            }
            self.publish();
            self.notice(Notice::TrackStarted(Box::new(np)));
            self.notice(Notice::QueueChanged);
            return;
        }
        self.publish();
    }

    pub(super) fn source(&self) -> Source {
        self.inner.lock().np.source
    }

    pub(super) async fn engine_cmd(&self, cmd: Value) -> Result<()> {
        self.engine.send(cmd).await
    }

    /// A command that starts something: when it's refused (Spotify's player
    /// signed out, say), the song shown at once as starting goes back to
    /// paused, instead of looking like it plays while nothing does.
    pub(super) async fn start_cmd(&self, cmd: Value) -> Result<()> {
        let cold = self.engine.web_cold();
        let r = self.engine.send(cmd.clone()).await;
        if r.is_ok() && self.engine.is_webplayer() {
            self.watch_start(cmd, cold, false);
        }
        if r.is_err() {
            {
                let mut g = self.inner.lock();
                g.pending_start = None;
                if g.np.source == Source::Spotify {
                    g.np.playing = false;
                    g.np.buffering = false;
                }
            }
            self.publish();
        }
        r
    }

    /// A start sent to Spotify's player is watched: seen live (Dec 2026, on a phone), its
    /// page undid a start and then sat with nothing loaded, its own button saying Pause,
    /// and no song started there again until Liquify was restarted. If the song hasn't
    /// played after 5 s (9 s after a player that boots first is ready), the same start is sent
    /// again; if it still hasn't 6 s later, Spotify's player starts afresh and gets the start
    /// once more.
    pub(super) fn watch_start(&self, cmd: Value, cold: bool, retried: bool) {
        let (number, title) = {
            let mut g = self.inner.lock();
            g.start_gen += 1;
            let title = g.np.title.clone();
            g.start_watch = Some((g.start_gen, title.clone(), None));
            g.held = None;
            g.asked.push(title.clone());
            let old = g.asked.len().saturating_sub(4);
            g.asked.drain(..old);
            (g.start_gen, title)
        };
        if title.is_empty() {
            return;
        }
        let me = self.clone();
        tokio::spawn(async move {
            let stuck = |me: &Player| {
                let g = me.inner.lock();
                matches!(&g.start_watch, Some((n, _, None)) if *n == number) && g.np.source == Source::Spotify && g.np.title == title && !g.np.ad
            };
            // A start that works plays in 1.5–4 s (measured on two phones, Dec 2026). A player
            // that boots first needs its page (5–9 s) and up to 4 s for Spotify's own session
            // restore (bridge.js `settled`) before that.
            let boot = Instant::now();
            while cold && me.engine.web_play_waits() && boot.elapsed() < std::time::Duration::from_secs(30) {
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            }
            tokio::time::sleep(std::time::Duration::from_secs(if cold { 9 } else { 5 })).await;
            if !stuck(&me) || me.adopt_renamed() {
                return;
            }
            // First the cheap way (well under a second): play, when the song is the one
            // loaded (starting it again would load it twice: a jump back to 0:00), else the
            // same start once more.
            // (A Play on a running player is through in a moment, and its page pressed twice.)
            let resumes = cmd["command"] == "play" && cmd["uri"].is_null();
            if !retried && (cold || !resumes) {
                let loaded = same_title(&me.inner.lock().reported_title, &title);
                log::info!("Spotify's player hasn't started “{title}” yet; {}", if loaded { "pressing play" } else { "asking again" });
                let again = if loaded { json!({"command": "play"}) } else { cmd.clone() };
                let _ = me.engine.send(again).await;
                tokio::time::sleep(std::time::Duration::from_secs(6)).await;
                if !stuck(&me) || me.adopt_renamed() {
                    return;
                }
            }
            if retried {
                log::warn!("Spotify's player didn't start “{title}” after starting afresh either");
                let lent = {
                    let g = me.inner.lock();
                    g.queue.current().cloned().filter(|_| g.own_queue())
                };
                if let Some(t) = lent {
                    me.take_back();
                    return me.skip_unplayable(&t, "didn't start in Spotify's player");
                }
                // The music goes on: the song from YouTube Music (the list carries on with
                // Spotify after it), when the listener has that on.
                let row = {
                    let g = me.inner.lock();
                    g.list.clone().and_then(|l| row_of(&l.tracks, &g.np.target).map(|i| (l.tracks, i, l.context)))
                };
                if config::load_settings().youtube_fallback
                    && let Some((tracks, i, context)) = row
                    && let Ok(Some(alt)) = me.youtube.stand_in(&tracks[i]).await
                    && stuck(&me)
                {
                    me.notice(Notice::Info(format!("Spotify's player didn't start “{title}”: it plays from {}", service(&alt.uri))));
                    if me.play_stand_in(tracks, i, context, alt).await.is_ok() {
                        return;
                    }
                }
                {
                    let mut g = me.inner.lock();
                    g.start_watch = None;
                    g.np.playing = false;
                    g.np.buffering = false;
                }
                me.publish();
                // On to the next song (a few in a row: then something else is wrong).
                let go_on = {
                    let mut g = me.inner.lock();
                    let recent = g.broken.1.is_some_and(|at| at.elapsed() < std::time::Duration::from_secs(180));
                    g.broken = (if recent { g.broken.0 + 1 } else { 1 }, Some(Instant::now()));
                    g.broken.0 <= 2 && Player::list_row(&g, 1).is_some()
                };
                if go_on {
                    me.notice(Notice::Info(format!("Spotify's player didn't start “{title}”: skipped")));
                    let broken = me.inner.lock().broken;
                    let _ = me.next().await;
                    // (That wasn't the person pressing Next: the count goes on.)
                    me.inner.lock().broken = broken;
                } else {
                    me.notice(Notice::Error(format!("Spotify's player didn't start “{title}”. Try again in a moment.")));
                }
                return;
            }
            // Then afresh: Spotify's player starts again (~5 s) and gets the start.
            log::warn!("Spotify's player didn't start “{title}”; starting it afresh and trying again");
            if resumes { me.engine.stop_webplayer_to_resume() } else { me.engine.stop_webplayer() }
            tokio::time::sleep(std::time::Duration::from_millis(400)).await;
            {
                let mut g = me.inner.lock();
                g.np.playing = true;
                g.np.buffering = true;
                g.pending_start = Some((title.clone(), Instant::now() + PENDING_WAKE));
            }
            me.publish();
            match me.engine.send(cmd.clone()).await {
                Ok(()) => me.watch_start(cmd, true, true),
                Err(e) => log::warn!("starting it again: {e:#}"),
            }
        });
    }
}

/// The same song by name, as Spotify's player and its lists may spell it differently: in
/// its signs, or with its note left out ("Bumble Bee" for "Bumble Bee - Remix", seen live
/// Dec 2026: such a song was taken for one that never started, and started over and over).
pub(super) fn same_title(a: &str, b: &str) -> bool {
    let letters = |t: &str| t.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect::<String>();
    let bare = |t: &str| letters([" - ", " (", " ["].iter().filter_map(|m| t.find(m)).min().map_or(t, |i| &t[..i]));
    let (x, y) = (letters(a), letters(b));
    !x.is_empty() && (x == y || x == bare(b) || bare(a) == y)
}

/// A song of the web player's `upnext`.
fn ahead_track(x: &Value) -> Option<Track> {
    let s = |v: &Value| v.as_str().unwrap_or("").to_string();
    let id = |uri: &Value| uri.as_str().and_then(|u| u.rsplit(':').next()).unwrap_or("").to_string();
    Some(Track {
        id: id(&x["uri"]),
        uri: x["uri"].as_str().filter(|u| is_spotify_song(u))?.to_string(),
        title: x["title"].as_str().filter(|t| !t.is_empty())?.to_string(),
        artists: x["artists"].as_array().into_iter().flatten().map(|a| (s(&a[0]), id(&a[1]))).collect(),
        album: s(&x["album"][0]),
        album_id: id(&x["album"][1]),
        album_uri: s(&x["album"][1]),
        duration_ms: x["ms"].as_u64().unwrap_or(0),
        playable: true,
        art: x["image"].as_str().filter(|u| u.starts_with("https://")).map(|u| Art::Url(u.into())).unwrap_or_default(),
        ..Default::default()
    })
}

pub(super) fn repeat_of(s: Option<&str>) -> Repeat {
    match s {
        Some("track") => Repeat::One,
        Some("context") => Repeat::All,
        _ => Repeat::Off,
    }
}
