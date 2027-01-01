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
the caches, and keeps the library, settings and sign-ins in `%APPDATA%\liquify`. Each start brings
it up to date: a newer liquify.exe replaces the copy, an older one (the file once downloaded,
opened again after an update) leaves it alone.

`liquify.exe --install` does only that and ends, without a window, and `--uninstall --quiet` asks
nothing: both are for winget.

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

Windows' own proxy setting is followed, also when it changes while Liquify runs
(`http_client_builder` in lib.rs). Spotify Premium's direct connection (librespot) doesn't use it.

## The window's frame

winit gives this undecorated window a normal window's styles, since snapping, Windows' animations
and resizing at the edges come from them, and says in `WM_NCCALCSIZE` that all of it is the
program's own area. `src/system/windows_frame.rs` filters that window's messages:

- **Intel's old OpenGL drivers** (HD Graphics 4000 to 5200; builds 9.x, 10.18 and 20.19) put the
  picture where the *style* says a title bar leaves it, whatever `WM_NCCALCSIZE` answered. The
  picture sat a title bar too low and clicks landed below the pointer (issue 3; the same fault:
  egui #2770, wgpu #8321). On those drivers, told by `GL_VENDOR` and the build in `GL_VERSION`, the
  window goes without title bar and border styles, and gets the border back while it's moved,
  resized or the Windows key is down. `LIQUIFY_PLAIN_FRAME=1` (or `0`) decides it by hand.
- **A new scale** (a screen plugged in, remote desktop) leaves a maximized window maximized: its
  pixels stay the same, so Slint has to be told its size again, or it asks for the old one back.
- **A taskbar that hides itself** keeps a line of its edge free when Liquify is maximized.
- **A new window** fits its screen: 1280 x 820 is more than 1080p has at 150 %.

The log has the OpenGL driver, the scale and the window's rectangles, once at the start and once
when maximized.

Without a working OpenGL driver Liquify says so in a message (it used to vanish); so it does for
anything else that keeps it from starting, and the log has it.

## Building it on Linux

```sh
android/fetch-fonts.sh        # Inter, which goes into the program (gitignored; needs Python's fonttools)
rustup target add x86_64-pc-windows-gnullvm
LLVM_MINGW=/path/to/llvm-mingw packaging/build-windows.sh liquify.exe
```

[llvm-mingw](https://github.com/mstorsjo/llvm-mingw/releases) is the `ucrt` build for Linux.

## Checked

On Windows 10 22H2 in a virtual machine (Dec 2026; no graphics card, so Mesa's software OpenGL
beside the test exe): the window maximized, restored, snapped by dragging and by keys, resized, at
100 to 175 % and across a change of scale, with the taskbar on each side, shown and hidden, over
remote desktop with one and two screens, in high contrast; the setup, an update in place, opening
an older and a newer exe, the uninstall, all of it also as a user with a name in other letters and
a `&`; the media controls, notifications, the tray icon; sleep; a sound device pulled out, and none
at all; the network cut off; a proxy; songs at paths of more than 260 letters; a folder Liquify
can't write to; no OpenGL. The fault of Intel's old drivers was imitated by a stand-in
`opengl32.dll` that places the picture as they do; on such a card itself it's unproven.

Not seen on a real Windows yet: signing in to YouTube Music and SoundCloud through Edge.

**Log file.** Since 0.4.3 the log also goes to `%APPDATA%\liquify\liquify.log` (the run
before stays beside it as `liquify.log.1`); *Settings → About → Save log* still works.

**Frame pacing.** Since 0.4.3 frames wait for the compositor (`DwmFlush`) instead of the
driver's vsync, which NVIDIA's OpenGL driver does by spinning a CPU core
(vendor/LIQUIFY-SLINT-PATCH.md). Animations still run at the monitor's refresh rate.

