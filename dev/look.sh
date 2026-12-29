#!/usr/bin/env bash
# Looks at Liquify without showing or playing it: the program in a hidden KWin inside dev/box.sh,
# driven by LIQUIFY_TEST_UI steps (src/ui/test_hooks.rs), pictures where the steps say.
#   dev/look.sh 'settings@2500,snap:/tmp/a.png@4500,quit@5000' [WxH] [program]
set -e
here=$(cd "$(dirname "$0")" && pwd)
if [ -z "$INSIDE" ]; then
  export INSIDE=1 STEPS=$1 GEO=${2:-1400x900} BIN=${3:-$here/../target/debug/liquify}
  exec timeout "${SECS:-90}" "$here/box.sh" dbus-run-session -- bash "$here/look.sh"
fi
[ -z "$(ls -A /dev/snd)" ] || { echo "not sealed"; exit 9; }
(pipewire & sleep .3; wireplumber & pipewire-pulse &) >/dev/null 2>&1; sleep 1.2
pactl load-module module-null-sink sink_name=box >/dev/null && pactl set-default-sink box
QT_QPA_PLATFORM=offscreen kwin_wayland --virtual --no-lockscreen --width "${GEO%x*}" --height "${GEO#*x}" --socket box >"$XDG_STATE_HOME/kwin.log" 2>&1 &
until [ -S "$XDG_RUNTIME_DIR/box" ]; do sleep .1; done; sleep 2
WAYLAND_DISPLAY=box LIQUIFY_INSTANCE=box$$ LIQUIFY_TEST_NO_UPDATES=1 LIQUIFY_TEST_NO_SIGNIN=1 LIQUIFY_TEST_UI=$STEPS RUST_LOG=${RUST_LOG:-warn,liquify=info} "$BIN"
