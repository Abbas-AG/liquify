# Liquify on Android

The same app as on the desktop:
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
android/fetch-fonts.sh        # Inter 4.1, cut to the fonts in use (gitignored; needs Python's fonttools)
CARGO_TARGET_DIR=target/android \
  android/build-apk.sh . packaging/android/AndroidManifest.xml liquify.apk release
adb install -r liquify.apk
```

`android/build-apk.sh` needs no Gradle: `cargo rustc --crate-type cdylib` for arm64-v8a,
`aapt2` for the manifest, `res/` and `assets/`, `javac` + `d8` for `packaging/android/java`,
`zipalign -P 16` (16 KB pages) and `apksigner`. It signs with a local development key
(`~/Android/keys/liquify-dev.jks`, created on first use, never committed): keep it, Android
only installs an update over an app signed with the same key.

The package is `io.github.abbas_ag.liquify`. Releases aren't debuggable. For a test build set
`LIQUIFY_DEBUGGABLE=1`: its log can then be read on phones that scramble logcat (`adb shell
run-as io.github.abbas_ag.liquify cat files/liquify.log`) and the web player's page through
Chrome's DevTools. Never publish one.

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
- **A phone's own shell** (`State.phone`: a touch screen at the compact width;
  `ui/phone.slint`, `ui/phone-pages.slint`, `src/ui/phone.rs`): three places (Home, Search,
  Library) in one dock with the song above them, pages lying flat beneath the status bar,
  everything clear of the status and gesture bars (`State.safe-top` / `safe-bottom`). A tap on
  a song plays it, a long press or its "⋯" opens its sheet, and Back goes back through what's
  open and the pages, then to the background. Upright only. A tablet has the desktop's shell
  without a window's parts.
- **Glass**: see-through glass reads what's behind it, which small graphics chips can't do at
  60 frames a second. The first time 48 frames follow each other, they're timed (`src/android.rs`,
  `GLASS_FRAMES`), and a slow chip gets glass that's a solid body with a rim (`State.lite-glass`).
- **The graphics context** is kept while the window is away (Mali's driver keeps ten threads
  for every one ever made), and its shaders are kept on the phone.
- **Files for other apps** (the update for Android's installer, a problem report for the app
  the person picks) go through `UpdateProvider.java` as `content://` addresses. A `file://`
  address in an intent makes Android end the app.
- **Audio focus**: something short turns Liquify down, a call pauses it until it's over,
  another player stops it (`SlintAndroidJavaHelper.java`, `audio_focus`).
- **Touch** (`State.touch`): what follows a finger tracks it directly, and the highlights
  don't turn with touches.
- **Background playback**: the media session (lock screen, notification shade, Bluetooth and
  headset buttons) follows Now Playing and sends its commands to the player as `SysCmd`s,
  as MPRIS does on the desktop. While a song is loaded, `PlaybackService` (the APK's one Java
  class) holds the media notification in the foreground, so Android keeps Liquify playing in
  the background; a partial wake lock is held while it plays. Tecno, Infinix and itel freeze an
  app that has no sound 5 s after the screen goes off, also in the second between two songs, so
  there silence plays along (`playSilence`).

- **Signing in**: Spotify on its page in the phone's browser. Android freezes an app behind
  another one, and the answer comes to a port of Liquify's, so `SignInService` (a short foreground
  service, 3 minutes) keeps it awake until then. YouTube Music and SoundCloud sign in in a window
  of Liquify's (`WebPlayerHost`). Or all three with the code a signed-in Liquify shows on a
  computer (`core/pairing.rs`).
  `ScanActivity` reads it with the camera (ZXing, fetched by `android/fetch-zxing.sh`) and
  hands it to `PairActivity`, where a link from the phone's own camera app arrives too.
- **Spotify's player** is its web player in an Android WebView (Widevine), driven by the same
  bridge as the desktop's (`src/android_web.rs`, `WebPlayerHost`, `player/bridge.js`).
- **The home screen widget** (`MusicWidget.java`) is drawn by Android from `res/layout/widget_*.xml`;
  Liquify tells it the song, and its buttons go to the media session.
- **Android Auto** (`CarService.java`): the lists are written to `car.json` while Liquify runs
  (`src/ui/car.rs`), so the car can show them before it does. Playing needs Liquify running: after
  a restart of the phone it has to be opened once, and the car says so. An APK that isn't from
  Google Play shows in the car only with *Unknown sources* on in Android Auto's developer settings.
- **Choosing a file** (a backup, a playlist) goes through `PickActivity.java`, which copies it in.
- **Starting anew** (another language): `AgainActivity.java`, in a process of its own.
- **YouTube Music and local files** play on Liquify's own engine through AAudio.

## Not there yet

Choosing other folders (Android hands out `content://` URIs), reverb (PipeWire on the
desktop) and landscape on phones.

On phones whose refresh-rate setting lets the system pick (HONOR's "Dynamic"), animations
that start a few seconds after the last touch can run at 60 Hz: the app votes for the top
rate, but the system decides.
