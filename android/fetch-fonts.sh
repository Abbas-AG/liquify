#!/usr/bin/env bash
# Inter 4.1 for the Android app (the same release and file as the Flatpak manifest):
# packaging/android/assets/fonts/Inter.ttc, checked against the pinned SHA-256.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
out="$here/../packaging/android/assets/fonts"
[[ -f $out/Inter.ttc ]] && exit 0
zip="${XDG_CACHE_HOME:-$HOME/.cache}/liquify-android/Inter-4.1.zip"
mkdir -p "$(dirname "$zip")" "$out"
[[ -f $zip ]] || curl -sSL --fail -o "$zip" https://github.com/rsms/inter/releases/download/v4.1/Inter-4.1.zip
echo "9883fdd4a49d4fb66bd8177ba6625ef9a64aa45899767dde3d36aa425756b11e  $zip" | sha256sum -c --quiet -
unzip -o -q -j "$zip" Inter.ttc -d "$out"
