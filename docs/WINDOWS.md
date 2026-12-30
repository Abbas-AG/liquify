# Liquify on Windows

The same app, built from the same sources: one `liquify.exe` for Windows 10 and 11 (64-bit).
Nothing to install beside it, and no browser engine in it.

## What plays

Windows has no `liquify-player` (Spotify's web player needs Qt WebEngine and Widevine), so
Liquify plays everything on its own engine:

- **YouTube Music**, **local files**, and **Spotify's songs from YouTube Music** ("Play
  everything from YouTube Music", see TECHNICAL.md).
- **Spotify Premium through librespot**, for accounts Spotify still gives keys to, with that
  setting off. For the others, and Spotify Free, the setting is always on
  (`Player::youtube_all`, `webplayer::AVAILABLE`).

Signing in to Spotify happens in the default browser; YouTube Music and SoundCloud take
the session of Firefox when it has one (`core/browsers.rs`), else a window of Edge or Chrome with a
profile of its own, removed afterwards (`playback/signin.rs`). Chrome's and Edge's own cookies are
encrypted for them alone, and Liquify doesn't work around that.

## Set up like an installed program

There's no installer: the first start does what one would (`src/system/windows_install.rs`), for
the user only, no administrator. It copies liquify.exe to `%LOCALAPPDATA%\Programs\Liquify` and
points everything there: *Play with Liquify* on music files (right-click), *Open with*, a Start
menu shortcut, a desktop shortcut the first time (a deleted one stays deleted), and an entry in
*Settings → Apps*. Its *Uninstall* runs `liquify.exe --uninstall`, which removes all of that and
keeps the library, settings and sign-ins in `%APPDATA%\liquify`. Each start brings it up to date
(a newer liquify.exe replaces the copy).

**Portable:** with a file named `liquify.portable` beside liquify.exe (or `LIQUIFY_NO_INSTALL=1`),
none of that happens: no copy, shortcuts, registry entries or updates of its own. The release's
`liquify-windows-x86_64.zip` is that, for package managers. Song notifications need the app ID the
setup registers, so Windows may not show them there. The library, settings and sign-ins are in
`%APPDATA%\liquify` either way.

## Where the desktop integration is

`src/system/windows_shell.rs`: one hidden window on one thread receives everything Windows has
to say, and sleeps in between: the media controls (media keys, the volume flyout), the
notification-area icon and its menu, sleep, light/dark and the animation setting.
`windows_portal.rs` is the dialog that picks folders. A second start raises the first one
through a local port named in a file only the user can read (`system/instance.rs`).

Not there: choosing an output device (Windows' own setting is followed). Since 0.4.1 a
notification shows each song (toasts under the app ID "Liquify", `windows_notify.rs`), and
Update downloads liquify.exe and puts it in place of the installed one (`put_update`: a
running program can be renamed aside, not replaced), then restarts into it; a newer
liquify.exe opened while an older Liquify runs makes the old one quit (`instance.rs`).
Reverb and slowed + reverb run in Liquify itself (0.4), as on phones. Since 0.4 Windows also
gets the crossfade, the grab bar, the merging glass and Discord's "Listening to" (through
Discord's named pipe). Since 0.5 its window has Liquify's own round corners (36 px, as on
Linux): a transparent window, with Windows' rounding, border and shadow off (Windows' shadow
follows the window's rectangle, not a curve of the window's own).

## Building it on Linux

```sh
android/fetch-fonts.sh        # Inter, which goes into the program (gitignored; needs Python's fonttools)
rustup target add x86_64-pc-windows-gnullvm
LLVM_MINGW=/path/to/llvm-mingw packaging/build-windows.sh liquify.exe
```

[llvm-mingw](https://github.com/mstorsjo/llvm-mingw/releases) is the `ucrt` build for Linux.

## Checked

Under Wine 11 (Dec 2026): window, title bar, mini player, glass, fonts, search, Home, playback,
storage, the setup and its uninstall, and signing in to Spotify through the default browser.
On a real Windows PC (0.3.0): it starts and plays. Not seen on a real Windows yet: the media
controls, the tray icon, sleep, the acrylic behind the mini player, YouTube Music's sign-in in Edge.

**Log file.** Since 0.4.3 the log also goes to `%APPDATA%\liquify\liquify.log` (the run
before stays beside it as `liquify.log.1`); *Settings → About → Save log* still works.

**Frame pacing.** Since 0.4.3 frames wait for the compositor (`DwmFlush`) instead of the
driver's vsync, which NVIDIA's OpenGL driver does by spinning a CPU core
(vendor/LIQUIFY-SLINT-PATCH.md). Animations still run at the monitor's refresh rate.

