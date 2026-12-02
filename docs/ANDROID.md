# Liquify on Android

The Android port lives on the `android` branch. It is the same app as on the desktop:
`src/lib.rs` is all of Liquify; the desktop binary (`src/main.rs`) calls `run_desktop`,
and Android loads the library and enters at `android_main` (`src/android.rs`). The UI is
the same Slint UI, Liquid Glass included, drawn by the same patched femtovg renderer.

## Building

Toolchain (nothing system-wide; everything under `~/Android`, see `android/env.sh`):

- NDK r30, build-tools 37.0.0 and the android-36 platform, in `~/Android/Sdk`
- Rust 1.100.0 with the `aarch64-linux-android` target, in an isolated rustup at
  `~/Android/rustup` (the system Rust has no Android target)
- a JDK (javac and d8 for the Java bits; JDK 27 works)

```sh
android/fetch-fonts.sh        # Inter 4.1, as the Flatpak bundles it (gitignored)
CARGO_TARGET_DIR=target/android \
  android/build-apk.sh . packaging/android/AndroidManifest.xml liquify.apk release
adb install -r liquify.apk
```

`android/build-apk.sh` needs no Gradle: `cargo rustc --crate-type cdylib` for arm64-v8a,
`aapt2` for the manifest, `res/` and `assets/`, `javac` + `d8` for `packaging/android/java`,
`zipalign -P 16` (16 KB pages) and `apksigner`. It signs with a local development key
(`~/Android/keys/liquify-dev.jks`, created on first use, never committed): keep it, Android
only installs an update over an app signed with the same key.

The package is `io.github.abbas_ag.liquify`. The debug build is `android:debuggable`, so its
log can be read on phones that scramble logcat: `adb shell run-as io.github.abbas_ag.liquify
cat files/liquify.log`.

## How it fits together

- **Dependencies per platform** (`Cargo.toml`): winit, the D-Bus stack (zbus, MPRIS, the
  tray) and librespot's PulseAudio output are desktop-only; Android gets Slint's Android
  backend and rustls-native-certs.
- **Slint's Android backend** is vendored (`vendor/i-slint-backend-android-activity`) and
  draws with the femtovg renderer and its Liquid Glass pass instead of Skia. It also gains a
  pointer hook, a vsync-aligned animation clock, a frame-rate vote, links (intents),
  runtime permissions, moving to the background, and the media session. See the end of
  `vendor/LIQUIFY-SLINT-PATCH.md`.
- **The desktop integration** (`src/system`) is compiled out where it is D-Bus or
  desktop-only; `system/android_portal.rs` stands in for the file chooser.
- **Folders**: settings, the library database and caches live in the app's private storage;
  music is read from the shared Music and Download folders (`READ_MEDIA_AUDIO`, asked for at
  start, read again once granted).
- **TLS**: reqwest and librespot both check servers against Android's system CA store
  (`SSL_CERT_DIR` set to the Conscrypt APEX and `/system` folders).
- **Fonts**: Inter ships in the APK's assets and reaches Slint through `SLINT_FONT_PATH`.
- **The phone layout** (`State.phone`: a touch screen at the compact width): navigation in
  a floating glass bar along the bottom (the glass tabs with icons: tap, or hold and drag),
  pages the full width beneath the status bar, everything clear of the status and gesture
  bars (`State.safe-top` / `safe-bottom`), a tap on a song plays it and a long press opens its
  menu, Back goes back through what's open and the pages, then to the background.
- **Touch** (`State.touch`): what follows a finger tracks it directly, and the highlights
  don't turn with touches.
- **Background playback**: the media session (lock screen, notification shade, Bluetooth and
  headset buttons) follows Now Playing and sends its commands to the player as `SysCmd`s,
  as MPRIS does on the desktop. While a song is loaded, `PlaybackService` (the APK's one Java
  class) holds the media notification in the foreground, so Android keeps Liquify playing in
  the background; a partial wake lock is held while it plays.

## Status

Phases: 0 the toolchain and Liquid Glass on a phone; 1 the app and local music; 2 Spotify
sign-in and browsing; 3 Spotify Premium playback (librespot, with an Android audio output);
4 Spotify's web player engine in an Android WebView (Widevine), in place of the desktop's
Qt WebEngine helper.

Phases 0 and 1 work on a phone (HONOR, Android 17): the whole UI at 120 Hz, the local
library, playback through AAudio, background playback with the media notification and
lock-screen controls. Not there yet: choosing other folders (Android hands out `content://`
URIs), the equalizer and room effects (PipeWire on the desktop), output devices, Spotify.

On phones whose refresh-rate setting lets the system pick (HONOR's "Dynamic"), animations
that start a few seconds after the last touch can run at 60 Hz: the app votes for the top
rate, but the system decides.
