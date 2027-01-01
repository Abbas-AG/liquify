#!/usr/bin/env bash
# Liquify's own repository for pacman: its list of packages, to lie beside the package in a
# release on GitHub.      packaging/arch/repo.sh path/to/liquify-*.pkg.tar.zst
# In /etc/pacman.conf:    [liquify]
#                         SigLevel = Optional TrustAll
#                         Server = https://github.com/Abbas-AG/liquify/releases/latest/download
set -euo pipefail
pkg=$1; dir=$(dirname "$pkg"); cd "$dir"
name=$(basename "$pkg")
# (GitHub changes the colon of the epoch in a file's name, and pacman asks for the name listed.)
plain=${name/1:/}; [ "$plain" = "$name" ] || mv "$name" "$plain"
rm -f liquify.db* liquify.files*
repo-add -q liquify.db.tar.gz "$plain"
# (repo-add makes links, a release holds only files.)
for f in liquify.db liquify.files; do mv -f "$f.tar.gz" "$f"; done
ls -l "$plain" liquify.db liquify.files
