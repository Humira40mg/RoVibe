#!/usr/bin/env bash
# Measures memory and idle CPU of a terminal window app with 0, 1 and 3 terminals open,
# and of `rovibe mcp` when idle.
#
#   scripts/measure.sh                         # RoVibe from target/release
#   scripts/measure.sh proto/egui-term/target/release/egui-term "egui-term"   # the egui prototype
#
# Needs an X11 session and xdotool. Both apps open a terminal with Ctrl+Shift+T.
# RSS counts every mapped page; PSS splits shared libraries between the processes that use them.
set -uo pipefail
APP_BIN=${1:-target/release/rovibe-app}
WIN_NAME=${2:-RoVibe}
CLI_BIN=${CLI_BIN:-target/release/rovibe}
export ROVIBE_HOME=${ROVIBE_HOME:-$(mktemp -d)}

mem() { awk '/^Rss:/{r=$2} /^Pss:/{p=$2} END{printf "RSS %6.1f MB   PSS %6.1f MB", r/1024, p/1024}' "/proc/$1/smaps_rollup"; }
cpu_ms() { awk -v hz="$(getconf CLK_TCK)" '{printf "%d", ($14+$15)*1000/hz}' "/proc/$1/stat"; }
key() { xdotool windowactivate --sync "$WIN" >/dev/null 2>&1; xdotool windowfocus --sync "$WIN" >/dev/null 2>&1; xdotool key --clearmodifiers "$1"; }

T0=$(date +%s%N)
"$APP_BIN" >/dev/null 2>&1 & APP=$!
trap 'kill $APP 2>/dev/null; [ -n "${MCP:-}" ] && kill $MCP 2>/dev/null; exec 3>&- 2>/dev/null' EXIT
for _ in $(seq 100); do WIN=$(xdotool search --pid "$APP" --name "^$WIN_NAME\$" 2>/dev/null | head -1); [ -n "$WIN" ] && break; sleep 0.05; done
T1=$(date +%s%N)
echo "$APP_BIN"
echo "  window mapped after:  $(( (T1-T0)/1000000 )) ms"
sleep 4
echo "  0 terminals:          $(mem $APP)"
key ctrl+shift+t; sleep 4
echo "  1 terminal:           $(mem $APP)"
key ctrl+shift+t; sleep 1; key ctrl+shift+t; sleep 4
echo "  3 terminals:          $(mem $APP)"
C0=$(cpu_ms $APP); sleep 10; C1=$(cpu_ms $APP)
echo "  idle CPU over 10 s:   $((C1-C0)) ms"

if [ -x "$CLI_BIN" ]; then
  FIFO=$(mktemp -u); mkfifo "$FIFO"
  "$CLI_BIN" mcp <"$FIFO" >/dev/null & MCP=$!
  exec 3>"$FIFO"; rm -f "$FIFO"; sleep 2
  echo "rovibe mcp, idle:       $(mem $MCP)"
fi
