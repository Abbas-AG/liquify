# Liquify: notes for coding agents

A native music player (Rust + Slint): local files, Spotify, YouTube Music and SoundCloud, on Linux,
Windows and Android, from one source. Android calls the library (`src/lib.rs`), the desktop binary
(`src/main.rs`) calls `run_desktop`. How it works in depth: `docs/TECHNICAL.md`; the phone:
`docs/ANDROID.md`; Windows: `docs/WINDOWS.md`; themes: `docs/themes.md`; Spotify: `docs/SPOTIFY.md`.
Read the file you change plus the one or two named here for its subject, not the whole tree.

## Where things are

| Folder | |
|---|---|
| `src/core/` | data and services, knows nothing of the interface |
| `src/playback/` | `Player`: one controller over the engines, and the engines |
| `src/ui/` | Rust side of the interface: callbacks, page loaders, models. UI thread only |
| `ui/*.slint` | the interface itself. `ui/state.slint` (global `State`) is the contract between the two |
| `src/system/` | desktop integration: MPRIS, tray, notifications, updates, Discord, Windows shell |
| `player/` | liquify-player (Qt WebEngine, no window): Spotify's web player for Free accounts; `bridge.js` Spotify, `ytm.js` YouTube Music, `sc.js` SoundCloud |
| `relay/` | the Jam relay (Cloudflare Worker) and its tests |
| `vendor/` | patched Slint (`LIQUIFY-SLINT-PATCH.md`), femtovg, librespot-core, android-activity; why: comments in `Cargo.toml`. Avoid touching |
| `dev/`, `packaging/`, `android/` | test and bench scripts; Arch, Flatpak, Windows; the APK build |

**src/playback/** `mod.rs` types (`NowPlaying`, `Notice`, `Inner`, `Player`) and plumbing · `start.rs`
play a list, row, link · `own.rs` songs on Liquify's own engine, what follows, the radio after a list ·
`fallbacks.rs` a song that can't play where it should · `spotify_reports.rs` what Spotify's player says,
watching a start · `around.rs` neighbours, Up next, swipes, getting ready ahead · `controls.rs` play,
pause, next, seek, volume · `order.rs` shuffle, repeat, queue edits · `saved.rs` queue kept on disk ·
`queue.rs` the queue itself (pure, well tested) · `local.rs` audio thread (rodio) · `ahead.rs` decoding on
its own thread · `dsp.rs` effects, fades · `effects.rs` PipeWire effects · `level.rs` loudness ·
`output.rs` device · `spotify_engine.rs` librespot or web player · `webplayer.rs` the hidden player
process · `ytmusic.rs` YouTube Music's web player · `elsewhere.rs` other places for blocked songs.

**src/core/** `youtube/` (`mod.rs` client and calls, `pages.rs` home/search/lists/radio, `matching.rs` which
video is this song, `audio.rs` addresses and downloads, `stream.rs` files still downloading and who gets
the network first, `kept.rs` downloads the user keeps, `parse.rs` JSON) · `soundcloud.rs` · `native.rs`
Spotify browsing over its client protocol · `spotify_api.rs` login and Web API · `catalog.rs` typed
Spotify pages · `browsers.rs`, `ytaccount.rs`, `scaccount.rs` accounts · `library.rs` local music, history (SQLite) · `config.rs` settings · `model.rs` `Track`,
`Card`, `Art` · `art.rs` covers · `likes.rs`, `writes.rs` · `jam.rs` · `recommend.rs` · `wrapped.rs`.

**src/ui/** `mod.rs` `Ctx` (all interface state) and helpers · `startup.rs` builds the window · `lists.rs` song
and card models · `artwork.rs` covers in lists · `navigate.rs` · `pages/` one file per page · `actions/`
the callbacks: `play.rs`, `menus.rs`, `settings.rs`, `signin.rs`, `accounts.rs`, `pairing.rs`, `window.rs`, `sleep.rs` ·
`nowplaying.rs` keeps the interface in step with `NowPlaying` · `interaction.rs` intents: a button shows
what was asked until the engine confirms · `covers.rs` the cover strip · `phone.rs` · `jam.rs` · `hearts.rs`,
`liked.rs` · `themes.rs` · `jobs.rs` downloads · `test_hooks.rs` · `ui_tests.rs`.

**ui/** `app.slint` window and desktop shell · `sidebar.slint`, `player-bar.slint`, `now-playing.slint`,
`mini-player.slint` · `pages.slint` only re-exports `pages/*.slint` · `phone.slint` phone shell and sheets,
`phone-pages.slint` its pages · `components.slint` rows, cards, buttons · `glass.slint` glass and controls ·
`looks.slint`, `skins.slint`, `theme.slint` themes · `panels.slint` queue and lyrics · `jam.slint`, `hearts.slint`.

## How a song gets played

1. A click calls a `State` callback; `src/ui/actions/play.rs` turns it into `Player::play_index`
   (a row) or `play_list_as` (a page's Play and Shuffle).
2. `start.rs`: `play_list` asks `Player::own`: local files, YouTube Music, SoundCloud, and all Spotify
   songs when `youtube_all` is on (the default) go into Liquify's own `Queue`; the rest goes to
   Spotify's player (`play_on_spotify`), which then owns the order.
3. `own.rs` `load_own`: a file or cached song starts at once, else `YouTube::song_audio` finds the match
   (known → YouTube Music → SoundCloud) and streams it while it downloads. `turn` numbers each
   request: always check `wanted(turn, t)` after an await.
4. Nothing found: `fallbacks.rs` (Spotify's player, then the hidden web players, then skip).
5. `on_local` hears from the engine; `publish()` sends `NowPlaying`; `src/ui/nowplaying.rs` shows it.

## Other subjects

- **Sign-ins**: Spotify `actions/signin.rs` + `core/spotify_api.rs`. YouTube Music and SoundCloud
  `actions/accounts.rs` (steps, words) → `playback/signin.rs` (browser's session or a window) →
  `core/browsers.rs` (reads ONE service's cookies from the default browser), kept by `core/ytaccount.rs`
  and `core/scaccount.rs`. Rows `ui/pages/accounts.slint`. Phone by QR `actions/pairing.rs` + `core/pairing.rs`.
  Never rotate Google's cookies or use the browser's SoundCloud refresh token: that signs the person out there.
- **Queue**: own songs `playback/queue.rs`; Spotify's lists `Inner::list` / `web_list`; panel `ui/panels.slint`.
- **Shuffle**: `Queue` keeps the list, suggested songs and the radio apart (`Origin`); what's mixed in is a
  `Mix`, kept in the settings (`shuffle_mix`): `Player::set_mix`, `suggested`, `mixes` in `playback/order.rs`,
  the menu in `actions/play.rs`. The radio after a list: `radio_after` in `own.rs`, setting `keep_playing`.
- **Jam**: `core/jam.rs` (what's sent, `Follower` keeps a guest beside the host), `src/ui/jam.rs`,
  `ui/jam.slint`, `relay/worker.js`. The host's Liquify decides everything; the relay passes `state` on
  whole, so a new field in `Playing` needs no relay change (older versions ignore it, and must keep
  working: test with a released build). A guest's own play, skip or list goes through `jam::control` /
  `jam::taken`; every way to add a song through `jam::add`, answered in `Playing::answers`.
  `LIQUIFY_JAM_RELAY` points at a local relay (`npx wrangler dev`, then `relay/test.mjs`).
- **Hearts**: `core/likes.rs`, `src/ui/hearts.rs`, `src/ui/liked.rs`, `ui/hearts.slint`.
- **Phone shell** (`State.phone`): `ui/phone.slint`, `ui/phone-pages.slint`, `src/ui/phone.rs`,
  `src/android.rs`; Java in `packaging/android/java`. Tablets use the desktop shell.
- **Settings**: `core/config.rs` `Settings` → `actions/settings.rs` → `ui/pages/settings.slint` (the phone shows
  the same page).

## Commands

```sh
cargo test --lib --no-run && dev/box.sh cargo test --lib --offline [filter]   # sealed: no sound card, no network
NET=1 dev/box.sh cargo test --lib -- --ignored --exact <one test>   # a live test, one at a time
dev/look.sh 'settings@2500,snap:/tmp/a.png@4500,quit@5000' 1400x900   # the program, hidden; steps: test_hooks.rs
dev/look.sh 'state:touch@1000,…' 420x860                # the phone's layout on the PC
cargo build --release                                    # then: cd packaging/arch && makepkg -f
android/build-apk.sh …                                   # docs/ANDROID.md
packaging/build-windows.sh out.exe                       # docs/WINDOWS.md
```

A release changes the version in `Cargo.toml`, `packaging/arch/PKGBUILD`, `packaging/android/AndroidManifest.xml`
(also `versionCode`) and the Flatpak metainfo, and adds to `CHANGELOG.md`. Only release, push or
publish when the user says so.

## Hard rules

- **Never make a sound.** Whatever can play runs in `dev/box.sh`. Volume 0 or a null sink isn't enough.
- **No bursts at YouTube Music** (or Spotify, SoundCloud): `--ignored` with an empty filter runs every live test
  at once, and YouTube Music then refuses searches for 15 minutes.
- **`makepkg` only wraps `target/release/liquify`**: build first, or an old program is published.
- **A theme behaves exactly like the thing it's named after** (motion, sizes): look up the original's numbers.
- Texts are short, plain English. No em dashes, no exclamation marks, no sparkles or glow.
- Never log or print cookies, tokens or passwords. No faking a country, no getting around DRM.
- Don't quit or restart the user's running Liquify; test copies use `LIQUIFY_INSTANCE` and their own XDG folders.

## Traps

- Code under `cfg(target_os = "android")` and `cfg(windows)` isn't compiled by the PC build: grep for every
  name you rename or move.
- `with(|c| …)` gives `None` when the context is already borrowed; `on(…)` runs later instead. Never call
  back into the interface expecting `with` to work inside `with`.
- Every HTTP client comes from `http_client_builder()` (`src/lib.rs`): its resolver (`core/net.rs` `Twice`) is what
  makes a stalled connection start a second one after 300 ms. A plain `reqwest::Client` waits 1 to 7 s.
- Spotify's server order: `core/native.rs` `nearest()` for browsing (kept in the cache folder's `spotify-region`,
  used by the patched `vendor/librespot-core/src/apresolve.rs`), `nearFirst` in `player/bridge.js` for the hidden
  player. Only servers Spotify itself named, never one from elsewhere.
- Spotify's page ignores or undoes a start made before its restored song is in: `settled()` in `player/bridge.js`.
- Don't hold `Player.inner` across an await or while calling another `Player` method.
- Late answers: `c.spawn_page` drops results once the page changed, `c.spawn` doesn't.
- Two background threads run everything async: never block one (`spawn_blocking` for disk and CPU work).
- Cargo forgets `strip` for a package with its own profile section (hence twice in `Cargo.toml`).
- Tecno, Infinix and itel freeze an app 5 s after another one covers it, foreground service and wake lock or not, unless it
  plays: `SignInService` plays silence. Check with `cat /sys/fs/cgroup/uid_<uid>/cgroup.freeze`.
- Compiling the interface takes 4 to 5 GB: `cargo test` without `--lib` does it twice at once.
- The Flatpak ID stays `io.github.Abbas_AG.Riffle` (Liquify's old name).
