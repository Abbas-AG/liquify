#!/usr/bin/env bash
# ZXing core 3.5.4 (Apache-2.0), the QR reader behind "Scan the code on your computer"
# (ScanActivity.java). Prints the path of its jar, checked against the pinned SHA-256.
set -euo pipefail
v=3.5.4
dir="${XDG_CACHE_HOME:-$HOME/.cache}/liquify-android"
jar="$dir/zxing-core-$v.jar"
mkdir -p "$dir"
if [[ ! -f $jar ]]; then
    curl -sSL --fail -o "$jar.part" "https://repo1.maven.org/maven2/com/google/zxing/core/$v/core-$v.jar"
    echo "71de5d89341b5fcf5dd89da7f44e84d825d0e084cdf3ec77c9abe26b0f0ceb13  $jar.part" | sha256sum -c --quiet -
    mv "$jar.part" "$jar"
fi
echo "$jar"
