#!/usr/bin/env bash
# androidx.webkit 1.18.0 (Apache-2.0) for the Android app's Java: the web player's host
# (WebPlayerHost.java) injects Liquify's bridge at document start with
# WebViewCompat.addDocumentStartJavaScript, which only androidx.webkit reaches. Of
# androidx.core it uses one method at run time, PackageInfoCompat.getLongVersionCode, which
# packaging/android/java/androidx/core/content/pm/PackageInfoCompat.java provides (the rest
# of what it references is for parts Liquify doesn't use). Prints the path of its
# classes.jar, checked
# against the pinned SHA-256 of the AAR from Google's Maven repository.
set -euo pipefail
v=1.18.0
dir="${XDG_CACHE_HOME:-$HOME/.cache}/liquify-android"
aar="$dir/androidx-webkit-$v.aar"
jar="$dir/androidx-webkit-$v.jar"
mkdir -p "$dir"
if [[ ! -f $jar ]]; then
    [[ -f $aar ]] || curl -sSL --fail -o "$aar" "https://dl.google.com/android/maven2/androidx/webkit/webkit/$v/webkit-$v.aar"
    echo "f15a0bd7d51f4bb8dffdd3a2cf5829f9a7de9ad4ba2682fa85d619032050581f  $aar" | sha256sum -c --quiet -
    unzip -o -q -p "$aar" classes.jar > "$jar.part" && mv "$jar.part" "$jar"
fi
echo "$jar"
