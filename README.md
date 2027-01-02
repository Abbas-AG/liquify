<div align="center">

<img src="assets/128x128@2x.png" width="112" alt="Liquify icon">

# Liquify

### Your music, Spotify, YouTube Music and SoundCloud, in liquid glass. 🫧🎧

A native music player for Linux, Android and Windows that feels like jelly and runs like a rocket.<br>
Your own files, Spotify (Premium *and* Free), YouTube Music (with your account, or with none) and SoundCloud, in one buttery-smooth app.

[![Download](https://img.shields.io/github/v/release/Abbas-AG/liquify?label=download&color=8b5cf6&style=for-the-badge)](https://github.com/Abbas-AG/liquify/releases/latest)
![Linux](https://img.shields.io/badge/Linux-any%20distro-1793d1?style=for-the-badge&logo=linux&logoColor=white)
![Android](https://img.shields.io/badge/Android-8%2B-3ddc84?style=for-the-badge&logo=android&logoColor=white)
![Windows](https://img.shields.io/badge/Windows-early%20build-0078d4?style=for-the-badge)
![Rust](https://img.shields.io/badge/made%20with-Rust-dea584?style=for-the-badge&logo=rust&logoColor=white)
![MIT](https://img.shields.io/badge/license-MIT-22c55e?style=for-the-badge)

<img src="docs/screenshots/now-playing.webp" width="860" alt="The full player: a moonlit cover above glass controls">

</div>

---

## ⚡ Install

**Linux**, any distribution:

```bash
curl -fsSL https://raw.githubusercontent.com/Abbas-AG/liquify/main/install.sh | sh
```

It shows up in your app menu. 🎉 The script sets Flatpak up if you don't have it. On **Arch** use Liquify's own repository instead, and it updates with the rest of your system: add this to the end of `/etc/pacman.conf`, then `sudo pacman -Syu liquify`.

```ini
[liquify]
SigLevel = Optional TrustAll
Server = https://github.com/Abbas-AG/liquify/releases/latest/download
```

**Android** 8 or newer (64-bit ARM): download **[liquify.apk](https://github.com/Abbas-AG/liquify/releases/latest/download/liquify.apk)** and open it. Android asks once to allow apps from your browser.

**Windows** 10 or 11 (64-bit), an early build: download **[liquify.exe](https://github.com/Abbas-AG/liquify/releases/latest/download/liquify.exe)** and run it. It sets itself up the first time: a Start menu entry, a desktop shortcut, *Play with Liquify* when you right-click music, and *Uninstall* in Settings → Apps. It isn't signed yet, so Windows asks once (*More info → Run anyway*): [code signing policy](docs/CODE_SIGNING.md). [What works and what to expect](docs/WINDOWS.md).

<details>
<summary><b>Rather click than type on Linux?</b></summary>

1. Download **[liquify.flatpak](https://github.com/Abbas-AG/liquify/releases/latest/download/liquify.flatpak)**
2. Double-click it: GNOME Software or KDE Discover installs it.

</details>

When a new version is out, Liquify says *"Liquify X is out"*, and one click installs it. (Arch asks for your password, Android for a tap on *Install*.)

---

## 🆕 New in 1.0

- 🗣️ **Liquify speaks Arabic**, mirrored from right to left. [Add your language](docs/TRANSLATING.md): it takes one text file and no building.
- 📻 **Internet radio**: more than 50,000 stations, with the song that's on.
- 🛟 **Backup and restore**: playlists, hearts, history and settings in one file.
- 🧊 **Thirteen mini players**, from a round cover to a tower with every button.
- 📈 **Lists that fill themselves** (most played, recently added, not heard for a while), and your plays on ListenBrainz if you like.
- 📱 **A widget for your home screen and Android Auto.**
- ➕ **Any song into any playlist**: YouTube Music's, and Spotify's too, from wherever the song is.
- 🔊 **Louder than 100 %** without the crackle, and menus that flow out of what you pressed.

## 🆕 New in 0.10

- 🌍 **Lyrics in your language**: pick one of 31 behind the globe, and each line has its translation right under it.
- 🎯 **Spotify's player does what you ask**: only the song you picked is heard, and shuffle, repeat and quick skips work again.
- 🪟 **Windows, gone over**: right on older Intel graphics, fits any screen, restarts quicker, and says why when it can't start.
- ⬇️ **Downloads finish** after you closed Liquify, and songs you move keep their playlists and hearts.

## 🆕 New in 0.8.0

- 📱 **Android, made anew.** Three places, one dock with your song on it, big sheets for the rest. Twice as smooth on small phones, lighter on the battery, and it opens finished.
- 🖼️ **The right cover, always**, however fast you skip.
- 🧩 **Playlists on your device take any song**: Spotify's, YouTube Music's, SoundCloud's and your own files.
- 🛟 **Your list goes on**: a song only Spotify has plays there and the queue stays yours. A call or a voice message pauses the music and gives it back.

And from 0.6.0:

- 🎉 **Jam.** The same song at the same moment with friends anywhere, or one speaker everyone adds songs to. Any account, free ones too.

## 🆕 New in 0.5.1

- 🪶 **Much less memory** on Linux when a song needs the hidden player: around 200 MB less, and the player closes 20 seconds after it's last needed.
- 🛟 **Nothing lost**: likes made offline are kept, and songs on an unplugged drive stay in your library and playlists.

## 🆕 New in 0.5.0

- ⬇️ **Downloads.** Any song, or a whole album, playlist or your Liked Songs, plays without a connection, on a page of its own. Spotify's songs too.
- 💾 **Save as MP3**, one song or all of them, into Music/Liquify with their covers.
- 🧈 **Smoother everywhere**: the mini player, pages and lists open without a stall.

## 🆕 New in 0.3.0

- 🟥 **Your own YouTube Music.** Sign in and your playlists, albums, artists and likes are in Library, with a Home made for you. Still optional.
- 🎁 **Wrapped, all year round.** Minutes, top songs and artists, streaks. It counts everything Liquify plays, and stays on your device.
- 🪟 **Windows** (early): one `liquify.exe`, no browser inside. [What to expect](docs/WINDOWS.md).
- 🛟 **Music that doesn't stop**: a lost connection, a dead sound device or a deleted video no longer ends your list.

And from 0.2.1:

- 🔀 **Everything plays from YouTube Music, out of the box.** Your Spotify playlists, covers and hearts stay, and Spotify's hidden player never has to start. Prefer Spotify's own sound? [One switch](#-play-everything-from-youtube-music).
- 👆 **Swiping the cover always moves on** to the next song on your phone, and the "Spotify is busy" message stays out of the way.

And from 0.2.0:

- 🟥 **YouTube Music, built in.** No account. Home, search, albums, playlists, artists, radio and lyrics, played by Liquify's own engine.
- 🟧 **SoundCloud, built in.** Search, Home, artists, sets, radio and pasted links, on the same engine. No account needed; sign in and your likes, playlists, albums and the artists you follow are in Library.
- 🪶 **Spotify songs from YouTube Music too**: same lists, same covers, same hearts, and about 510 MB less memory on a computer.
- 📱 **Two ways to sign in on your phone**: Spotify's page, or scan a code from your computer.
- ⚡ **Quicker everywhere**: you're in a second after signing in, and Spotify songs start in about 2 s.
- 🌍 **Songs Spotify doesn't have in your country** play anyway, from another release of them or from YouTube Music.
- ❄️ **Snow.** With real six-armed crystals. It settles when you stop looking at it (and you can switch it off).

Everything else is in the **[changelog](CHANGELOG.md)**.

<table>
<tr>
<td><img src="docs/screenshots/playlist.webp" alt="A Spotify playlist, playing"></td>
<td><img src="docs/screenshots/youtube-music.webp" alt="YouTube Music's Home with Christmas lights"></td>
</tr>
<tr>
<td align="center"><sub>Your Spotify playlists, lit by the song</sub></td>
<td align="center"><sub>YouTube Music, no account needed</sub></td>
</tr>
<tr>
<td><img src="docs/screenshots/album.webp" alt="An album page with recommended songs"></td>
<td><img src="docs/screenshots/sound.webp" alt="The equaliser"></td>
</tr>
<tr>
<td align="center"><sub>Album pages, with songs that go with them</sub></td>
<td align="center"><sub>Drag the EQ, crank the bass</sub></td>
</tr>
<tr>
<td colspan="2"><img src="docs/screenshots/wrapped.webp" alt="Wrapped: minutes of music, top artist, streak and top songs"></td>
</tr>
<tr>
<td colspan="2" align="center"><sub>Wrapped, any day of the year</sub></td>
</tr>
</table>

### On your phone

<table>
<tr>
<td><img src="docs/screenshots/phone-home.webp" alt="Home on a phone"></td>
<td><img src="docs/screenshots/phone-now-playing.webp" alt="The full player on a phone"></td>
<td><img src="docs/screenshots/phone-sign-in.webp" alt="The two ways to sign in on a phone"></td>
</tr>
<tr>
<td align="center"><sub>Home</sub></td>
<td align="center"><sub>Swipe the cover for the next song</sub></td>
<td align="center"><sub>Sign in here, or scan a code</sub></td>
</tr>
</table>

---

## ✨ What it does

|  |  |
|---|---|
| 🎵 **Your music** | FLAC, ALAC, WAV, AIFF, MP3, Ogg, AAC, WavPack: gapless and bit-perfect, or all at the same loudness (ReplayGain); playlists in and out as M3U |
| 🟢 **Spotify Premium and Free** | Your library with full songs, no Spotify app needed |
| 🟥 **YouTube Music** | Songs start in about a second, the next one is ready before you press Next, and played songs stay on your device for offline. Sign in for your own library, likes and Home, or don't |
| 📻 **Internet radio** | More than 50,000 stations by name, country or kind of music, from the open [Radio Browser](https://www.radio-browser.info) directory |
| ⬇️ **Downloads** | Any song or whole list kept on your device to play offline, and saved as MP3 if you like |
| 🎁 **Wrapped** | Your minutes, top songs, artists and albums, and streaks, whenever you like; counted on [ListenBrainz](https://listenbrainz.org) too if you connect it |
| 🛟 **Keeps playing** | A lost connection, a sound device that goes away or a deleted video doesn't end your music |
| 🔀 **One or the other** | Spotify's library with YouTube Music's sound (the default), or through Spotify's own player running hidden inside Liquify |
| 🫧 **Liquid Glass** | Real refracting glass, jelly sliders, springy switches, light that follows your pointer |
| 🚀 **Fast** | Draws at your screen's refresh rate (60 → 280 Hz) and uses next to nothing when idle |
| 🎚️ **Sound** | Bass boost, 7-band EQ with presets, stereo width, reverb (reverb on Linux only) |
| 🎤 **Extras** | Synced lyrics, translated if you like, queue, Smart Shuffle, media keys, lock-screen controls, tray, notifications |
| 🧊 **Mini player** | Thirteen layouts of just the liquid glass, floating over your desktop with it softly blurred behind (computers) |
| 🗣️ **Your language** | English and Arabic so far; [add yours](docs/TRANSLATING.md) |

---

## 🔑 Signing in

Nothing needs an account except Spotify. Local music, YouTube Music and SoundCloud work without one.

### Spotify

**On a computer:** click *Sign in with Spotify*. Spotify's own page opens in your browser. Signed in there already, it's one click. *Copy link* opens it in another browser on the same computer.

**On a phone**, pick one:

1. **Sign in with Spotify**: Spotify's page opens in your phone's browser, and Liquify goes on by itself.
2. **Scan the code on your computer**: it brings Spotify, YouTube Music and SoundCloud at once. If Liquify on your computer is signed in, open *Settings → Account → Set up your phone* there and point your phone at the code. No password.

> The code *is* your sign-in: anyone who scans it is signed in as you. It hides itself after two minutes. Don't share pictures of it.

### YouTube Music and SoundCloud

*Settings → Account → Sign in*. On Linux, Liquify takes the sign-in your default browser already has for that one site (Brave, Chrome, Chromium, Edge, Vivaldi, Opera, Firefox and its relatives), or opens the site's page there and goes on once you're in. It reads nothing else, only after you press Sign in, and your browser stays signed in. On Windows that works with Firefox; otherwise, in the Flatpak and on a phone, the site's page opens in a window that closes by itself.

Your playlists, albums and artists are then in *Library → YouTube Music*, Home is made for you, and a heart on a YouTube Music song likes it on your account too. Searching and playing stay signed out, so what you play isn't added to your YouTube history.

---

## 🔀 Play everything from YouTube Music

On by default. To hear Spotify songs from Spotify instead, switch it off in *Settings → Playback → Play everything from YouTube Music*.

<img src="docs/screenshots/play-from-youtube.webp" alt="The switch in Settings">

Liquify finds each of your Spotify songs on YouTube Music by title, artist and length (119 of 120 in a real library), remembers it, and plays it on its own engine. Playlists, likes and covers stay Spotify's. The rare song that isn't there plays on Spotify's player, and your list goes on after it.

Good for: less memory and battery, gapless playback, the equaliser on everything, and songs missing on Spotify in your country. The catch: Spotify doesn't count these plays, so they don't shape its recommendations or its Wrapped. Liquify's own Wrapped counts them.

---

## 🎁 Wrapped

In the sidebar, or behind your picture on a phone: a year, the last 30 days, or all time. It counts everything Liquify plays, from 30 seconds on: your files, YouTube Music, and Spotify's songs wherever their sound came from.

It's worked out on your device, from what that device played, and nothing is sent anywhere. Your computer and your phone each have their own.

---

## 🎹 Shortcuts

| Key | Does |
|---|---|
| `Space` | Play / pause |
| `Ctrl` `←` `→` | Previous / next |
| `Shift` `←` `→` | Seek 10 s |
| `Ctrl` `↑` `↓` · `M` | Volume · mute |
| `S` · `R` | Shuffle · repeat |
| `Ctrl K` or `/` | Search |
| `Ctrl F` | Find in the open list |
| `Q` · `L` · `F` | Queue · lyrics · full-screen player |
| `Ctrl M` | Mini player |

---

## 🤔 FAQ

**Does Spotify Free really play full songs?**<br>
Yes. They play from YouTube Music, or, with that switched off, through Spotify's own web player running as a hidden engine, signed in as you.

**What about ads?**<br>
Spotify Free has ads when its songs play through Spotify's player. Liquify has an optional ad blocker (Settings → Account, on by default) that swaps ad audio for silence. It's against Spotify's terms of use, so switch it off if you'd rather keep the ads. YouTube Music's songs are played directly, without its web player, which is against YouTube's terms too.

**Some songs have a little globe?**<br>
Spotify doesn't have them in your country. Liquify plays another release of the same recording, your own copy, or YouTube Music's.

**Is my login safe?**<br>
You sign in on Spotify's, Google's or SoundCloud's own page, and Liquify doesn't read your password. On a computer it can take a sign-in from your browser: only when you press Sign in, only that service's, from a copy it deletes at once. Google changes the key of a YouTube Music sign-in every while, so Liquify then looks up the new one in the same browser, for that same sign-in only. It keeps the sign-ins themselves (tokens of Spotify and SoundCloud, session cookies of YouTube Music) in your home folder (on Android: its private storage), readable only by you. *Sign out* deletes them.

**What does it send, and to whom?**<br>
Nothing to us. Which services it talks to, and what each one gets: [Privacy](docs/PRIVACY.md).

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

---

## 🛠️ Build it yourself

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

Curious how it all works — the glass renderer, the Spotify engine, the measurements? Read **[docs/TECHNICAL.md](docs/TECHNICAL.md)**. What changed: **[CHANGELOG.md](CHANGELOG.md)**.

---

## 💜 Credits

- UI: [Slint](https://slint.dev) (Royalty-free license — see Settings → About) with a tuned [femtovg](https://github.com/femtovg/femtovg) renderer
- Spotify: [librespot](https://github.com/librespot-org/librespot) (MIT)
- Liquid Glass material ported from [Glass-HQ/liquid-glass](https://github.com/Glass-HQ/liquid-glass) (MIT); jelly motion inspired by [liquid-glass-react](https://github.com/rdev/liquid-glass-react) and [liquid_glass_widgets](https://github.com/sdegenaar/liquid_glass_widgets)
- YouTube Music: an approach learned from [limusic](https://github.com/SimoHypers/limusic)
- The phone's code scanner: [ZXing](https://github.com/zxing/zxing) (Apache-2.0)
- MP3s: [LAME](https://lame.sourceforge.io) (LGPL), through [mp3lame-encoder](https://github.com/DoumanAsh/mp3lame-encoder)
- Font: [Inter](https://rsms.me/inter/) (SIL OFL)

Liquify is MIT licensed. Spotify is a trademark of Spotify AB, and YouTube Music of Google LLC; Liquify isn't affiliated with or endorsed by either.

<div align="center"><sub>Made with 🎧 and way too many springs.</sub></div>
