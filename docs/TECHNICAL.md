# Liquify: how it works

The engineering notes behind Liquify: how it talks to Spotify, how it draws, what it measures, and what it can't do yet. For installing and using it, see the [README](../README.md); for what changed when, the [changelog](../CHANGELOG.md).

## Using it

| | |
|---|---|
| **Home** | Greeting, Jump back in, Recently played, On repeat, top artists, saved albums, what you played in Liquify, and your local albums |
| **Search** | Spotify and your local files, as you type |
| **Your Library** | Playlists (including Liked Songs), albums, artists. You can create, rename and edit your own playlists |
| **Local Music** | Albums, songs and local playlists. Rescan, and Import & organize (copies into `Artist/Album/NN - Title`, never overwrites) |
| **Now Playing** | Click the player bar. Shows large artwork, lighting taken from the cover, lyrics (synced, tap a line to seek) and the queue |
| **Mini player** | The ▣ button or `Ctrl+M` |
| **Open with Liquify** | Audio files play. `spotify:` URIs and `open.spotify.com` links to an album, playlist or artist open its page, as Spotify's app does; track links play |

Keyboard: `Space` play/pause · `Ctrl ←/→` previous/next · `Shift ←/→` seek 10 s · `Ctrl ↑/↓` volume · `M` mute · `S` shuffle · `R` repeat · `Ctrl K` or `/` search · `Q` queue · `L` lyrics · `F` full‑screen player · `Esc` close · `Alt ←/→` back/forward · `Ctrl ,` settings · `Ctrl M` mini player · `Ctrl Q` quit.

## Spotify requests and rate limits

**3.1: browsing no longer uses the shared quota.** `src/core/native.rs` opens a browse-only librespot session with the stored login and reads everything Liquify shows from Spotify's client endpoints:

| Liquify needs | Native source |
|---|---|
| Account, plan, country, name, picture | access-point session attributes, `user-profile-view/v3` |
| Your playlists (names, owners, covers, counts) | playlist rootlist (`playlist/v2/user/…/rootlist`), playlist mosaics built from the first albums |
| Playlist, album, artist pages | `playlist/v2/playlist/…`, `extended-metadata` (tracks, albums, artists in batches of 100) |
| Liked Songs, saved albums, followed artists, "liked" hearts | `collection/v2/paging` (the collection service Spotify's apps sync from) |
| Recently played | `recently-played/v3` |

The answers are shaped like Web API objects, so the cache, de-duplication and UI above didn't change. A full Home loads with about 10 native requests and **no** Web API requests. In the live test, 40 parallel metadata requests came back in 0.7 s with no rate limiting, and a 256-song playlist took 1.3 s (two batched requests). If the session can't connect, Liquify falls back to the Web API with everything described below, and it tries the session again after 2, 4, 8, 16 and then every 30 s (a phone that wakes up often fails once; one failure used to send every page to the shared quota for 30 s). A session that ended is replaced before the Web API is asked, and so is one after the Web API said 429. A request whose connection died (the network changed, the phone slept) is asked again on a new one after 2.5 s (vendor/librespot-core `http_client.rs`); it used to hang for minutes. `LIQUIFY_NO_NATIVE=1` turns the native route off.

Still on the Web API: **search** (while songs play from YouTube Music; else only when Spotify's own page, which is asked first, finds nothing. YouTube Music answers when it's slow or refused, unless songs from there are switched off), making a playlist and renaming one. These can still briefly show "Spotify is busy". Spotify's apps search through a GraphQL service (`pathfinder`), which needs query hashes taken from Spotify's web app code. Liquify doesn't scrape those.

**Why "Spotify is limiting requests" happened.** Liquify logs in with OAuth PKCE, using the public client ID of Spotify's own desktop app. That's what lets a normal account log in without anyone creating a developer application. Spotify rate-limits **per client ID**, so that quota is shared by every app that logs in this way. When it runs out, Spotify answers **every** request with `429 Too Many Requests` and a `Retry-After` delay. During the investigation Spotify answered every request with `429, Retry-After: 59` for six minutes, while Liquify sat idle. Spotify only gives an app its own quota for its own registered client ID, and that's exactly the developer setup Liquify must not require. So Liquify doesn't try to get around the limit. It sends as few requests as possible and handles the limit gracefully:

- **One request manager** (`src/core/spotify_api.rs`) for all Web API traffic: at most 2 requests in flight, at least 150 ms apart.
- **Cache first.** Responses go into a SQLite cache. Each kind of data has its own freshness: home sections, playlists, albums, artists, library, search. Fresh data is served without a request. Stale data is shown at once and refreshed in the background (stale‑while‑revalidate). Artwork has its own disk cache.
- **Identical requests in flight are merged:** eight views asking for the same playlist send one request.
- **A 429 starts one global cooldown** for `Retry-After` plus jitter, and for longer on repeated limits (exponential backoff with jitter, capped). During a cooldown Liquify **sends nothing**. Pages show cached content. A small pill says "Spotify is busy" with a countdown while something on screen waits for it (never when all there is to show is shown).
- **When the cooldown ends, a single probe request goes out first.** Only when it succeeds do the waiting requests follow, so a still-limited quota costs one request per cooldown, not a burst.
- **Recovery is automatic.** A page that couldn't load reloads itself when the service is reachable again. With no network, Liquify shows "Offline · showing saved content" and keeps working from the cache.
- **The UI asks less.** Search is debounced (450 ms, at least 2 characters) and cancels superseded queries. Pages load lazily and incrementally. Returning to a page you've seen sends nothing. Home's sections load independently, so one slow or limited section never blanks the others.
- **Token refresh is single-flight** and survives refresh-token rotation by other Liquify processes. Without that, a refresh race can make Spotify revoke the login.

Measured against a local mock of the Web API (`LIQUIFY_SPOTIFY_API`, accepted only for loopback addresses):

| Action | Requests |
|---|---|
| Cold start, Home with 5 Spotify sections | 7 |
| Typing a 13‑character search | 1 search (+1 "liked" check) |
| Opening Library → Albums after Home | 0 (cache) |
| Album page / artist page / playlist page | 2 / 3 / 3 |
| Opening the same album again | 1 (only the "liked" check) |
| Starting again with a warm cache | 0 |
| Back, back, Home | 0 |
| 25 s simulated rate limit while navigating | 1 request during the cooldown, then 1 probe; the page loaded by itself afterwards |

Settings → About shows this session's counts (sent, from cache, stale, shared, rate‑limited).

## Rendering and refresh rate

**Frame pacing.** On Wayland, Liquify draws a frame only when something changed. Before drawing the next frame it waits for the compositor's *frame callback*. KWin sends that callback when it's ready for a new frame on the output the window is on. Rendering therefore follows the display's real refresh rate, whether 60, 144 or 280 Hz. Liquify has no FPS cap of its own, and it never busy-waits or redraws while idle. When you move the window to a monitor with another refresh rate, the pacing follows by itself. Swaps are vsynced, so there's no tearing. On X11, Slint paces with a timer at the monitor's refresh rate.

**What the compositor decides.** On Wayland the compositor owns presentation. KWin stops sending frame callbacks to minimized or fully hidden windows, so they cost nothing. Adaptive sync (VRR) and the exact presentation time are also KWin's decisions. A client can't force more frames than the compositor presents, and Liquify doesn't pretend to.

**Measured in 5.1** with the Liquid Glass UI and the release build, on an RTX 2070 SUPER (NVIDIA 620.70). 144 Hz is a real 144 Hz monitor under KWin (Plasma 6, Wayland). The other rates are headless Weston (GL renderer) at fixed rates, since no 280 Hz display is attached. A local song was playing throughout. Each run is 17 animation bursts (three cycles of Search → Local → Settings → Now Playing → Queue → close → Home), excluding the cold first burst after launch. `p50` is the median time between frames.

| Refresh | Frames/s (all bursts) | Frame interval p50 / p95 | Missed refreshes | CPU per frame p50 / p95 |
|---|---|---|---|---|
| 60 Hz | 60.1 | 16.6–16.7 / 16.9–26 ms | 13 of 904 | 0.8–1.7 / 1.0–13 ms |
| **143.98 Hz (KWin, real monitor)** | **144.2** | 6.95 / 7.15–10.3 ms | 26 of 2181 | 0.8–1.3 / 0.9–5.0 ms |
| 240 Hz | 238.7 | 4.16 / 4.3–6.1 ms | 46 of 3635 | 0.7–1.2 / 0.9–3.2 ms |
| 280 Hz | 278.1 | 3.57 / 3.7–5.3 ms | 61 of 4221 | 0.8–1.3 / 0.9–3.0 ms |

The few misses are frames that build a new screen, such as Home's artwork or Now Playing's panel (7–14 ms of CPU, once per transition). The first burst after launch runs at 110–130 fps while textures and glyphs are created. Glass adds 1.2–1.6 ms (median) of GPU-inclusive frame time over solid surfaces (`LIQUIFY_FRAME_STATS=gpu`, 60 Hz). During continuous animation the GPU was 23.5 % busy on average (Liquify and the compositor together, at 60 Hz). Liquify uses about 90 MB of video memory.

**Earlier measurements (3.0, before the glass).** These numbers aren't an internal counter. They were cross-checked from the compositor's side: Weston's protocol log records every frame callback it sends after a repaint that presented Liquify's new buffer. Navigation animations were **presented** at 139–142 fps at 144 Hz and 263–270 fps at 280 Hz. The median and 95th-percentile intervals were one refresh at both rates. Building and submitting a frame takes about **1.0 ms** of CPU (95th percentile 1.2–2.5 ms), well inside even the 3.57 ms budget at 280 Hz. The first ~0.8 s after launch is slower, because textures, glyphs and shadows are created as Home fills in. Track changes occasionally miss a refresh while the new artwork's textures are uploaded.

**Why 3.0 holds high refresh rates.** Profiling (`perf`) showed most of the frame time going into creating GPU framebuffers, not drawing. In femtovg, Slint's renderer, the blur and layer textures behind backdrop blur were deleted after every frame. They were recreated on the next frame, and NVIDIA's driver busy-waits while setting up each framebuffer. Liquify ships a patched femtovg (`vendor/femtovg`, see [LIQUIFY-PATCH.md](../vendor/femtovg/LIQUIFY-PATCH.md)) that keeps recently used textures pooled across frames. The UI also follows rules that keep Slint's texture caches valid during animations:

- Shadows never animate their size, blur or colour. A hover cross-fades to a second, fixed shadow.
- Icons switch colour instantly and fade only their alpha. An animated tint re-colours the icon into a new texture on every frame.
- Opacity goes on the blurred element itself, never on a wrapper.

Rendering continuously at 144 Hz went from 81–112 fps (and falling) to a steady 144 fps, at 29 % of one core, with the GPU 21 % busy (Liquify and the compositor together; 13 % at rest). Track-change animations went from 53–59 fps to 140+ fps. Liquify uses 75–98 MB of video memory.

**Check it on your display:** run `LIQUIFY_FRAME_STATS=1 liquify` from a terminal. Every animation logs a line such as `frame burst: 252 frames in 1.74 s = 144.0 fps | interval ms p50 6.95 p95 7.50 …`.

## Measurements

**1.0.0** (release build, RTX 2070 SUPER, CachyOS, a hidden KWin 1400×900, a library of 72 files, signed out): first frame 395–401 ms after the start in three warm starts (536 ms in the one before them). At rest with the window open: PSS 165 MB, RSS 193 MB, no processor time at all between second 25 and second 50. On a 240 Hz output (239.91), two rounds of Search → Local → Settings → full player with the queue → close → Home: 2,375 frames in 10.1 s of animation = 235 frames/s, median interval 4.15 to 4.21 ms in each of the 12 bursts; the first burst after the start (150.8 frames/s) isn't counted. Made with `dev/bench`.


Measured for 5.1 on the development machine (CachyOS, RTX 2070 SUPER with NVIDIA 620.70, Plasma 6 Wayland) with the release build. The rows marked *real account* ran a real Spotify Free account's profile inside an isolated KWin session, with audio sent to a silent null sink. The other rows used an isolated profile. PSS counts shared pages proportionally. RSS also counts all shared library pages.

| Metric | Measured (5.1) |
|---|---|
| Idle RAM (Home, 10 s after start) | **RSS 156 MB · PSS 122 MB** (private 104 MB). 5.0: PSS 177 MB |
| RAM after browsing (pages, Now Playing, queue) | RSS 167 MB · PSS 132 MB |
| RAM while playing local FLAC | RSS 169 MB · PSS 133 MB |
| RAM, Spotify Free playback (*real account*) | Liquify **PSS 127–154 MB**. The Spotify engine adds **≈ 600–700 MB PSS** while playing (up to ~745 MB just after a start) and 0 once stopped |
| Startup to first frame | **0.33–0.36 s** (warm), 0.8 s on a cold start on the 144 Hz desktop |
| Idle CPU | **0.0 %**, and no redraws while idle |
| CPU while playing local audio | 4 % of one core with short test tracks, whose progress bar redraws often. A 3-minute song redraws every 180 ms |
| CPU while Spotify plays (*real account*) | Liquify **0.17 %** of one core. Liquify plus the engine's main processes: 0.2 % (Chromium's renderer process isn't counted there) |
| Frame rate | see [Rendering](#rendering-and-refresh-rate) |
| Spotify engine when not needed | **stopped** after the idle time. Live: switched to local music, closed by the idle reaper on schedule; gone after quitting (`pgrep`) |

Where the memory goes: Liquify's own heap is about 12 MB (heaptrack). The rest is mostly NVIDIA's OpenGL driver: about 28 MB of driver heap, plus its shared libraries, which RSS counts in full. Slint's glyph and texture caches and the decoded artwork on screen account for the remainder. The backdrop blur's offscreen textures cost about 22 MB, and *Reduce transparency* removes them. The 120/180 MB targets aren't met on this NVIDIA setup. The driver alone is a fixed cost that doesn't depend on what Liquify draws. On NVIDIA-only systems Liquify asks libglvnd for NVIDIA's EGL alone. Without that, libglvnd also loads Mesa and LLVM, which cost about 55 MB for nothing. Liquify skips this on hybrid-GPU machines, or if you set `__EGL_VENDOR_LIBRARY_FILENAMES` yourself.

## YouTube Music, and playing everything from it

`core/youtube/` talks to YouTube Music the way its own apps do, signed out (the approach is [limusic](https://github.com/SimoHypers/limusic)'s, written anew for Liquify): its web app's interface for search, pages and radio, and a client whose answers carry direct AAC addresses for the sound. A song is fetched in up to 8 parts at once into `~/.cache/liquify/youtube/`, starts once its first 128 KB are in, and plays on the same engine and queue as your local files.

With *Settings → Playback → Play everything from YouTube Music* on (the default since 0.2.1; `config::load_settings_at_start` switches it on once for older settings files), Spotify's songs take that road too. `Player::own` then says yes to them, so a Spotify list is Liquify's own queue and its tracks stay Spotify's (cover, heart, links, history). `YouTube::match_song` finds each one's video: its song search first (same title without release notes, an artist in common, within 4 s), then everything it has, with looser names. The match is kept in `matches.json`. Of 120 songs picked at random from a real library, 117 were in the song search, 2 more in the wider one, and 1 wasn't there; a search takes about 0.5 s. A song with no match plays on Spotify's player and the queue goes on after it. Measured on the development machine while playing: Spotify's hidden player takes 510 MB (PSS) and 5.3 % of a core, and with this on it doesn't run. On the phone, in the background: 2.8 % of a core.

**The account (0.3, 0.9).** Sign in takes the session the person's own browser has (`core/browsers.rs`): on Linux the default browser of the desktop, Chromium's kind (cookies under a key in KWallet or the Secret Service) or Firefox's, on Windows Firefox. Chrome and Edge there keep their cookies for themselves, and Liquify leaves that alone. It happens only after a press on Sign in, beside a sentence that says so. The store is copied to a private folder, only that service's domain is read, and the copy is deleted at once; names and counts may be logged, never values. No session there: the service's page opens in that browser and Liquify looks again every two seconds. No readable browser (the Flatpak, Chrome on Windows, a phone): a window as before (`playback/signin.rs`). Several profiles signed in: a menu asks which.

What `core/ytaccount.rs` keeps in `youtube-account.json` (mode 0600) is three cookies, `__Secure-3PSID`, `__Secure-3PAPISID` and `__Secure-3PSIDTS`. Requests are signed as YouTube's pages do (`SAPISIDHASH`). Liquify never asks Google to rotate them: the browser does that for itself, and two that rotate one session end each other's. A copy was still taken after three hours and three quarters without. Only `browse`, `like/*` and `account/*` are sent with them. Searches, `next` and `player` stay anonymous: thousands of Spotify songs are looked up by search, and none of that belongs in the listener's history. Renewed cookies (`Set-Cookie`) are kept, and after a 401 or 403 a page is read anonymously while the library says the session has ended.

**SoundCloud's account (0.9).** Its web token lives a day, and what renews it works once, so taking the browser's would sign the person out there. `core/scaccount.rs` therefore uses the browser's token one time, to ask SoundCloud for a sign-in of Liquify's own (the PKCE steps its sign-in page takes), and renews only that. If SoundCloud refuses, the day's token is used until it ends and Liquify says so. In a window, the page answers with a code for Liquify's own PKCE question, and no cookie is read. `LIQUIFY_SOUNDCLOUD=http://127.0.0.1:<port>` points every SoundCloud address at a stand-in (tests).

**SoundCloud's likes, and playlists (0.11).** SoundCloud answers every change (a like, a playlist) with 403 and the address of a bot check when it doesn't come from a browser that passed it; reading is untouched. Liquify doesn't try to get past it: the like is kept on this device (`only_in_browser` in `ui/hearts.rs`) and the message opens the song's page in the person's browser. For the same reason a SoundCloud song goes only into playlists kept on the device. YouTube Music takes both: `playlist/get_add_to_playlist` lists the playlists that are the account's own, `browse/edit_playlist` adds (`DEDUPE_OPTION_CHECK`: it asks back when the song is in there, which Liquify takes as "already in"), `playlist/create` is never sent twice.

**Staying up (0.3).** Every load has a number (`Player::turn`): whatever finishes after something else was picked is dropped, and what the audio engine still reports about the song before is ignored until the new one starts (`Inner::loading`). Download parts retry from where they stopped for about half a minute, then the song is reported as cut (`LocalEvent::Cut`) and goes on from there once all of it is in. The output reports its own death (cpal's error callback); it is opened again once a second for a minute, and a song that was about to start waits for it. Seeks are made on the decoder before it joins the output: rodio's own seek waits for the output thread, for good when that is gone. WirePlumber pauses players whose device vanished (over MPRIS); that pause stands.

**Wrapped (0.3).** The `history` table keeps the time listened (`ms`, written every 30 s and at a pause) with each play; `core/wrapped.rs` counts from it. Nothing is reported to Spotify: plays that happened elsewhere are Liquify's to count, not streams to claim there.

## Spotify Free playback

**Why a built-in engine.** Spotify serves Free-account audio only to its own players. Every outside route needs Premium (librespot, the Web Playback SDK, the Web API's player endpoints, Spotify Soloist). The alternatives mean defeating Spotify's DRM (PlayPlay, Widevine outside a browser) or playing Free audio without Spotify's ads. Liquify does none of those. The full investigation, with sources, is in [docs/RESEARCH.md](RESEARCH.md) and [docs/SPOTIFY.md](SPOTIFY.md). The legitimate route is Spotify's own web player, which plays Free accounts with ads. Liquify runs it as its playback engine for Free accounts.

**How it works**
- `liquify-player` (`player/`, about 300 lines of C++) hosts Spotify's web player in Qt WebEngine. It uses Google's Widevine module, downloaded and checked the way Firefox does it. It runs on Qt's **offscreen** platform, so no window ever appears on your desktop.
- Liquify talks to it over a pipe, one JSON message per line. A small in-page bridge (`player/bridge.js`) reads the player's state:
  - the Media Session metadata;
  - the player's own play/pause button;
  - the now-playing area (album and artist links, ad label);
  - which skip and seek controls Spotify currently allows.

  It drives the player through the page's own `playerAPI` (what its buttons call), found in the page's React tree; media keys, a row's own play button and the shuffle and repeat buttons are the way when a new version of the page hides that. It never touches skip limits or entitlements. Ads are left alone unless you switch the ad blocker on (see What's new in 5.3).
- **Starting a song** (bridge.js `begin`, `sendStart`, `followStart`): one call names the list, the row or the song, the position and shuffle, for this device. The page's own call names no device, so with music on another device Spotify brought *that* song over first and it was heard here for 0.6 s to several seconds. Starts go out one at a time and only the latest pick counts; everything is muted from the click until the player's state says that the song asked for is in. A row holding another song by now is asked for by the song. A refusal without a connection waits for the connection (up to 90 s) and never brings the old song back; a refusal with one means Spotify hasn't got the song, and YouTube Music plays it. Without `playerAPI`, Liquify opens the list inside the player and presses the row's play button.
- **Lists Spotify has no name for** (search results, a list sorted or filtered in Liquify) go along as their songs (up to 500 around the one picked), as the page does for its own lists of loose songs. Before, only the song picked was sent, and Spotify's own suggestions followed while Liquify showed the list's next row.
- **What comes next** is read from the player's queue (`upnext`): also shuffled, with songs queued on another device, and after the list's end. So Next, a swipe and Up next show what will play. Before, Next showed the list's next row for up to 8 s whatever Spotify's order was.
- **Next and Previous** pressed quickly are counted and made in one go (bridge.js `walk`): Spotify loses a press while the one before is on its way (four presses moved two songs). Songs only passed are not heard.
- **No answer**: a start or a Play that nothing came of is watched (`watch_start`): asked once more, then Spotify's player starts afresh and plays on from there. A page can be deaf to Play for good, seen after a phone had frozen Liquify while the page was talking to Spotify.
- **Shuffle and repeat** are set and read through `playerAPI`, and tried again quietly for a few seconds while the page changes songs (its button is missing then, which used to be reported as "Spotify is not accepting shuffle right now").
- **Identity:** the track playing is read from the page, or from the list Liquify started, matched in order. That gives Liquify the heart, album and artist links and "Up next".
- **Lifecycle:** the engine starts on the first Spotify play and stops after the idle time set in Settings → Spotify (5 minutes by default). Where it was is kept: play starts a new engine that plays on from there (bridge.js `resume`: Spotify's page restores its last session by itself; that song is sought to Liquify's position and played, or, when Spotify restored another one, Liquify's song is asked for directly, at its position). If the page crashes, or Android ends its process, it loads again and the song goes on from where it was (at most 3 times in 5 minutes). A cold resume takes ~10–11 s (measured live: the page boots in ~5 s, restores the session ~2.5 s later, and the first seek or play then loads the song's audio in ~3–4 s). So when you come back to Liquify (the window gets the focus or the pointer), the engine starts ahead of play and seeks the restored song while paused, which loads it: play then starts in ~0.3 s. Pre-warm also starts a player that isn't running at all (Liquify just opened, or nothing played yet): a cold first song took ~11 s, ~7.6 s of it the page booting and restoring Spotify's session; on a running player a song starts in ~3.5 s (measured live; readying the restored song first doesn't speed up another one: 4.8 s). A start right after the page loads waits for that session restore, which otherwise undid it. A pre-warm nothing played stops again after the idle time, and the next waits 15 minutes. If Spotify restored another song (played on another device since), Liquify shows that one and play continues it. It also stops when Liquify quits (parent-death signal plus closed pipe), or when you sign out (which also clears its Spotify sign-in). Local music and Spotify never play at once: starting one pauses the other.
- **Sign-in:** the engine keeps Spotify's own web sign-in. If Spotify ever asks again, Liquify shows "Spotify asks you to sign in once" with a **Sign in** button. Spotify's sign-in page then opens on screen, and the engine goes back to headless as soon as Spotify reports you signed in.

**Verified on a Free account** (20 November 2026). These ran through Liquify itself in a nested KWin session, driven by Liquify's own MPRIS controls. Audio went to a silent test output and its level was measured each second.

| Check | Result |
|---|---|
| Account | Spotify reports `free`; Liquify shows "Spotify Free" |
| Start row 101 of a 256-song playlist (as a click does) | "Death Is No More" (the exact track at row 101) playing after ~7 s |
| Full length | still playing at 35.9 s, with continuous sound; a 24-minute session (see below) |
| Pause / resume | Paused, then silence; Playing again from 42.4 s, sound back |
| Seek +90 s | 42 s → 134.5 s |
| Next / previous | row 102 "Shadows"; previous restarted it (Spotify's rule after 3 s) |
| Volume 0.3 → 1.0 | sound level 550 → 15 → 745 |
| Quit, restart Liquify, play another row | engine gone with Liquify; the new row played without signing in again |
| Idle shutdown (1 min, for the test) | engine stopped on its own after the pause |
| Spotify app / extra browser | none running; the engine is `liquify-player` and its WebEngine processes only |
| Ads | see "Ads" below |

**Ads.** Detecting an ad uses Spotify's own markers: the now-playing area's "Advertisement" label, its ad link and ad subtitle, the like/dislike-ad buttons, no album or artist links, and disabled skip buttons. Seen live in November 2026, an ad's audio is an MP3 from `adstudio-assets.scdn.co/mp3/` played in its own media element, and an ad break is usually two 30-second ads. With the ad blocker off, ads play as Spotify sends them. With it on, they're swapped for silence and over in about 2 s (see What's new in 5.3).

**Memory** (PSS of the engine and all its processes, release Liquify, Qt WebEngine 6.14):

| | Before 5.0 (opt-in web player) | 5.0 engine |
|---|---|---|
| Loaded, nothing playing | ~730 MB | 551–592 MB |
| Playing | ~730 MB | 616–671 MB |
| CPU while playing | – | 0.3–0.5 % of one core |
| Not playing for the idle time | running | **0 MB** (stopped) |

What was tried, and why it stopped there:
- **Starting on a page without artwork** saves ~60–110 MB: Spotify's Home is never built.
- **Leaving the album or playlist view after each start** gives back ~130–220 MB.
- **Hidden-only rendering:** there's no GPU process, and no painting while playing.

The rest is the floor for Chromium plus Widevine:
- **The Widevine module process** is 81–89 MB.
- **About 250 MB is shared library code** (Qt WebEngine mapped into each process). It's counted per process but shared with the system page cache.
- **Spotify's app itself** is about 180 MB, with a 78 MB JavaScript heap.

These made no measurable difference: V8 "lite mode", a smaller V8 young generation, and Chromium's low-end-device mode. Two things would save more, but Liquify doesn't do them:
- **Turning off Chromium's sandbox** would save ~40 MB, but would expose your session to the third-party ad scripts the page runs.
- **Blocking images** would also block Spotify's display ads. On Premium (no ads) the page loads no pictures since 6.0.1: 20–40 MB less while a list page is up.

Since 6.0.1 (measured on an isolated profile, then live): no GPU in the engine (`--disable-gpu`, and Qt's offscreen platform without GLX, so no graphics driver is loaded: −13 MB in Chromium, −22 MB in Qt), one raster thread, and no `HardwareMediaKeyHandling` (Chromium's own MPRIS player, a duplicate of Liquify's). The page boots no slower (2.5 s logged out, against 2.7–3.6 s before). Freezing the page while paused (`QWebEnginePage::LifecycleState::Frozen`) saved 4 MB, so it isn't used. Discarding it frees the renderer and the Widevine process (~250 MB) but a wake costs the same page boot as a new engine, so the idle stop ends the whole engine instead. Live, Premium through the web player: 487 MB with the page loaded, 524 MB playing; 0 MB once stopped.

## Liquid glass that flows, the window, crossfade, slowed + reverb (0.4)

- **Flowing glass**: a `GlassMaterial`/`GlassSurface` takes up to two more shapes (`join-a-*`,
  `join-b-*`, from its origin) and `join-smooth`; the renderer draws them as one body whose outline
  is their smooth minimum (vendor/femtovg LIQUIFY-PATCH.md). Used by `WindowControls` (three
  circles, merged at rest, parted under the pointer), the player bar (the message, `toast`, is a
  shape of the bar's glass while it rises and sinks: its own GlassSurface draws no glass then),
  and `ContextMenu` (grows from a 36 px drop). Tabs and the sidebar don't use it (tried: a drop
  left behind on every switch read as noise); their lens glides on a soft spring. Reduce Transparency keeps the old solid
  cards. Launch: `State.launched` is false for 90 ms, then the glass springs into place (`boot`).
- **The window** (Linux, not maximized): transparent with a 36 px rounded, clipped root and a rim;
  KWin's shadow through `org_kde_kwin_shadow` (window_glass.rs `ShadowTiles`, eight tiles cut from
  one image, nothing under the window) and, with the translucent window, the blur in the same
  shape; `ui::frame` sets them when the window's state changes. Windows keeps DWM's corners.
  Minimize goes straight to winit: Slint keeps a minimized flag that Wayland never clears.
- **Moving the window**: a grab bar (progressive blur + tint + handle, 30 px) and the title row's
  empty parts (a TouchArea beneath the page: the page's Flickable lets mouse presses through, as
  `mouse-drag-pan-enabled` is false by default in the vendored compiler). `State.maximized` comes
  from winit on each resize: Slint's own flag is updated after the event hook, so it lagged.
- **Mini player in front**: Wayland has no request for it; on KDE `system/keep_above.rs` loads a
  one-line KWin script (window by pid or app id) through `org.kde.KWin /Scripting`.
- **Hearts at start**: `liked_cache` is seeded from the stored Liked Songs collection (metastore),
  which `collection_write` keeps current; `library_contains` (often 429) is asked only for the rest.
- **Crossfade**: `local.rs` `blend_into` starts the next file on a second rodio player
  `crossfade_seconds` before the end (at most a third of a short song); the fades are inside each
  stream (`FxSource::fading_in`, `SourceCtl::fade_out`), an equal-power curve on an eased clock,
  so nothing depends on the engine's 200 ms tick. Test: `live::crossfade_overlaps_the_songs`
  (recorded in the sealed box: equal power, −3 dB each, at the middle).
- **Slowed + reverb**: `FxSource` reads the decoder at `speed` with Catmull-Rom interpolation (speed
  and pitch together) and runs a Freeverb-style stereo reverb (8 combs, 4 allpasses, pre-delay,
  low/high cut on the wet send, RT60 → feedback). The position is the song's own
  (`SourceCtl::pos_ms`, frames read), and `NowPlaying::position_now` interpolates at
  `dsp::speed()`. Off Linux the Room/Hall/Arena reverb is the same engine.
- **Discord**: system/discord.rs, the local RPC socket (or pipe), SET_ACTIVITY type 2 with
  `status_display_type` 2; checks once a second, sends only on a change (Discord takes ~5 per
  20 s), looks for Discord every 15 s while it isn't there.

## Covers on a strip, songs lent out, playlists from anywhere (0.8)

- **Covers** (`src/ui/covers.rs`, `ui/covers.slint`): the playing song's cover and the ones either
  side are tiles on a strip. A tile belongs to one song for as long as it can be seen: its picture
  may get sharper, never another song's. A change of song, or a finger, only moves the strip. What
  lies on either side comes from `Player::neighbors`, and the covers further on are fetched ahead.
- **A song Liquify can't play itself** (YouTube Music doesn't have it) is lent to Spotify's player,
  or to YouTube Music's page (`StandIn::own` in `playback/fallbacks.rs`). Liquify's queue stays in charge:
  order, shuffle, repeat, Next and Previous are its own, and it takes the song back before anything
  else plays. Spotify's page is told the song stands `alone`, and pauses it 150 ms before its end
  (`bridge.js`, `endAlone`), or the first notes of Spotify's own next pick would be heard.
- **Playlists on the device** hold files by their row in the library (`playlist_tracks`) and every
  other song as it is (`playlist_songs`, JSON); both share one order.
- **Without a connection** (`src/ui/net.rs`): any answer from any source counts as online. While
  offline, and someone is looking, it's tried every 4 s; pages that couldn't load then load again.
- **Search on Spotify** waits 0.9 s for it, then takes whoever answers first, Spotify or YouTube
  Music (`first_found` in `src/ui/pages/search.rs`).
- **Fonts** are mapped from their file, not read into memory (`vendor/i-slint-common`), and the
  bundled one has only the cuts Liquify draws with (13.2 → 2.9 MB).
- The phone's own shell, its glass and its graphics: [ANDROID.md](ANDROID.md).

## Languages, radio, backups, lists of their own (0.11)

- **Languages** (`src/core/lang.rs`, `lang/*.po`): English stays in the code. The interface's texts
  are marked `@tr` and looked up through a hook in the vendored Slint; what the Rust side says is
  turned where it's shown (`ts()` in `src/ui/mod.rs`), and a text with names in it is recognised by
  what stands around them. `dev/lang.py` collects the texts. Written from the right, every item sits
  mirrored in its parent (`vendor/i-slint-core/mirror.rs`), so the `.slint` files know nothing of it;
  `Ltr` keeps the direction of a player's buttons and time line.
  [How to add one](TRANSLATING.md).
- **Radio** (`src/core/radio.rs`): stations come from the open Radio Browser directory. A station
  plays through Liquify's own engine as a song without an end: what comes goes into half a megabyte
  of memory, the names in between it are taken out (ICY), and nothing is written to the disk. Paused,
  its connection closes. Gone quiet, it's tuned in again 6 times within about a minute. HLS stations
  (a tenth of the popular ones) are left out.
- **Backup** (`src/core/backup.rs`): one JSON file. Restoring adds in one transaction and is safe to
  do twice; files are found again by their path, or by title, artist and length. Settings about this
  one device stay out of it, and sign-ins always.
- **Smart playlists** (`src/core/smart.rs`) are queries on the history and the library, made when
  they're opened, with IDs below zero.
- **Louder than 100 %** (`src/playback/louder.rs`, `player/louder.js`): the volume's cubic curve goes on
  to 150 (+10.6 dB) and a look-ahead limiter (5 ms, both sides alike, two speeds of letting go) keeps
  the peaks 1 dB below full scale. It sits where the sound leaves: Liquify's output stream, around
  librespot's sink, and at the end of the web players' pages as an AudioWorklet. YouTube Music's page
  allows none (its content rules), so there it's the browser's compressor. The desktop's effects run in PipeWire, after
  it, and get the room their preamp leaves open. A phone's volume ends at 100, the rest is added in
  Liquify. At 100 % samples pass bit for bit, 5 ms later (`heard()` knows).
- **ListenBrainz** (`src/core/listens.rs`) is fed from the history, which knows how long each song was
  heard, so plays without a connection follow later and none is sent twice. A file's path never goes.
- **Mini players** (`ui/mini-layouts.slint`): one table of layouts, each with its size; Settings draws
  its pictures of them with the same components. They keep their window's buttons off the player's
  (test: `every_mini_player_layout_keeps_its_buttons_inside`).
- **Ending**: a session that ends (SIGTERM) or a desktop that goes away saves the song's place and
  the time it was heard, as Quit does.

## Architecture

```
src/
├── core/        no UI code
│   ├── config.rs        settings.json + secrets.json (0600)
│   ├── spotify_api.rs   OAuth PKCE login, single-flight token refresh, the request manager
│   │                    (cache, coalescing, pacing, global cooldown, probe, stale-while-revalidate)
│   ├── native.rs        browse-only librespot session: Spotify client endpoints → Web-API-shaped JSON;
│   │                    revision-consistent playlist snapshots, sorted collections
│   ├── metastore.rs     SQLite: playlist snapshots (ordered), song/album/artist details, collections, queued edits
│   ├── writes.rs        queued library/playlist edits: optimistic, persistent, rate-limit aware
│   ├── webcache.rs      SQLite response cache (pruned after 30 days)
│   ├── catalog.rs       typed Spotify calls (home, search, album, playlist, artist, library edits)
│   ├── model.rs         Track / Card / Art types + JSON parsing
│   ├── library.rs       local library (SQLite, lofty tags, incremental scan, import, playlists, history)
│   ├── art.rs           artwork: fetch → disk cache → decode/downscale off-thread; blurred backdrop + palette
│   ├── lyrics.rs        LRCLIB + LRC parsing (incl. word-timed LRC)
│   └── devices.rs       PipeWire sinks (pw-dump)
├── playback/
│   ├── mod.rs           one controller → NowPlaying snapshot (tokio watch) + notices; its parts:
│   │                    start.rs, own.rs, fallbacks.rs, spotify_reports.rs, around.rs, controls.rs, order.rs, saved.rs
│   ├── local.rs         audio thread: Symphonia → rodio, gapless queue hand-over, native rate
│   ├── level.rs         the same loudness for every song: ReplayGain tags, or BS.1770 measured once
│   ├── queue.rs         order, shuffle, repeat, up-next
│   ├── spotify_engine.rs librespot Spirc (Premium) / web-player route (Free), reconnect, idle reaper
│   ├── webplayer.rs     liquify-player process bridge (JSON over stdin/stdout)
│   └── widevine.rs      Google's Widevine module via Mozilla's update service, SHA-512 verified
├── system/
│   ├── mpris.rs  tray.rs  notify.rs  sleep.rs  portal.rs  instance.rs   (all zbus on the shared runtime)
└── ui/                  Slint glue: navigation, lazy artwork, page loaders (pages/), now playing, callbacks (actions/),
                         net.rs (status pill, auto-reload after a cooldown)
ui/*.slint               the interface: glass materials, motion vocabulary, pages, player, lyrics, queue, mini player
vendor/femtovg/          femtovg 0.28.0: transient textures pooled across frames + the Liquid Glass pass (LIQUIFY-PATCH.md)
vendor/i-slint-*/        Slint 1.19.0 compiler/core/renderer: the glass-* properties (LIQUIFY-SLINT-PATCH.md)
player/                  liquify-player (headless Qt WebEngine engine for Spotify Free) + bridge.js + tests/
```

**Threads:** UI (Slint) · tokio runtime (2 workers, capped blocking pool) · one audio thread · a process-launcher thread (child processes are started from a thread that lives as long as Liquify, so `PR_SET_PDEATHSIG` only fires when Liquify exits) · librespot's threads (Premium only).

**Glass.** A `glass-material` element is drawn by `Canvas::glass_rect` in the vendored femtovg: one fragment shader evaluates Glass-HQ's material per pixel (the continuous-corner distance field and normal, refraction along the normal, the frost and fill blurs, tone curve, tint, rim light, specular lobes and the press glow). Clear glass reads a copy of the screen in its single draw. Regular glass copies its footprint at half resolution and blurs it once, and the wider fill blur is a ring of taps over that in the shader. One copy of the screen per frame serves every surface whose area nothing has drawn over since.

The window background is the playing cover, blurred and colour-graded once in Rust into a 96×96 texture. The GPU scales it to fill the window and cross-fades it between tracks. A static screen costs nothing to redraw. The optional *Translucent window* setting asks KWin to blur your desktop behind Liquify (`org_kde_kwin_blur` through winit).

**Playback ticks.** While playing, the progress bar updates about once per pixel of movement (duration/1000, 50–500 ms; ≤ 100 ms with synced lyrics), and never while the window is hidden. Each tick is one redraw.

## Build & install

```bash
cargo test --lib --no-run && dev/box.sh cargo test --lib --offline   # unit and interface tests, sealed off (no sound, no network)
cargo build --release
cmake -S player -B player/build && cmake --build player/build   # the Spotify engine (liquify-player)
python3 player/tests/drive_bridge.py player/build/liquify-player # the engine's offline bridge tests
```

Packages:

- **Flatpak** (every distribution): `packaging/flatpak/io.github.Abbas_AG.Riffle.yml`, built with `org.flatpak.Builder` (see the comment at its top).
- **Arch Linux**: `cd packaging/arch && makepkg -f && sudo pacman -U liquify-*.pkg.tar.zst` after `cargo build --release`. `packaging/arch/repo.sh` makes the list (`liquify.db`) that turns a release on GitHub into a repository for pacman.
- **winget** (Windows): `packaging/winget.sh` writes the files for a pull request to microsoft/winget-pkgs.

Dependencies for a native build: Rust ≥ 1.88, `fontconfig`, `libxkbcommon`, `wayland`, `libglvnd`, `alsa-lib`, `libpulse`, and the Inter font. The Spotify engine needs Qt ≥ 6.8 with Qt WebEngine. PipeWire (`pw-dump`, `pw-cli`, `pipewire`) for device choice and sound effects.

Diagnostics: `LIQUIFY_FRAME_STATS=1` logs frame timing per animation. `RUST_LOG=liquify=debug` logs request-manager decisions, but never tokens. `RUST_LOG=liquify::playback=debug` logs the engine's reports, and each shuffle/repeat press with the labels it went through. The ad blocker's steps (ad start/end, swaps, stalls) log at info level. `examples/native_check` checks the native browse layer against a signed-in account (counts only).

## Files

Paths for a native install; the Flatpak keeps the same layout under `~/.var/app/io.github.Abbas_AG.Riffle/`.

| Path | Contents |
|---|---|
| `~/.config/liquify/settings.json` | preferences |
| `~/.config/liquify/secrets.json` | Spotify refresh token (mode 0600, never logged) |
| `~/.local/share/liquify/library.sqlite3` | local library, playlists, play history, lyrics cache |
| `~/.local/share/liquify/librespot/` | Premium playback credentials |
| `~/.local/share/liquify/webplayer/`, `widevine/` | the built-in Spotify engine's profile (its Spotify session) and Google's Widevine module |
| `~/.cache/liquify/` | artwork (≤ 200 MB), Web API cache, Spotify audio cache (Premium, size in Settings) |

## Known limitations

- **Spotify's catalogue search can still need the shared Web API quota.** When it's exhausted, search shows library, browsed and YouTube Music matches and catches up by itself, and a new playlist or name waits in the queue ("N changes waiting"). Browsing isn't affected.
- **Removing a song that appears more than once** in a playlist is refused, because Spotify's public interface removes every copy at once.
- **Premium playback paths are untested live** (the test account is Free). That includes starting a duplicated song at its own position.
- **The first ~0.8 s after launch animates below the display rate,** while Home's textures, glyphs and shadows are created.
- **Glass costs GPU time.** It's used only on floating and chrome surfaces, 1.2–1.6 ms per frame in total on an RTX 2070 SUPER. *Reduce transparency* turns it off.
- **Glass-HQ's React components don't run in Liquify.** Its material is ported into Liquify's renderer, and its components are re-implemented natively under the same names (see 5.1). That library's own WebGPU path, diagnostics and counters therefore don't apply. Liquify's equivalent is `LIQUIFY_FRAME_STATS`.
- **Spotify's player sometimes undoes a start** as it settles it. Liquify presses play once more when it can tell the new song was undone. It never presses play before the new song shows, so a slow start can't resume the previous song.
- **Spotify Free plays through Spotify's own web player** (the built-in engine). It needs Qt WebEngine and Google's Widevine module, and uses ~600–670 MB while playing. Adding to Spotify's queue isn't offered on Free in Liquify yet ("Up next" shows what Spotify plays next from your list). Liquify depends on the web player's page structure and shortcuts, which Spotify can change. The ad blocker in particular depends on where Spotify serves ad audio from: uBlock Origin's own rules for it changed twice in 2025–26.
- **Spotify's first play after it restores a session is slow** (4–5 s when the song you click is the one it had loaded): that's Spotify's player, not the engine.
- **The shared Web API quota was exhausted throughout the 3.0 live test** (`429`, `Retry-After` 37–59 s on every request). That's why 3.1 moved browsing to the native session. A cold-cache 3.1 start in the same conditions loaded Home with 0 Web API requests.
- **Native browsing uses Spotify's internal client endpoints,** as librespot does for playback. They aren't a documented public API and may change. Liquify falls back to the Web API when they fail.
- **A song from YouTube Music, SoundCloud or a file is looked up on Spotify** (a like there, a Spotify playlist, a Jam) as the list a search plays (`context-resolve/v1/spotify:search:…`, `catalog::find_song`), since the Web API's `/search` mostly answered `429`. Only the same recording counts.

## Licenses

Liquify is MIT. The UI toolkit Slint is used under its Royalty‑free Desktop license (attribution under Settings → About). The vendored femtovg is MIT/Apache‑2.0. The Liquid Glass material is ported from Glass-HQ's liquid-glass (MIT; its licence ships as `/usr/share/licenses/liquify/LICENSE-liquid-glass`). Spotify is a trademark of Spotify AB, and Liquify isn't affiliated with Spotify.
