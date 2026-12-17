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

Signing in to Spotify happens in the default browser; signing in to YouTube Music in a window
of Edge or Chrome with a profile of its own, removed afterwards (`playback/ytlogin.rs`).

## Where the desktop integration is

`src/system/windows_shell.rs`: one hidden window on one thread receives everything Windows has
to say, and sleeps in between: the media controls (media keys, the volume flyout), the
notification-area icon and its menu, sleep, light/dark and the animation setting.
`windows_portal.rs` is the dialog that picks folders. A second start raises the first one
through a local port named in a file only the user can read (`system/instance.rs`).

Not there: choosing an output device (Windows' own setting is followed), reverb, a
notification for each song (the media controls show it), updates from inside Liquify (the
release page opens).

## Building it on Linux

```sh
android/fetch-fonts.sh        # Inter, which goes into the program (gitignored)
rustup target add x86_64-pc-windows-gnullvm
LLVM_MINGW=/path/to/llvm-mingw packaging/build-windows.sh liquify.exe
```

[llvm-mingw](https://github.com/mstorsjo/llvm-mingw/releases) is the `ucrt` build for Linux.

## Checked

Under Wine 11 only so far (Dec 2026): window, glass, fonts, search, Home, playback, storage.
Wine has no media controls and no Edge, so those two, the tray icon and sleep have not been
seen working on a real Windows yet.
