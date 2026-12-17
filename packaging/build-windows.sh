#!/usr/bin/env bash
# liquify.exe for Windows 10/11 (64-bit), built on Linux: packaging/build-windows.sh <out.exe>
# Needs what packaging/windows-env.sh says. One file: the fonts are in it, and it uses only
# what comes with Windows. Not signed (SmartScreen asks once).
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
out="$(realpath -m "${1:?usage: build-windows.sh <out.exe>}")"
# shellcheck source=windows-env.sh
source "$here/windows-env.sh"
cd "$here/.."
[[ -f packaging/android/assets/fonts/Inter.ttc ]] || { echo "run android/fetch-fonts.sh first" >&2; exit 1; }
cargo build --release --bin liquify
exe="${CARGO_TARGET_DIR:-target}/$CARGO_BUILD_TARGET/release/liquify.exe"
# Only Windows' own libraries may be needed.
if llvm-objdump -p "$exe" | sed -n 's/.*DLL Name: //p' | grep -iE 'libc\+\+|libunwind|libgcc|pthread|libstdc'; then
    echo "$exe needs a runtime Windows doesn't have" >&2
    exit 1
fi
mkdir -p "$(dirname "$out")"
cp "$exe" "$out"
ls -l "$out"
