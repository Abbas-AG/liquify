# Liquify 4.0: research notes (November 2026)

The sources were read directly. Each project's repository was cloned at its latest commit on 20 November 2026,
then its README, docs and the relevant source files were read. Issues and
PRs were read through the GitHub API. Claims below cite the file or issue.

## 1. Independent Spotify clients

| Project | Language / UI | Playback | Spotify data | Free accounts | Licence | Activity |
|---|---|---|---|---|---|---|
| [librespot](https://github.com/librespot-org/librespot) | Rust library | Access point session, Connect, Vorbis decoding (rodio/cpal/symphonia) | spclient (internal) | **No**, by policy: "librespot only works with Spotify Premium. This will remain the case." (README) | MIT | active (2026-11-07) |
| [spotifast](https://github.com/crmne/spotifast) | Rust, egui/eframe (their own forks) | librespot fork; optional Spotify Soloist | Web API through the **user's own registered app** (since 0.14.2), plus the librespot session for rootlist, playlists, collection, profiles and some Pathfinder queries | **No playback**: "Playback needs Spotify Premium. Free accounts can browse and search" (README) | MIT | very active (2026-11-17) |
| [spotify-player](https://github.com/aome510/spotify-player) | Rust TUI (ratatui) | librespot | rspotify Web API with **ncspot's client ID** by default (a shared quota) | No: "A Spotify Premium account is **required**" | MIT | active (2026-11-17) |
| [ncspot](https://github.com/hrkfdn/ncspot) | Rust TUI (cursive) | librespot | librespot + Web API | No: "only works with a Spotify premium account" | BSD-2-Clause | active (1.5.1, 2026-11-08) |
| [spotifyd](https://github.com/Spotifyd/spotifyd) | Rust daemon, no UI | librespot Connect receiver | none | No: "requires a Spotify Premium account" | GPL-3.0 | dependency bumps only (2026-02-10) |
| [psst](https://github.com/jpochyla/psst) | Rust, Druid (GTK backend) | own librespot-like core | Web API | No: "A Spotify Premium account is required" | MIT | 2026-08-18 |
| [riff](https://github.com/Riff-Developers/riff) | Rust, GTK4/libadwaita | librespot | Web API | No. Also: "Some accounts may not work due to Spotify's new PlayPlay DRM" | MIT | active |
| [spotube](https://github.com/KRTirtho/spotube) | Kotlin Compose Multiplatform (was Flutter), VLC, WebKitGTK | **not Spotify**: plugins fetch audio from other services | plugins | n/a (no Spotify audio) | AGPL-3.0 | active |
| [sonora](https://github.com/sonorahq/sonora) | Rust | YouTube provider (yt-dlp ideas) | its own | n/a (no Spotify audio) | GPL-3.0 | active |

Visual references: [liquid-rust](https://github.com/al1h3n/liquid-rust)
(Apache-2.0) implements Liquid Glass refraction for wgpu, with Snell's-law
lensing through a squircle bevel. [iced_glass](https://github.com/maxbergmark/iced_glass)
is a Liquid Glass widget crate for iced. Neither plugs into Slint's
renderer. See §4.

### What Liquify took from them

1. **Revision-consistent playlist reads** (spotifast `session_reads.rs`,
   `playlist_uris`). Every page of a playlist must carry the first page's
   revision, otherwise the read starts over, so songs from two versions of
   a list can never be mixed. Liquify: `native::assemble_pages`, tested.
2. **Duplicate-safe removal.** The Web API removes every copy of a song.
   spotifast removes a single row by index through the playlist service
   and refuses otherwise. Liquify refuses removing a song that appears more
   than once and explains why.
3. **Library reads over the librespot session** (spotifast, librespot).
   This bypasses the shared Web API quota for rootlist, playlists,
   collection and metadata. Liquify has done it since 3.1.
4. **Independent confirmation of the quota problem.** spotifast found that
   Spotify's desktop client identity "signs in to the Web API, but every
   request it makes there is answered with 'too many requests' from the
   first one (tried 2026-10-25)" (`docs/_reference/what-spotify-allows.md`).
   Liquify's logs show the same thing on 19 and 20 November.
5. **Liked Songs sorted by date added** (spotifast `liked.rs` sorts by
   `added_at`). Spotify's collection service returns them unordered. See §3.

### What Liquify deliberately doesn't do

| Idea | Who does it | Why not |
|---|---|---|
| A per-user Web API app (own client ID) | spotifast | Since February 2026, Development Mode apps need an owner with **Premium** (Spotify's migration guide). A Free account can't create one. It would also mean developer setup. |
| Pathfinder GraphQL (search, home, related artists) | spotifast | It needs persisted-query hashes taken from Spotify's web app code. You excluded scraping private application code, and the auto-mode safety check refused it as well. |
| Audio from YouTube or other services | spotube, sonora | Not Spotify. It also extracts streams without the platform's ads, which conflicts with your no-ad-suppression rule. |
| Spotify Soloist | spotifast | See §2. It needs a Premium key owner, a developer dashboard key and pairing from the official app. |

## 2. Spotify Free playback: every legitimate route checked

| Route | Free? | Evidence |
|---|---|---|
| librespot, or any client using the access point's audio-key channel | Refused by librespot's own policy. Getting audio this way would mean a Free account streaming **without Spotify's ads** | librespot README; #1130 (maintainer: "Keeping it Premium-only makes sure … Spotify and artists get their share"); #1720 |
| The same channel, server side | Being withdrawn account by account: `audio key error 0 1`, including for Premium accounts | librespot #1649 (Nov 2025), #1735 (Aug 2026, "fails for one Premium account but succeeds for another") |
| Spotify's desktop apps' key service | **PlayPlay**, proprietary DRM | riff README; Liquify `docs/SPOTIFY.md` §1 |
| Web player audio | **Widevine**, licensed to browsers only | `docs/SPOTIFY.md` §3 |
| Web Playback SDK / Web API player endpoints | Premium only (`403 PREMIUM_REQUIRED`) | Spotify docs; `docs/SPOTIFY.md` §3 |
| **Spotify Soloist** (official, 2026) | Not for you: "The Spotify account that creates the Spotify Soloist API key must have Premium". It also needs a developer dashboard key, and pairs "through Spotify Connect" from the official app | developer.spotify.com/documentation/soloist (overview, getting started, authentication) |
| Spotify Connect remote control | Plays on another device, not on the PC | n/a |
| Ads | Exist only inside Spotify's own clients. There's no third-party ad interface | `docs/SPOTIFY.md` §1 |

**Exact answer to "which server-side restriction".** No documented server
check refuses Free accounts specifically. A librespot maintainer said in
2019 that he knew of none (#415), and Liquify deliberately never asked for a
Free audio key. What makes full-length Free playback impossible to do
legitimately is the combination of three things:
1. Free audio is meant to play with Spotify's ads, which only its own
   clients can serve.
2. The audio keys come from DRM (PlayPlay, Widevine) or from a legacy
   channel Spotify is shutting off server-side.
3. Every official third-party route requires Premium.

Any client that plays Free audio anyway is bypassing the ad-supported tier,
which you ruled out.

**Liquify keeps the door open.** Playback goes through `playback::Engine`
routes: librespot (Premium), the opt-in web player, and the hand-off to
Spotify's app. A future supported route (for example Soloist opening to
Free, or a licensed SDK) slots in as another route without touching
browsing.

## 3. Playlist loading and ordering: what was wrong

Each item below was proven against your real account or the code, then
fixed and covered by tests:

1. **Liked Songs were in the wrong order (3.1 regression).** Spotify's
   collection service returns items unordered. On your account, 132 of
   261 neighbouring pairs went backwards in time. 3.1 showed that raw
   order. Fixed: sorted newest first by `added_at`, stable for ties.
   Verified live: 200/200 in order. Test:
   `liked_songs_are_newest_first_and_stable`.
2. **Artwork could land on the wrong row.** Covers were applied by row
   index only. When a list was replaced (playlist A → B) while A's covers
   were still loading, A's covers landed on B's rows, which looks like
   shuffled songs. Fixed: a cover is applied only if that row still shows
   the same artwork (`request_art`).
3. **Pages from different versions could mix.** Pages of a list were
   cached and refreshed one by one (stale-while-revalidate per page). An
   edit made elsewhere could then show page 1 from the new version and
   page 2 from the old one: repeats, gaps, reordering. Also, a native page
   after a cached Web API page ignored `offset` and restarted from the top.
   Fixed: playlists are read as whole snapshots, every page from one
   revision (`assemble_pages`), stored whole (`metastore`) and never merged
   with another revision. List endpoints honour `offset`. Tests:
   `pages_join_in_order_and_only_from_one_revision`,
   `local_files_and_offsets`.
4. **Duplicates played the wrong copy.** Playback started at
   `offset_uri`, the first copy of the song. Fixed: rows carry their
   playlist position, and playback starts at that index.
5. **Unavailable and local songs disappeared.** Rows without metadata
   (removed from the catalogue), local files and episodes were dropped,
   which shifted every later row. They now stay in place as greyed rows
   (local files show their title and artist from the URI). Row n is
   always position n. Test: `playlist_rows_keep_exact_order_duplicates_and_gaps`
   (10, 100, 256, 500 and 1,000 rows, with duplicates, unavailable songs,
   local files, missing artwork, and any page size).

Concurrency itself was not reordering anything. Metadata batches finish
in any order, but results are keyed by URI and assembled in snapshot
order. The suspicion was reasonable; the evidence pointed at 1–5 instead.

## 4. UI framework

Slint 1.19 (femtovg/OpenGL through winit) stays. It was chosen in 2.0 and
measured in 3.0 on your NVIDIA/KDE/Wayland setup: frames paced by KWin's
frame callbacks, 139–142 fps presented at 144 Hz and 263–270 fps at 280 Hz,
about 1 ms of CPU per frame, and no redraws while idle.

- **egui** (spotifast) redraws every frame while anything animates and has
  no backdrop blur.
- **iced** with iced_glass, and **wgpu** with liquid-rust, can do real
  refraction. Switching would mean rewriting all of the UI (about 2,500
  lines of Slint) for one effect.
- **GPUI** has no stable Linux/Wayland story yet.

Liquify's glass (backdrop blur, specular rim, inner light, five material
levels) works within Slint's renderer through the patched femtovg.
