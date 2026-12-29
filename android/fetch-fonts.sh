#!/usr/bin/env bash
# Inter 4.1 for the Android and Windows apps, from the release the Flatpak uses (checked
# against the pinned SHA-256): packaging/android/assets/fonts/Inter.ttc. Of its 36 fonts
# Liquify draws with the upright ones from Light to Black; without the others, and the
# letters' alternative shapes nothing turns on, 13 MB are 3. Needs Python's fonttools.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
out="$here/../packaging/android/assets/fonts"
# (One from before 0.8 is the whole file.)
[[ -f $out/Inter.ttc && $(stat -c %s "$out/Inter.ttc") -lt 8000000 ]] && exit 0
cache="${XDG_CACHE_HOME:-$HOME/.cache}/liquify-android"
zip="$cache/Inter-4.1.zip"
mkdir -p "$cache" "$out"
[[ -f $zip ]] || curl -sSL --fail -o "$zip" https://github.com/rsms/inter/releases/download/v4.1/Inter-4.1.zip
echo "9883fdd4a49d4fb66bd8177ba6625ef9a64aa45899767dde3d36aa425756b11e  $zip" | sha256sum -c --quiet -
unzip -o -q -j "$zip" Inter.ttc -d "$cache"
python3 - "$cache/Inter.ttc" "$out/Inter.ttc" <<'PY'
import sys
from fontTools import subset
from fontTools.ttLib import TTCollection

fonts = TTCollection(sys.argv[1])
fonts.fonts = [f for f in fonts.fonts if f["OS/2"].usWeightClass >= 300 and not f["OS/2"].fsSelection & 1]
options = subset.Options(hinting=False, glyph_names=False, notdef_outline=True, name_IDs=["*"])
for font in fonts.fonts:
    cut = subset.Subsetter(options)
    cut.populate(unicodes=[c for c in font.getBestCmap() if not 0xE000 <= c <= 0xF8FF])
    cut.subset(font)
fonts.save(sys.argv[2])
PY
rm "$cache/Inter.ttc"
