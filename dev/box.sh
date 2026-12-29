#!/usr/bin/env bash
# Runs a command sealed off from the desktop: no sound card, no graphics card, no session bus, no
# network (NET=1 leaves it), settings and data of its own in target/box. For tests, and anything
# that could make a sound.      dev/box.sh cargo test
set -e
root=$(cd "$(dirname "$0")/.." && pwd); box=${BOX:-$root/target/box}
mkdir -p "$box"/{config,data,cache,state}
cover=(); for f in /dev/nvidia*; do [ -c "$f" ] && cover+=(--dev-bind /dev/null "$f"); done
[ -n "$NET" ] || cover+=(--unshare-net)
exec bwrap --dev-bind / / --tmpfs /dev/snd --tmpfs /dev/dri "${cover[@]}" --tmpfs "/run/user/$UID" --tmpfs /run/dbus \
  --proc /proc --unshare-pid --die-with-parent --setenv XDG_RUNTIME_DIR "/run/user/$UID" \
  --unsetenv DBUS_SESSION_BUS_ADDRESS --unsetenv WAYLAND_DISPLAY --unsetenv DISPLAY \
  --setenv XDG_CONFIG_HOME "$box/config" --setenv XDG_DATA_HOME "$box/data" --setenv XDG_CACHE_HOME "$box/cache" --setenv XDG_STATE_HOME "$box/state" \
  --setenv LIBGL_ALWAYS_SOFTWARE 1 --setenv __EGL_VENDOR_LIBRARY_FILENAMES /usr/share/glvnd/egl_vendor.d/50_mesa.json \
  "$@"
