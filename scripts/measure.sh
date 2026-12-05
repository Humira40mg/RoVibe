#!/usr/bin/env bash
# Measures memory and idle CPU of a terminal window app with 0, 1 and 3 terminals open,
# and of `rovibe mcp` when idle.
#
#   scripts/measure.sh                         # RoVibe from target/release
#   scripts/measure.sh proto/egui-term/target/release/egui-term "egui-term"   # the egui prototype (needs xdotool)
#
# With xdotool, one window is started and terminals are opened with Ctrl+Shift+T.
# Without xdotool (RoVibe only), the window is started three times with ROVIBE_OPEN_TERMINALS=0, 1 and 3.
# RSS counts every mapped page; PSS splits shared libraries between the processes that use them.
set -uo pipefail
APP_BIN=${1:-target/release/rovibe-app}
WIN_NAME=${2:-RoVibe}
CLI_BIN=${CLI_BIN:-target/release/rovibe}
if [ -z "${ROVIBE_HOME:-}" ]; then ROVIBE_HOME=$(mktemp -d); OWN_HOME=1; else OWN_HOME=0; fi
export ROVIBE_HOME

mem() { awk '/^Rss:/{r=$2} /^Pss:/{p=$2} END{printf "RSS %6.1f MB   PSS %6.1f MB", r/1024, p/1024}' "/proc/$1/smaps_rollup"; }
cpu_ms() { awk -v hz="$(getconf CLK_TCK)" '{printf "%d", ($14+$15)*1000/hz}' "/proc/$1/stat"; }
APP=""; MCP=""
cleanup() {
  [ -n "$APP" ] && kill "$APP" 2>/dev/null; [ -n "$MCP" ] && kill "$MCP" 2>/dev/null; exec 3>&- 2>/dev/null
  [ "$OWN_HOME" = 1 ] && rm -rf "$ROVIBE_HOME"
}
trap cleanup EXIT

echo "$APP_BIN ${GSK_RENDERER:+(GSK_RENDERER=$GSK_RENDERER)}"
if command -v xdotool >/dev/null; then
  key() { xdotool windowactivate --sync "$WIN" >/dev/null 2>&1; xdotool windowfocus --sync "$WIN" >/dev/null 2>&1; xdotool key --clearmodifiers "$1"; }
  T0=$(date +%s%N)
  "$APP_BIN" >/dev/null 2>&1 & APP=$!
  for _ in $(seq 100); do WIN=$(xdotool search --pid "$APP" --name "^$WIN_NAME\$" 2>/dev/null | head -1); [ -n "$WIN" ] && break; sleep 0.05; done
  echo "  window mapped after:  $(( ($(date +%s%N)-T0)/1000000 )) ms"
  sleep 4; echo "  0 terminals:          $(mem $APP)"
  key ctrl+shift+t; sleep 4; echo "  1 terminal:           $(mem $APP)"
  key ctrl+shift+t; sleep 1; key ctrl+shift+t; sleep 4; echo "  3 terminals:          $(mem $APP)"
  C0=$(cpu_ms $APP); sleep 10; C1=$(cpu_ms $APP)
  echo "  idle CPU over 10 s:   $((C1-C0)) ms"
  kill "$APP"; APP=""
else
  echo "  (no xdotool: starting the window once per terminal count)"
  for n in 0 1 3; do
    ROVIBE_OPEN_TERMINALS=$n "$APP_BIN" >/dev/null 2>&1 & APP=$!
    sleep 6
    if ! kill -0 "$APP" 2>/dev/null; then echo "  the window exited early (another rovibe-app already running?)"; APP=""; break; fi
    line="  $n terminal(s):         $(mem $APP)"
    if [ "$n" = 3 ]; then C0=$(cpu_ms $APP); sleep 10; C1=$(cpu_ms $APP); line="$line   idle CPU/10 s: $((C1-C0)) ms"; fi
    echo "$line"
    kill "$APP"; wait "$APP" 2>/dev/null; APP=""; sleep 1
  done
fi

if [ -x "$CLI_BIN" ]; then
  FIFO=$(mktemp -u); mkfifo "$FIFO"
  "$CLI_BIN" mcp <"$FIFO" >/dev/null & MCP=$!
  exec 3>"$FIFO"; rm -f "$FIFO"; sleep 2
  echo "rovibe mcp, idle:       $(mem $MCP)"
fi
