#!/usr/bin/env bash
# Build, package and sign an arm64 APK from a Rust cdylib crate (NativeActivity, no Gradle).
#
#   android/build-apk.sh <crate-dir> <AndroidManifest.xml> <out.apk> [release|debug|profiling]
#
# The crate's library is built as a shared library (cdylib) whatever its Cargo.toml says.
# CARGO_TARGET_DIR is honoured (default <crate-dir>/target). A `res` folder next to the
# manifest (icons, ...) is compiled in, an `assets` folder there is added as is, and Java
# sources under a `java` folder there are compiled into classes.dex.
#
# Signs with a local development key (~/Android/keys/liquify-dev.jks, created on first
# use, never committed). Keep using the same key: Android only installs an update over an
# app signed with the same key.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=env.sh
source "$here/env.sh"

crate="$(cd "$1" && pwd)"
manifest="$(realpath "$2")"
out="$(realpath -m "$3")"
profile="${4:-release}"
mkdir -p "$(dirname "$out")"
fonts="$(dirname "$manifest")/assets/fonts"
[[ ! -d $fonts || -f $fonts/Inter.ttc ]] || { echo "run android/fetch-fonts.sh first" >&2; exit 1; }

bt="$LIQUIFY_BUILD_TOOLS"
key="${LIQUIFY_ANDROID_KEY:-$HOME/Android/keys/liquify-dev.jks}"
keypass="${LIQUIFY_ANDROID_KEYPASS:-liquify-dev}"

name="$(sed -n 's/^name *= *"\(.*\)"/\1/p' "$crate/Cargo.toml" | head -1)"
lib="lib${name//-/_}.so"
flags=(); dir=debug
if [[ $profile == release ]]; then flags=(--release); dir=release; fi
# profiling: optimized with symbols (Cargo's [profile.profiling]), for simpleperf.
if [[ $profile == profiling ]]; then flags=(--profile profiling); dir=profiling; fi

echo "==> cargo rustc ($profile) $name for aarch64-linux-android"
cargo rustc --manifest-path "$crate/Cargo.toml" --target aarch64-linux-android --lib --crate-type cdylib "${flags[@]}"
so="${CARGO_TARGET_DIR:-$crate/target}/aarch64-linux-android/$dir/$lib"
[[ -f $so ]] || { echo "no $so" >&2; exit 1; }

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/lib/arm64-v8a"
cp "$so" "$work/lib/arm64-v8a/"
# profiling: the function names stay for simpleperf, the line tables (400 MB) don't travel.
if [[ $profile == profiling ]]; then
    "$ANDROID_NDK_ROOT/toolchains/llvm/prebuilt/linux-x86_64/bin/llvm-strip" --strip-debug "$work/lib/arm64-v8a/$lib"
fi
# Shared C++ runtime, if any dependency links it.
if readelf -d "$so" | grep -q 'libc++_shared.so'; then
    cp "$ANDROID_NDK_ROOT/toolchains/llvm/prebuilt/linux-x86_64/sysroot/usr/lib/aarch64-linux-android/libc++_shared.so" \
        "$work/lib/arm64-v8a/"
fi

res=()
if [[ -d "$(dirname "$manifest")/res" ]]; then
    echo "==> aapt2 compile res"
    "$bt/aapt2" compile --dir "$(dirname "$manifest")/res" -o "$work/res.zip"
    res=("$work/res.zip")
fi

assets=()
if [[ -d "$(dirname "$manifest")/assets" ]]; then assets=(-A "$(dirname "$manifest")/assets"); fi

# Releases aren't debuggable. LIQUIFY_DEBUGGABLE=1 makes a test build (run-as, the web
# player's DevTools): never publish one.
debug=()
if [[ -n ${LIQUIFY_DEBUGGABLE:-} ]]; then debug=(--debug-mode); fi

echo "==> aapt2 link"
"$bt/aapt2" link --manifest "$manifest" -I "$LIQUIFY_ANDROID_JAR" -o "$work/base.apk" \
    --min-sdk-version "$LIQUIFY_ANDROID_API" --target-sdk-version 36 "${debug[@]}" "${assets[@]}" "${res[@]}"
# Native libraries stored uncompressed so they can be mapped straight from the APK.
(cd "$work" && zip -q -0 -r base.apk lib)

if [[ -d "$(dirname "$manifest")/java" ]]; then
    echo "==> javac + d8"
    mkdir -p "$work/classes"
    # androidx.webkit (the web player's bridge injection) and ZXing (the sign-in code's
    # scanner), compiled against and dexed in.
    webkit="$("$here/fetch-androidx.sh")"
    zxing="$("$here/fetch-zxing.sh")"
    find "$(dirname "$manifest")/java" -name '*.java' > "$work/sources.txt"
    javac --release 11 -Xlint:-options -encoding UTF-8 -classpath "$LIQUIFY_ANDROID_JAR:$webkit:$zxing" \
        -d "$work/classes" @"$work/sources.txt"
    find "$work/classes" -name '*.class' > "$work/classes.txt"
    "$bt/d8" --release --min-api "$LIQUIFY_ANDROID_API" --lib "$LIQUIFY_ANDROID_JAR" \
        --output "$work" @"$work/classes.txt" "$webkit" "$zxing"
    (cd "$work" && zip -q base.apk classes.dex)
fi

echo "==> zipalign (16 KB) + sign"
"$bt/zipalign" -P 16 -f 4 "$work/base.apk" "$work/aligned.apk"
if [[ ! -f $key ]]; then
    mkdir -p "$(dirname "$key")"
    keytool -genkeypair -keystore "$key" -alias liquify -storepass "$keypass" -keypass "$keypass" \
        -keyalg RSA -keysize 3072 -validity 10000 -dname "CN=Liquify development" >/dev/null
    chmod 600 "$key"
    echo "    created development signing key $key"
fi
"$bt/apksigner" sign --ks "$key" --ks-pass "pass:$keypass" --ks-key-alias liquify \
    --out "$out" "$work/aligned.apk"
"$bt/apksigner" verify "$out"
rm -f "$out.idsig"
echo "==> $out ($(du -h "$out" | cut -f1))"
