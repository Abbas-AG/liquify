#!/usr/bin/env bash
# The three files winget wants for a version that's already on GitHub, in target/winget.
#   packaging/winget.sh 0.11.0 frozen-v0.11.0 path/to/liquify.exe
# They go into a pull request to microsoft/winget-pkgs, under manifests/a/AbbasAG/Liquify/<version>.
set -euo pipefail
v=$1 tag=$2 exe=$3
out=$(cd "$(dirname "$0")/.." && pwd)/target/winget/$v; mkdir -p "$out"
sum=$(sha256sum "$exe" | cut -d' ' -f1 | tr a-f A-F)
id=AbbasAG.Liquify
head() { printf 'PackageIdentifier: %s\nPackageVersion: %s\n' "$id" "$v"; }
foot() { printf 'ManifestType: %s\nManifestVersion: 1.6.0\n' "$1"; }
{ head; echo 'DefaultLocale: en-US'; foot version; } > "$out/$id.yaml"
{ head; cat <<Y
InstallerType: exe
Scope: user
InstallModes: [silent]
InstallerSwitches:
  Silent: --install
  SilentWithProgress: --install
  Interactive: --install
UpgradeBehavior: install
ProductCode: Liquify
MinimumOSVersion: 10.0.17763.0
Installers:
- Architecture: x64
  InstallerUrl: https://github.com/Abbas-AG/liquify/releases/download/$tag/liquify.exe
  InstallerSha256: $sum
Y
foot installer; } > "$out/$id.installer.yaml"
{ head; cat <<Y
PackageLocale: en-US
Publisher: Liquify contributors
PublisherUrl: https://github.com/Abbas-AG
PublisherSupportUrl: https://github.com/Abbas-AG/liquify/issues
PrivacyUrl: https://github.com/Abbas-AG/liquify/blob/main/docs/PRIVACY.md
PackageName: Liquify
PackageUrl: https://github.com/Abbas-AG/liquify
License: MIT
LicenseUrl: https://github.com/Abbas-AG/liquify/blob/main/LICENSE
ShortDescription: Your own music, Spotify, YouTube Music, SoundCloud and internet radio in one player, in liquid glass.
Moniker: liquify
Tags: [music, music-player, radio, soundcloud, spotify, youtube-music]
ReleaseNotesUrl: https://github.com/Abbas-AG/liquify/releases/tag/$tag
Y
foot defaultLocale; } > "$out/$id.locale.en-US.yaml"
echo "$out"
