#!/bin/sh
# Liquify installer — works on any Linux distribution with Flatpak (and sets
# Flatpak up when it's missing).
#
#   curl -fsSL https://raw.githubusercontent.com/Abbas-AG/liquify/main/install.sh | sh
#
# Run it again any time to update. Uninstall:
#   flatpak uninstall --user io.github.Abbas_AG.Riffle
set -eu

APP=io.github.Abbas_AG.Riffle
BUNDLE_URL=https://github.com/Abbas-AG/liquify/releases/latest/download/liquify.flatpak

if [ -t 1 ]; then
    P='\033[1;35m'; G='\033[1;32m'; R='\033[1;31m'; B='\033[1m'; D='\033[2m'; N='\033[0m'
else
    P=''; G=''; R=''; B=''; D=''; N=''
fi
say()  { printf "${P}♪${N} %s\n" "$*"; }
ok()   { printf "${G}✓${N} %s\n" "$*"; }
die()  { printf "${R}✗${N} %s\n" "$*" >&2; exit 1; }

printf "\n${P}${B}  ╭──────────────────────────────╮\n  │   Liquify  ·  liquid music   │\n  ╰──────────────────────────────╯${N}\n\n"

[ "$(uname -s)" = Linux ] || die "Liquify is a Linux app."
[ "$(uname -m)" = x86_64 ] || die "Liquify is built for 64-bit PCs (x86_64) for now."
command -v curl >/dev/null 2>&1 || die "curl is needed (it's how you ran this, so this is unusual)."

# 1. Flatpak
if ! command -v flatpak >/dev/null 2>&1; then
    say "Liquify runs as a Flatpak, which isn't installed yet. Installing it (your password may be asked)…"
    SUDO=""
    [ "$(id -u)" -ne 0 ] && SUDO=sudo
    if command -v apt-get >/dev/null 2>&1; then $SUDO apt-get update -qq && $SUDO apt-get install -y flatpak
    elif command -v dnf >/dev/null 2>&1; then $SUDO dnf install -y flatpak
    elif command -v pacman >/dev/null 2>&1; then $SUDO pacman -S --needed --noconfirm flatpak
    elif command -v zypper >/dev/null 2>&1; then $SUDO zypper --non-interactive install flatpak
    elif command -v xbps-install >/dev/null 2>&1; then $SUDO xbps-install -Sy flatpak
    elif command -v apk >/dev/null 2>&1; then $SUDO apk add flatpak
    elif command -v eopkg >/dev/null 2>&1; then $SUDO eopkg install -y flatpak
    elif command -v emerge >/dev/null 2>&1; then $SUDO emerge --ask=n sys-apps/flatpak
    else die "Couldn't install Flatpak for you. Follow https://flatpak.org/setup/ and run this again."
    fi
    FRESH_FLATPAK=1
    ok "Flatpak installed"
fi

# 2. Flathub (where Liquify's runtime comes from)
flatpak remote-add --user --if-not-exists flathub https://dl.flathub.org/repo/flathub.flatpakrepo
ok "Flathub ready"

# 3. The latest Liquify
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT
say "Downloading the latest Liquify…"
curl -fL --progress-bar -o "$TMP/liquify.flatpak" "$BUNDLE_URL" || die "Download failed. Check your connection and try again."

say "Installing (the first time also fetches the KDE runtime, ~400 MB)…"
flatpak install --user -y --noninteractive --reinstall "$TMP/liquify.flatpak"

VERSION=$(flatpak info --user "$APP" 2>/dev/null | sed -n 's/^ *Version: *//p' | head -n1)
printf "\n${G}${B}  Liquify ${VERSION} is installed!${N} 🎶\n\n"
printf "  Open it from your app menu, or run:  ${B}flatpak run %s${N}\n" "$APP"
if [ "${FRESH_FLATPAK:-0}" = 1 ]; then
    printf "  ${D}(Flatpak is new on this computer: log out and back in once so Liquify shows up in your menu.)${N}\n"
fi
printf "  ${D}Liquify tells you when there's an update. Uninstall: flatpak uninstall --user %s${N}\n\n" "$APP"
