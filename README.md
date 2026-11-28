<div align="center">

<img src="assets/128x128@2x.png" width="112" alt="Liquify icon">

# Liquify

### Your music and Spotify, in liquid glass. 🫧🎧

A native Linux music player that feels like jelly and runs like a rocket.<br>
Your own files, Spotify Premium *and* Spotify Free — in one tiny, buttery-smooth app.

<sub>Formerly <b>Riffle</b>: same app, new name. Updating keeps your settings, library and sign-in.</sub>

[![Download](https://img.shields.io/github/v/release/Abbas-AG/liquify?label=download&color=8b5cf6&style=for-the-badge)](https://github.com/Abbas-AG/liquify/releases/latest)
![Linux](https://img.shields.io/badge/Linux-any%20distro-1793d1?style=for-the-badge&logo=linux&logoColor=white)
![Rust](https://img.shields.io/badge/made%20with-Rust-dea584?style=for-the-badge&logo=rust&logoColor=white)
![MIT](https://img.shields.io/badge/license-MIT-22c55e?style=for-the-badge)

<img src="docs/screenshots/now-playing.webp" width="860" alt="Liquify's Now Playing screen">

</div>

---

## ⚡ Install in one line

```bash
curl -fsSL https://raw.githubusercontent.com/Abbas-AG/liquify/main/install.sh | sh
```

That's it. Liquify shows up in your app menu. 🎉

Works on **Ubuntu, Fedora, Debian, Mint, Pop!_OS, Arch, Manjaro, openSUSE, Zorin, elementary, Void…** — anything that runs Flatpak (the script sets Flatpak up if you don't have it).

<details>
<summary><b>Rather click than type?</b></summary>

1. Download **[liquify.flatpak](https://github.com/Abbas-AG/liquify/releases/latest/download/liquify.flatpak)**
2. Double-click it — GNOME Software or KDE Discover installs it.

</details>

**Updates are automatic-ish:** when a new version is out, Liquify pops up *"Liquify X is out — Update"*. One click, it installs and restarts. ✨

---

## ✨ What it does

|  |  |
|---|---|
| 🎵 **Your music** | FLAC, ALAC, WAV, AIFF, MP3, Ogg, AAC, WavPack — gapless and bit-perfect |
| 🟢 **Spotify Premium** | Plays right inside Liquify |
| 🆓 **Spotify Free** | Full songs, through Spotify's own player running hidden inside Liquify. No browser, no Spotify app |
| 🔑 **One sign-in** | On Spotify's own page. Then it just stays signed in |
| 🫧 **Liquid Glass** | Real refracting glass, jelly sliders, springy switches, glowing light that follows your pointer |
| 🚀 **Fast** | Draws at your monitor's refresh rate (60 → 280 Hz) and uses **zero CPU when idle** |
| 🎚️ **Sound** | Bass boost, 7-band EQ with presets, stereo width, reverb |
| 🎤 **Extras** | Synced lyrics, queue, mini player, media keys, lock-screen controls, tray, notifications |

<table>
<tr>
<td><img src="docs/screenshots/library.webp" alt="Albums"></td>
<td><img src="docs/screenshots/album.webp" alt="An album"></td>
</tr>
<tr>
<td align="center"><sub>Your albums, as glass cards</sub></td>
<td align="center"><sub>Album pages lit by their cover</sub></td>
</tr>
<tr>
<td colspan="2"><img src="docs/screenshots/sound.webp" alt="Sound effects"></td>
</tr>
<tr>
<td colspan="2" align="center"><sub>Drag the EQ, crank the bass</sub></td>
</tr>
</table>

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
| `Q` · `L` · `F` | Queue · lyrics · full-screen player |
| `Ctrl M` | Mini player |

---

## 🤔 FAQ

**Does Spotify Free really play full songs?**<br>
Yes. Liquify runs Spotify's own web player as a hidden engine, so it plays exactly what Spotify's website would — signed in as you.

**What about ads?**<br>
Spotify Free has ads. Liquify has an optional ad blocker (Settings → Account, on by default) that swaps ad audio for silence. It's against Spotify's terms of use — switch it off if you'd rather keep Spotify's ads. Song plays are still reported to Spotify as usual.

**Some songs are greyed out?**<br>
They aren't available in your country. Liquify shows them like Spotify does and skips them.

**Is my login safe?**<br>
You sign in on Spotify's own page in your own browser, and none of Liquify's code runs on it, so Liquify never reads your password. It keeps Spotify's tokens in your home folder, readable only by you.

**Where is my music?**<br>
Liquify reads `~/Music` by default. Add other folders in Settings → Library.

**How do I uninstall?**<br>
`flatpak uninstall --user io.github.Abbas_AG.Riffle` (add `--delete-data` to remove your settings too).

**It says it can't start Spotify's player / no sound with Spotify Free?**<br>
The first Free play downloads Google's Widevine module (like Firefox does). Give it a few seconds on the first go.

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

Curious how it all works — the glass renderer, the Spotify engine, the measurements? Read **[docs/TECHNICAL.md](docs/TECHNICAL.md)**. What changed: **[CHANGELOG.md](CHANGELOG.md)**.

---

## 💜 Credits

- UI: [Slint](https://slint.dev) (Royalty-free license — see Settings → About) with a tuned [femtovg](https://github.com/femtovg/femtovg) renderer
- Spotify: [librespot](https://github.com/librespot-org/librespot) (MIT)
- Liquid Glass material ported from [Glass-HQ/liquid-glass](https://github.com/Glass-HQ/liquid-glass) (MIT); jelly motion inspired by [liquid-glass-react](https://github.com/rdev/liquid-glass-react) and [liquid_glass_widgets](https://github.com/sdegenaar/liquid_glass_widgets)
- Font: [Inter](https://rsms.me/inter/) (SIL OFL)

Liquify is MIT licensed. Spotify is a trademark of Spotify AB; Liquify isn't affiliated with or endorsed by Spotify.

<div align="center"><sub>Made with 🎧 and way too many springs.</sub></div>
