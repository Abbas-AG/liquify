# Changelog

The engineering details behind each change live in [docs/TECHNICAL.md](docs/TECHNICAL.md) and in the code's comments.

## 6.0 — Liquify

- **Riffle is now Liquify**, with a new icon. Updating moves your settings, library, Spotify sign-in and caches over by itself; the Arch package `liquify` replaces `riffle`.
- **Spotify Premium plays even when Spotify won't give third-party players its keys.** Spotify stopped doing so for newer accounts (every song was "not available"). Liquify asks once as Premium connects and, if refused, plays through Spotify's own player (no ads) before you ever see an error. Accounts that still get keys play natively as before.
- **Your plan follows Spotify**: an upgrade to Premium (or back to Free) is noticed at startup, and *Re-check plan* asks Spotify itself instead of a saved answer.
- **Ads no longer stall** when Spotify's player misses the end of one: Liquify nudges it on by itself.
- **The volume is right from the start**: Spotify's player starts at the slider's level (it could play quieter until the slider was moved).
- **The player bar sits fully in the window** before the first song too.
- **Settings → About → Save log** writes a problem report (without your password or username) to send with a bug report.
- Play/Pause, Next and Previous in Liquify's menu in your launcher or taskbar.

## 5.7.1 — Sign in from your browser

- **Sign in with Spotify opens your own browser.** In Riffle's sign-in window, Spotify's reCAPTCHA wouldn't let some people through. Your browser passes it, and is often signed in to Spotify already. Riffle picks up the sign-in by itself when you're done.
- **Spotify Free**: the player Free plays through keeps its own Spotify login, so right after the browser it asks you to sign in once more in Riffle's window. That window now presents itself as the Chromium it is (with WebGL and the usual plugins), which reCAPTCHA accepts more readily. Settings → Account → *Sign in to the player* opens it any time.
- A Spotify page left open from an earlier sign-in can no longer break the current one.

## 5.7 — Everywhere

- **Runs on every Linux distribution** as a Flatpak, installed with one command (`install.sh`).
- **Tells you when there's an update**: a toast with *Update* (one click downloads, installs and restarts Riffle), and Settings → About → Updates. Checked quietly about once a day; switch it off there.
- **Jelly slider bars**: dragged past either end, the whole bar stretches like a rubber band and thins, then snaps back with a wobble; the fill chases the thumb on a spring; the bar swells under your finger with a bounce.
- Buttons, icons and cards no longer lean toward the pointer.
- Widevine is unpacked by Riffle itself (no `bsdtar` needed); the tray, notifications and media controls use the Flatpak's name; a second launch raises the running Riffle inside the sandbox too.

## 5.6 — Liquid, sharp and honest

- **Songs that aren't available in your country** are dimmed and skipped instead of looking playable and never starting. Spotify's country rules are read properly now, and a song Spotify plays through a *relinked* version for your country counts as playable (and starts at once).
- **Notifications** show the song that just started, not the one before (and use its own cover).
- **The volume slider reaches 100 %**: the thumb's whole travel is 0–100 %, grabbing it doesn't make it jump, and nothing rounds 99.99 down to 99.
- **Sharper artwork everywhere**: every picture is fetched at least as large as it's drawn; the player bar gets its own crisp copy.
- **Jelly slider thumbs**: the thumb lifts into a glass lens, stretches with your drag and wobbles back. **Switches** stretch toward where they're going. Selection lenses thin like a drop as they travel; pages settle in on a spring; menus cascade in.
- **The play button's triangle is optically centred.**
- Re-check plan no longer stops Spotify's player.

## 5.5 — One sign-in

- **One "Sign in with Spotify"**: Spotify's own sign-in page in a small window of Riffle's covers your library, Premium *and* Free playback. With a saved session it signs in without showing anything.
- **Heals itself** when Spotify ends the saved login: it signs in again quietly, without clearing your cached library.
- Spotify's built-in player no longer loses its sign-in when Riffle quits (it now shuts down cleanly).
- **Play plays in order, Shuffle shuffles** — every time. The buttons show a spinner while a list starts and pop when the music does.
- The blurred artwork background lost the hard line across its middle and the seam beside the sidebar; it's smoother, with no banding.

## 5.4 — Lighter and faster

- Resizing the window is smooth (nine-sliced shadows), icons are tinted while drawn, textures are reused, memory goes back to the system when things settle: RAM while playing went from ~180 to ~130 MB, CPU from 3.4 to ~1.5 %.
- Songs roll to the next title the way you skipped, the cover slides in, liking a song throws sparks.

## 5.3 — Spotify Free that keeps playing

- Fixed playback freezing at an ad; the ad blocker swaps an ad's audio for silence (the uBlock Origin method) so a break is over in ~2 s.
- Playlist Play/Shuffle start at a row (exact, instant); shuffle and repeat stick; starts are ~3× faster.

## 5.2 — Effects and search

- Bass boost, 7-band equaliser, stereo width and reverb (a PipeWire filter chain).
- Search on Spotify Free reads Spotify's own search page (no more "Spotify is busy").
- Shuffle and repeat on Free, sharper artwork, softer glass light.

## 5.1 — Liquid Glass

- The interface rebuilt in liquid glass: refraction, frost, rim light and specular, drawn by Riffle's own renderer (ported from Glass-HQ's liquid-glass, MIT).
- Every control answers the first click.

## 5.0 — Spotify Free, full songs

- Spotify Free plays full songs inside Riffle through Spotify's own web player, hidden and built in.

## 4.0 — Instant playlists

- Playlists open instantly from disk and keep Spotify's exact order; Liked Songs newest first; library edits are queued and retried.

## 3.x — Native

- Rewritten as a native Rust + Slint app (no browser engine in the UI); browsing through Spotify's own client protocol instead of the rate-limited Web API.
