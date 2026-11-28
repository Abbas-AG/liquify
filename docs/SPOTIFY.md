# Spotify in Liquify: architecture investigation (November 2026)

The question: can Liquify be an independent native Rust Spotify desktop
client? That means native login, metadata, library, search and audio,
**including Spotify Free playback**, with no browser engine, no embedded web
player and no official Spotify app. The rules were no faked Premium, no
circumvented subscription restrictions, no invented workarounds, and no
claim of Free playback unless it's verified.

## 1. How Spotify's own desktop client works

| Area | Official desktop client | What a third-party client can use |
|---|---|---|
| Login | OAuth, then *login5* and the access point (AP) with stored credentials. The client also proves it's an official build through a *client token* tied to Spotify's own client IDs | The same OAuth/PKCE flow with a public client ID. Liquify uses the desktop "keymaster" ID `65b70807…`, as librespot does |
| Session | One encrypted TCP session to an AP (Shannon cipher). Mercury/dealer messaging runs over it | librespot implements this in Rust |
| Spotify Connect | Connect state through the dealer websocket and `connect-state` on spclient | librespot implements a Connect receiver |
| Metadata, library, search | Internal endpoints: spclient (`/metadata/4/…`, extended metadata) and the GraphQL "pathfinder" API, authorized by client tokens | The **public Web API**, the supported interface for third parties. librespot also reads spclient metadata for its own playback |
| Artwork | `i.scdn.co` CDN | Same CDN, public |
| Audio delivery | Encrypted Ogg Vorbis files from the CDN (`storage-resolve`) | Same CDN |
| **Audio keys** | Official clients get file keys from Spotify's **PlayPlay** key service, an obfuscated, proprietary DRM scheme. The web player gets Widevine-encrypted MP4 instead | librespot asks the AP for keys over the legacy `RequestKey` channel. It has no PlayPlay code |
| Free tier | Plays on demand on desktop, **with ads** that Spotify's ad service selects, plays and tracks inside its own apps | **No interface.** No public API serves ads to a third-party client |
| Rate limits | Internal APIs have their own limits, enforced per official client identity | Web API limits apply **per client ID**, and Liquify's ID is shared with everyone using it |

## 2. What librespot does and doesn't do

- It does: AP login (OAuth token or stored credentials), the encrypted session,
  Mercury/dealer, spclient metadata, Spotify Connect, CDN download, audio-key
  requests, Vorbis decoding and normalisation. That's everything a native
  **Premium** client needs, and Liquify 2/3 uses it for Premium playback.
- It refuses Free accounts in its own code. After login, `Session::check_catalogue`
  shuts the session down unless the account's product attribute `type` is
  `premium` (`core/src/session.rs`). Upstream used to call `exit(1)`. Liquify
  vendors librespot-core with upstream PR #1855, which only shuts the session down, so
  Liquify can read the account type and show the right UI. The project's stated policy is
  that it won't support Free accounts, ads or skip limits.
- It doesn't do: PlayPlay, Widevine, ads, or Free-tier rules. The AP protocol also has
  a server-side login error for this, `ErrorCode::PremiumAccountRequired` (0xb in
  `keyexchange.proto`).

**Live check with the user's Free account** (19 November 2026). Liquify 3's release build ran in an isolated test compositor, using the real profile and no Spotify client:

```
librespot_core::session] Connecting to AP "ap-gae2.spotify.com:4070"
librespot_core::session] Authenticated as '<account>' !
librespot_core::session] Country: "IQ"
librespot_core::session] librespot does not support "free" accounts.
```

The access point **accepted** the Free login: Spotify didn't answer
`PremiumAccountRequired`. librespot's own policy check then ended the session.
Whether Spotify would also refuse audio keys to a Free account was
deliberately **not** tested. Getting them would itself be the circumvention
described in §3.

The same run showed the rate-limit problem directly. Spotify answered the
first Web API requests of a fresh start with `429, Retry-After: 57`. After the
cooldown, Liquify's single probe got `429, Retry-After: 58`, and after a
restart, `429, Retry-After: 37`. That's three requests in two minutes, none
served: the shared client ID's quota was used up by others the whole time.

## 3. Why native Free playback isn't legitimately possible

Every route to Spotify audio for a Free account in a third-party native client
needs one of the following, and each is excluded by the rules above:

1. **Remove librespot's Premium check and ask the AP for audio keys anyway.**
   Even if Spotify's servers answered, the result would be Free-account audio
   without ads, in a client Spotify doesn't permit for Free. That
   circumvents the ad-supported subscription restriction. Liquify doesn't do
   it, and this investigation didn't probe it.
2. **Implement PlayPlay**, the key service the official desktop client uses.
   That means reverse-engineering and defeating Spotify's DRM.
3. **Decrypt the web player's Widevine streams natively.** Widevine is licensed to
   browsers only, so a native host would break its license.
4. **Recreate Spotify's ad delivery** to make (1) "fair". The ad service is internal.
   It would mean impersonating the official client to undocumented endpoints,
   and Spotify would still not treat it as a licensed ad-supported client.
5. **Official SDKs.** The Web Playback SDK needs Premium and a browser. The
   Web API player endpoints answer Free accounts with `403 PREMIUM_REQUIRED`. The
   iOS/Android SDKs only remote-control the official app.

Copying the official client's request patterns doesn't help either. The
restrictions are decided on Spotify's side, by account type, client identity
and DRM, not by how the requests look.

## 4. The rate-limit question

- **Is authentication responsible?** Partly. The login (PKCE with a public client
  ID) is correct, but the Web API rate-limits per client ID, and that ID is
  shared. During testing Spotify answered every request with `429, Retry-After: 59`
  for six minutes while Liquify was idle. That was other people's traffic.
- **Was Liquify sending too much?** Before 3.0 it sent avoidable bursts. 3.0's
  request manager cut a cold start to 7 requests, made revisits free and pauses
  everything during a cooldown (see the README).
- **Does the official app use different paths?** Yes. It uses internal spclient and
  pathfinder APIs under its own client identity. Using them from Liquify would
  mean presenting Liquify as Spotify's official client to undocumented APIs. That
  isn't a supported interface, and it's a way around the public API's limits,
  which the requirements rule out.
- **Can caching and de-duplication solve it?** They solve Liquify's own share, and
  that part is done. They can't create quota that others have used up.
- **Is the approach unsuitable?** It's the only supported approach without
  developer credentials. The one legitimate way to a private quota is an app
  registered by the user (their own client ID), which the requirements exclude
  as a default. It could become an optional advanced setting if wanted.

## 5. The four approaches compared

| | Free playback | Premium playback | Metadata/library/search | Legitimate | Native |
|---|---|---|---|---|---|
| **A. librespot (current)** | No. Refused by librespot, and Spotify allows only official clients | **Yes, in-process** | via Web API / spclient | Yes | Yes |
| **B. Fuller reimplementation of the desktop protocols** | Only by impersonating the official client, adding PlayPlay or ad delivery | Yes (= A) | via internal APIs | **No** | Yes |
| **C. Official interfaces only** | No (SDK is Premium + browser) | Web Playback SDK needs a browser | **Web API, any account** | Yes | Partly |
| **D. Isolated auth + native app and audio** | No. Auth isn't the barrier; audio keys and ads are | Yes (with A) | Yes (with C) | Yes | Yes |

**Decision: D, built from A and C.** Login goes through the system browser
(PKCE, Spotify's own login page, no window of Liquify's). Metadata, library and
search use the official Web API through the request manager, for every
account. Premium playback is librespot, in-process: native networking,
decryption, Vorbis decoding and the Rust audio engine. That is a genuinely
independent native Spotify client for Premium accounts and for browsing with
any account.

Spotify Free audio is the one part no independent client can provide
legitimately. Liquify 3 no longer starts a browser for it on its own. See
*Free accounts in Liquify* below.

## 6. Free accounts in Liquify

- **Default (Liquify 3.0):** fully native. Login, Home, search, library,
  playlists, albums and artists work for Free accounts, through the Web API
  and the request manager. Local music plays in Liquify's own audio engine.
  Pressing play on a Spotify song shows *"Spotify plays Free accounts only in
  its own apps"* with **Open in Spotify**. That hands the song
  (`https://open.spotify.com/track/…`) to the desktop, which opens Spotify's
  app if it's installed and the user's browser otherwise. No browser engine
  runs inside or next to Liquify (checked with `pgrep` during the live test).
- **Opt-in:** Settings → Account → *Play Spotify Free through Spotify's web
  player*. It runs Spotify's own web player as before (Liquify 2), in its own
  visible window. It costs ~730 MB while running and plays Spotify's ads
  unchanged. Turning the switch off stops it at once.
- **Premium:** native in-process playback through librespot, unchanged.
- **Links:** `spotify:` and `open.spotify.com` links to albums, playlists and
  artists open their page; track links play. That's how Spotify's app
  behaves, and it means a link never starts audio, or a web player, by
  itself.

### What would change this

Free playback in an independent client needs one of these from Spotify:

- a licensed playback SDK for desktop that serves Free accounts with ads
  (Spotify's embedded SDK for hardware partners does this, under a commercial
  licence);
- Spotify opening its ad-supported tier to third-party clients.

Neither exists for open-source desktop apps today. The quota problem has one
legitimate fix: a client ID registered by the user. If that's ever wanted, it
can be added as an optional advanced setting next to the default, setup-free
login.

## 7. Update, 20 November 2026: Liquify 3.1 browses over Spotify's client protocol

"Spotify is busy" kept coming back. Live logs showed the shared Web API
quota still exhausted: `429` with `Retry-After` 11–59 s on every Home
request after a fresh start, and twice `Retry-After: 86400`. Two things
changed since §4 was written:

- **The one legitimate private-quota fix is gone for Free accounts.**
  Since February 2026, Spotify requires a Development Mode app's owner to
  have **Premium**, and limits such an app to five users (Spotify's
  "February 2026 Web API Dev Mode Changes" migration guide). A Free
  account can't register its own client ID any more.
- **§4 treated Spotify's client endpoints as off-limits for browsing.**
  That was stricter than necessary. Liquify already logs in with the
  desktop client's identity, and librespot already reads spclient metadata
  for every account it plays. Reading the user's own library and the
  public catalog over the same session asks Spotify for nothing extra.
  The plan, the country and what may be played are still decided on
  Spotify's side.

**What 3.1 does.** `src/core/native.rs` opens a librespot session in a new
**browse-only** mode (a patch in `vendor/librespot-core`,
`SessionConfig::metadata_only`). It doesn't end the session for
non-Premium accounts, and it **refuses** audio keys
(`AudioKeyError::MetadataOnly`), `storage-resolve`, CDN audio streams and
head files before anything is sent. It also leaves out the
`product=` metrics parameter, so it never reports a plan. Liquify reads its
pages from:

| Data | Endpoint |
|---|---|
| Account | AP attributes, `user-profile-view/v3/profile/{user}` |
| Playlists | `playlist/v2/user/{user}/rootlist`, `playlist/v2/playlist/{id}` |
| Tracks, albums, artists | `extended-metadata/v0/extended-metadata` (TRACK_V4 / ALBUM_V4 / ARTIST_V4, 100 per request) |
| Liked Songs, saved albums, followed artists | `collection/v2/paging` (sets `collection`, `artist`) |
| Recently played | `recently-played/v3/user/{user}/recently-played` |

**Live check with the Free account (20 November 2026):** the AP accepted
the login (`"free" account: browse-only session, audio disabled`). The
rootlist, playlists, 260 Liked Songs, saved albums, followed artists,
recently played, album, artist, top tracks and discography all returned.
40 parallel metadata requests: 40/40 in 0.7 s, no 429. A 256-song playlist
took 1.3 s. A cold-cache start of Liquify in a nested KWin session loaded
Home with 10 native requests and 0 Web API requests. No browser or
Spotify app was running.

**Not native:**

- **Search.** spclient's `searchview` answers 400/404 now. Spotify's apps
  search through the `pathfinder` GraphQL service with persisted-query
  hashes that live in the web app's JavaScript. Liquify doesn't scrape
  them, so search stays on the Web API and can still hit the shared
  quota.
- **Edits** (like, save, playlist changes) stay on the Web API. Writing
  through `collection/v2/write` would work the same way, but it wasn't
  tested, because a test would change the user's library.
- **"Top tracks / top artists"** are internal rankings. Natively, Home
  shows *Recently liked* and *Artists you like* (artists ranked by
  appearances in the latest Liked Songs) and labels them that way.
- **Free audio:** unchanged. §3 still applies.

## 8. Update, 20 November 2026 (Liquify 4.0)

[RESEARCH.md](RESEARCH.md) repeats this investigation against nine other
clients and Spotify's new **Soloist** player. Soloist is Spotify's own
headless playback binary. Its key must be created by a Premium account, it
needs a developer dashboard key, and it pairs through the official app, so
it isn't a route for Free accounts. The conclusion in §3 stands.
RESEARCH.md §2 states precisely what is and isn't known server-side.

## 9. Liquify 5.0: Spotify's own player as Liquify's Free engine

Since every outside route to Free audio is excluded (§3, RESEARCH.md §2),
Liquify 5.0 makes the one legitimate one seamless: **Spotify's own web
player**, which serves Free accounts with ads, runs as a headless engine
inside Liquify.

- **What it is:** Qt WebEngine on Qt's offscreen platform, so no window
  ever appears. It uses Google's Widevine module, fetched and verified the
  way Firefox does it, and Spotify's own sign-in, kept in the engine's
  profile.
- **What Liquify does with it:** it opens a playlist, album or Liked Songs
  in the player and presses the play button of the clicked row. It operates
  playback through the Media Session handlers that OS media keys use, and
  reads state from the page.
- **What Liquify doesn't do:** it never decrypts anything itself, doesn't
  touch the player's code, ads, skip limits or entitlements, and doesn't
  mute or skip ads. When Spotify disables skip or seek during an ad, Liquify's
  buttons are disabled too.

The audio is decrypted by Widevine inside Chromium, as in any browser. The
Free account gets exactly what Spotify's web player gives it. The engine
stops when idle, and Liquify stays native for everything else. The test
results and memory figures are in the README, under "Spotify Free
playback".

