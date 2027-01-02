<div align="center">

<img src="assets/128x128@2x.png" width="104" alt="Liquify's icon: a running note in glass">

# Liquify

**All your music in one native player.**<br>
Your own files, Spotify, YouTube Music, SoundCloud and 50,000 radio stations, on Linux, Android and Windows.

[![Version](https://img.shields.io/github/v/release/Abbas-AG/liquify?display_name=release&label=latest&color=1f2937&labelColor=111827&style=flat-square)](https://github.com/Abbas-AG/liquify/releases/latest)
![Linux, Android, Windows](https://img.shields.io/badge/runs%20on-Linux%20·%20Android%20·%20Windows-1f2937?labelColor=111827&style=flat-square)
![Rust](https://img.shields.io/badge/written%20in-Rust-1f2937?labelColor=111827&style=flat-square)
[![MIT](https://img.shields.io/badge/license-MIT-1f2937?labelColor=111827&style=flat-square)](LICENSE)

[Install](#install) · [Features](#features) · [Jam](#jam-listen-together) · [Looks](#fourteen-looks) · [On your phone](#on-your-phone) · [Performance](#performance) · [Privacy](#privacy) · [FAQ](#faq) · [Changelog](CHANGELOG.md)

<img src="docs/screenshots/themes-in-motion.webp" width="900" alt="The full player with lyrics, changing from Liquid Glass to six other looks. Each change closes the old look like an iris.">

<sub>One player, fourteen looks. This is the app itself, not a mock-up.</sub>

</div>

<br>

| 5 sources | 14 looks | 13 mini players | 31 languages | 0 trackers |
|:-:|:-:|:-:|:-:|:-:|
| Files, Spotify, YouTube Music, SoundCloud, radio | from liquid glass to a wooden amplifier | from one round cover to a full tower | for translated lyrics, line by line | no analytics, no ads of its own |

## Install

| Your system | How |
|---|---|
| **Linux**, any distribution | `curl -fsSL https://raw.githubusercontent.com/Abbas-AG/liquify/main/install.sh \| sh`<br>or open [liquify.flatpak](https://github.com/Abbas-AG/liquify/releases/latest/download/liquify.flatpak) in your software centre |
| **Arch Linux** | [Liquify's own repository](#arch-linux), updated with the rest of your system |
| **Android** 8 or newer, 64-bit ARM | [liquify.apk](https://github.com/Abbas-AG/liquify/releases/latest/download/liquify.apk) |
| **Windows** 10 and 11, 64-bit | [liquify.exe](https://github.com/Abbas-AG/liquify/releases/latest/download/liquify.exe), which sets itself up, or the [portable zip](https://github.com/Abbas-AG/liquify/releases/latest/download/liquify-windows-x86_64.zip) |

New versions install from inside the app with one click. Arch asks for your password, Android for a tap on *Install*.

The Windows version isn't signed yet, so Windows asks the first time: *More info*, then *Run anyway* ([code signing policy](docs/CODE_SIGNING.md)). It's younger than the other two: [what to expect](docs/WINDOWS.md).

### Arch Linux

Add this to the end of `/etc/pacman.conf`, then run `sudo pacman -Syu liquify`:

```ini
[liquify]
SigLevel = Optional TrustAll
Server = https://github.com/Abbas-AG/liquify/releases/latest/download
```

## Features

### Everything you listen to, in one place

- **Spotify, Premium and Free.** Your playlists, albums and Liked Songs, with full songs. Spotify's own app isn't needed.
- **YouTube Music** with no account at all, or signed in with your own library, likes and Home.
- **SoundCloud**: search, artists, sets, radio and pasted links. Sign in and your likes and playlists are there too.
- **Internet radio**: more than 50,000 stations from the open [Radio Browser](https://www.radio-browser.info) directory, with the song that's on.
- **Your own files**: FLAC, ALAC, WAV, AIFF, MP3, Ogg, AAC and WavPack, gapless and bit-perfect.

Playlists aren't walled in either. One on your device holds songs from everywhere, and a song from YouTube Music, SoundCloud or your files can go straight into a Spotify playlist: Liquify finds the same recording there.

<img src="docs/screenshots/album.webp" alt="A library of albums in Liquid Glass, lit by the colours of the song that plays">

### Glass that behaves like glass

Liquify's glass bends the light of what's behind it, picks up the colours of your music and answers the pointer. Menus don't just appear: they pull away from what you pressed like a drop of water, and flow back into it.

<div align="center">
<img src="docs/screenshots/menu-in-motion.webp" width="720" alt="A menu splitting off the player bar like a drop, and merging back into it">
</div>

### Sound you can shape

Seven-band equaliser with presets, bass boost, stereo width, slowed and reverb, crossfade, and the same loudness for every song. (Reverb is on Linux only.) The volume goes to 150 % with a look-ahead limiter that turns peaks down before they arrive, so loud doesn't mean crackling.

### And the rest

| Feature | What it does |
|---|---|
| **Lyrics** | Synced line by line, translated into 31 languages under each line |
| **Downloads** | Any song, album or playlist, offline on your device or saved as MP3 with its cover |
| **Wrapped** | Your minutes, top songs, artists and streaks, on any day of the year, worked out on your device |
| **Smart playlists** | Most played, recently added, not heard for a while: they fill themselves |
| **Backup** | Playlists, hearts, history and settings in one file, for a new computer or phone |
| **Keeps playing** | A lost connection, an unplugged sound device or a deleted video doesn't end your music |
| **Fits in** | Media keys, lock screen, tray, notifications, Discord status, [ListenBrainz](https://listenbrainz.org) |
| **Languages** | English and Arabic, with the whole window mirrored. [Add yours](docs/TRANSLATING.md) with one text file |

<table>
<tr>
<td width="50%"><img src="docs/screenshots/wrapped.webp" alt="Wrapped: minutes of music, top artist, streak and top songs"></td>
<td width="50%"><img src="docs/screenshots/arabic.webp" alt="Liquify in Arabic, mirrored from right to left"></td>
</tr>
<tr>
<td align="center"><sub>Wrapped, without waiting for December</sub></td>
<td align="center"><sub>In Arabic, from right to left</sub></td>
</tr>
<tr>
<td><img src="docs/screenshots/lyrics.webp" alt="The full player with synced lyrics"></td>
<td><img src="docs/screenshots/sound.webp" alt="The equaliser, bass boost and stereo width"></td>
</tr>
<tr>
<td align="center"><sub>The full player, with lyrics</sub></td>
<td align="center"><sub>Drag the curve, hear it at once</sub></td>
</tr>
</table>

## Jam: listen together

The same song, at the same moment, wherever your friends are. Press *Start a Jam*, send the link, and everyone who opens it hears what you play, when you play it. Pause, skip or jump to the chorus, and it happens for everyone.

<img src="docs/screenshots/jam.webp" alt="A Jam with four people: who's here, what plays, the host's two switches and what comes next">

**Close enough to sing along to.** Liquify lines devices up by what comes out of the speaker, not by what the player claims. Small gaps are closed by playing up to 1 % faster or slower, which you don't hear, instead of jumping. When Jam came out, we measured two devices less than a hundredth of a second apart. Bluetooth headphones that lag? Each guest can shift their own timing.

**Everyone brings their own music service.** Spotify Free, Premium, YouTube Music, SoundCloud or no account at all: it doesn't have to be the same one. Add a song from wherever you have it, and Liquify finds it where the host listens. Every song shows who added it.

**Two ways to use it**

| Apart | In the same room |
|---|---|
| Everyone hears the song on their own device, in time with each other | Only the host's speaker plays, and everyone adds songs from their own phone |

- **Joining takes seconds**: a link, a QR code to point a camera at, or an eight-character code you can read out loud.
- **The host decides** whether guests may pause and skip, and can remove someone. Adding songs is open to everyone.
- **Up to 32 people**, ten of them on the same internet connection.
- **It holds together**: when a connection drops, the Jam waits five minutes for it. A song that can't play for one person doesn't throw them out, and two people who press *Next* at once skip one song, not two.
- **Slowed songs stay slowed**: guests hear them exactly as slow as the host does.
- **Linux, Android and Windows together**, in one Jam.
- **No music goes through a server.** Each device plays the song itself. Only names, pictures, the songs and the place in them are passed on, without a log, and the room is deleted when the Jam ends.

Your friends are in Spotify's own app? Liquify can start and join **Spotify's Jam** too. Hosting one needs Premium, as in Spotify.

## Fourteen looks

Not colour schemes. Each look has its own controls, type, textures and way of moving: needles that swing with the music, an LCD with a spectrum, a page of ink that never animates. Pick one in *Settings → Desktop → Theme*.

<img src="docs/screenshots/themes.webp" alt="All fourteen looks: Liquid Glass, Walnut, Googol, Rolling Hills, Baghdad Nights, Five Apples, Phosphor, Slide to Unlock, Llama, Dot Matrix, Eleven Panes, Ulm, Inkpaper and Lights Out">

## Thirteen mini players

Only the glass, floating over your desktop with the picture behind it softly blurred. Press `Ctrl M`, and right-click it for the next one.

<img src="docs/screenshots/mini-players.webp" alt="All thirteen mini players, from a round cover to a tower with every button">

## On your phone

Not the desktop squeezed onto a small screen, but its own design: three places, one dock with your song on it, and sheets for the rest. With a widget for the home screen, Android Auto, and lock-screen controls.

<img src="docs/screenshots/phone.webp" alt="Liquify on a phone: an album, the full player, the library and Wrapped">

## Performance

Measured on the finished 1.0.0 program, on a desktop with an RTX 2070 SUPER under Linux:

| Result | What was measured |
|---|---|
| **0.4 s** | from starting it to the first picture on screen |
| **235 frames a second** | on average during animations on a 240 Hz screen, glass included |
| **165 MB** | of memory, window open, a library loaded |
| **0.00 s** | of processor time in 25 seconds at rest |

It follows your screen from 60 to 280 Hz. Songs from YouTube Music start in about a second, and the next one is ready before you press *Next*. How all this was measured, and how to check it on your own screen: [docs/TECHNICAL.md](docs/TECHNICAL.md#measurements).

## How it's built

About 75,000 lines of Liquify's own code, most of it Rust, and one code base for three systems.

- **Drawn on your graphics card.** The interface is native [Slint](https://slint.dev), not a web page. The glass is a set of shaders in a renderer Liquify extends itself: refraction, blur, and shapes that melt into each other.
- **Paced by your screen.** A frame is drawn only when something changed, exactly when the display is ready for it. At rest, nothing is drawn at all.
- **Its own playback engine** for files, YouTube Music, SoundCloud and radio, with songs decoded ahead so the next one is ready before this one ends.
- **Mirrored to the last button.** Right-to-left is done inside the toolkit, so every page, menu and mini player follows by itself.
- **Checked before every release** by more than 400 automated tests, among them one that makes sure every look stays readable.

The details, with every measurement: [docs/TECHNICAL.md](docs/TECHNICAL.md).

## Signing in

Only Spotify needs an account. Files, YouTube Music, SoundCloud and radio work without one.

**Spotify on a computer:** *Sign in with Spotify* opens Spotify's own page in your browser. If you're signed in there, it's one click.

**Spotify on a phone:** sign in on Spotify's page, or scan a code from your computer (*Settings → Account → Set up your phone*). The code brings YouTube Music and SoundCloud along. It is your sign-in, so don't share pictures of it. It hides itself after two minutes.

**YouTube Music and SoundCloud:** *Settings → Account → Sign in*. On Linux, Liquify takes the sign-in your default browser already has for that one site (Brave, Chrome, Chromium, Edge, Vivaldi, Opera, Firefox and its relatives), or opens the site's page there and goes on once you're in. It reads nothing else, only after you press Sign in, and your browser stays signed in. On Windows that works with Firefox; otherwise, in the Flatpak and on a phone, the site's page opens in a window that closes by itself.

Your playlists, albums and artists are then in *Library → YouTube Music*, Home is made for you, and a heart on a YouTube Music song likes it on your account too. Searching and playing stay signed out, so what you play isn't added to your YouTube history.

## Where the sound comes from

Out of the box, Liquify plays Spotify's songs from YouTube Music: it finds each one by title, artist and length (119 of 120 in a real library) and plays it on its own engine. Your playlists, covers and hearts stay Spotify's. Spotify's hidden player then never has to start, which saves around 500 MB of memory on a computer, and every song gets gapless playback and the equaliser. The catch: Spotify doesn't count these plays.

Prefer Spotify's own sound? Switch off *Settings → Playback → Play everything from YouTube Music*. Spotify's songs then play through its own web player, hidden inside Liquify (Linux and Android). The rare song that's missing on YouTube Music plays there too, and your list goes on after it.

## Privacy

Liquify has no servers that collect anything: no analytics, no crash reports, no advertising ID. Your library, history and sign-ins stay on your device. Which services it talks to, and what each one learns, is listed in [docs/PRIVACY.md](docs/PRIVACY.md).

## Shortcuts

| Key | Does | Key | Does |
|---|---|---|---|
| `Space` | Play / pause | `Ctrl K` or `/` | Search |
| `Ctrl` `←` `→` | Previous / next | `Ctrl F` | Find in the open list |
| `Shift` `←` `→` | Seek 10 seconds | `Q` · `L` · `F` | Queue · lyrics · full player |
| `Ctrl` `↑` `↓` · `M` | Volume · mute | `Ctrl M` | Mini player |
| `S` · `R` | Shuffle · repeat | `?` | All shortcuts |

## FAQ

**Does Spotify Free really play full songs?**<br>
Yes. They play from YouTube Music, or, with that switched off, through Spotify's own web player running as a hidden engine, signed in as you.

**What about ads?**<br>
Spotify Free has ads when its songs play through Spotify's player. Liquify has an optional ad blocker (Settings → Account, on by default) that swaps ad audio for silence. It's against Spotify's terms of use, so switch it off if you'd rather keep the ads. YouTube Music's songs are played directly, without its web player, which is against YouTube's terms too.

**Some songs have a little globe?**<br>
Spotify doesn't have them in your country. Liquify plays another release of the same recording, your own copy, or YouTube Music's.

**Is my login safe?**<br>
You sign in on Spotify's, Google's or SoundCloud's own page, and Liquify doesn't read your password. On a computer it can take a sign-in from your browser: only when you press Sign in, only that service's, from a copy it deletes at once. Google changes the key of a YouTube Music sign-in every while, so Liquify then looks up the new one in the same browser, for that same sign-in only. It keeps the sign-ins themselves (tokens of Spotify and SoundCloud, session cookies of YouTube Music) in your home folder (on Android: its private storage), readable only by you. *Sign out* deletes them.

**Where is my music?**<br>
Liquify reads `~/Music` by default (on Android: Music and Download). Add other folders in Settings → Library on a computer.

**How do I move to a new computer or phone?**<br>
Settings → Library → *Back up* makes one file with your playlists, hearts, history and settings. Choose *Restore* in the new one. Sign in again there: sign-ins are never in the file.

**How do I uninstall?**<br>
`flatpak uninstall --user io.github.Abbas_AG.Riffle` (add `--delete-data` to remove your settings too). Riffle is Liquify's old name. On Windows: *Settings → Apps → Liquify → Uninstall* (your library stays in `%APPDATA%\liquify`: delete that too to remove everything).

**No sound with Spotify at first?**<br>
On Linux the first song through Spotify's own player downloads Google's Widevine module, as Firefox does. Give it a few seconds on the first go.

**Something's broken?**<br>
Settings → About → *Save log*, then [open an issue](https://github.com/Abbas-AG/liquify/issues).

## Build it yourself

<details>
<summary><b>Flatpak (any distro)</b></summary>

```bash
flatpak install --user flathub org.flatpak.Builder
cd packaging/flatpak
flatpak run org.flatpak.Builder --user --install-deps-from=flathub --force-clean --repo=repo build io.github.Abbas_AG.Riffle.yml
flatpak build-bundle --runtime-repo=https://dl.flathub.org/repo/flathub.flatpakrepo repo liquify.flatpak io.github.Abbas_AG.Riffle
flatpak install --user liquify.flatpak
```
</details>

<details>
<summary><b>Arch Linux package</b></summary>

```bash
cargo build --release
cd packaging/arch && makepkg -f && sudo pacman -U liquify-*.pkg.tar.zst
```
</details>

<details>
<summary><b>Plain cargo (for hacking on it)</b></summary>

Needs Rust ≥ 1.88, Qt ≥ 6.8 with Qt WebEngine (for Spotify Free), PipeWire, and the Inter font.

```bash
cargo run --release
cmake -S player -B player/build && cmake --build player/build   # Spotify Free engine
cargo test
```
</details>

<details>
<summary><b>Android</b></summary>

See **[docs/ANDROID.md](docs/ANDROID.md)**.
</details>

<details>
<summary><b>Windows (built on Linux)</b></summary>

See **[docs/WINDOWS.md](docs/WINDOWS.md)**.
</details>

The technical documentation is in [docs/TECHNICAL.md](docs/TECHNICAL.md). Bug reports, translations and pull requests are welcome.

## Credits

- UI: [Slint](https://slint.dev) (Royalty-free license, see Settings → About) with a tuned [femtovg](https://github.com/femtovg/femtovg) renderer
- Spotify: [librespot](https://github.com/librespot-org/librespot) (MIT)
- Liquid Glass material ported from [Glass-HQ/liquid-glass](https://github.com/Glass-HQ/liquid-glass) (MIT); jelly motion inspired by [liquid-glass-react](https://github.com/rdev/liquid-glass-react) and [liquid_glass_widgets](https://github.com/sdegenaar/liquid_glass_widgets)
- YouTube Music: an approach learned from [limusic](https://github.com/SimoHypers/limusic)
- The phone's code scanner: [ZXing](https://github.com/zxing/zxing) (Apache-2.0)
- MP3s: [LAME](https://lame.sourceforge.io) (LGPL), through [mp3lame-encoder](https://github.com/DoumanAsh/mp3lame-encoder)
- Font: [Inter](https://rsms.me/inter/) (SIL OFL)

Liquify is [MIT licensed](LICENSE). Spotify, YouTube Music and SoundCloud are trademarks of their owners. Liquify isn't affiliated with or endorsed by any of them.
