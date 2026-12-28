#!/usr/bin/env bash
# Try Tilescape on throwaway windows without touching anything else: it manages only those windows, on
# the built-in display, with no hot keys and no focus changes. Safe while your own Tilescape is running.
#
#   scripts/sandbox.sh start [COUNT] [MIN_WIDTH] [glass|demo|busy|behind|widget]...   open COUNT windows and run Tilescape on them
#   scripts/sandbox.sh tilescape ARGS...                send a command, e.g. `tilescape move right`
#   scripts/sandbox.sh film DIR FRAMES ARGS...     the same, photographed frame by frame into DIR
#   scripts/sandbox.sh more | fewer                open one more window, close the newest
#   scripts/sandbox.sh full                        the first window goes full screen the macOS way, or comes back
#   scripts/sandbox.sh log                         show the trace
#   scripts/sandbox.sh stop
#
# TILESCAPE_CONFIG picks the settings file (default: config/tilescape.toml), and
# TILESCAPE_SANDBOX_MONITOR=main the main display, for when the laptop is closed.
set -euo pipefail
cd "$(dirname "$0")/.."
tmp=${TMPDIR:-/tmp}; export TILESCAPE_DIR=${tmp%/}/tilescape-sandbox
export TILESCAPE_CONFIG=${TILESCAPE_CONFIG:-$PWD/config/tilescape.toml}
bin=target/release/tilescape
# Stop a process by its saved number, but only if that number still belongs to it.
halt() {
  local pid; pid=$(cat "$TILESCAPE_DIR/$1.pid" 2>/dev/null) || return 0
  case $(ps -o comm= -p "$pid" 2>/dev/null) in *"$2") kill "$pid" ;; esac
  rm -f "$TILESCAPE_DIR/$1.pid"
}
# The keyboard must stay where it is: undo everything if one of ours ever gets to the front.
# (By number: the user's own Tilescape has the same name and holds the keyboard on an empty workspace.)
guard() {
  if [ "$(lsappinfo info -only pid "$(lsappinfo front)")" = "\"pid\"=$(cat "$TILESCAPE_DIR/$1.pid")" ]; then
    "$0" stop; echo "$1 took the focus; stopped" >&2; exit 1
  fi
}
case ${1:-} in
  start)
    cargo build --release --examples --bins 2>&1 | grep -E '^(warning: unused|error)' || true
    mkdir -p "$TILESCAPE_DIR"; rm -f "$TILESCAPE_DIR"/{layout,windows,log}
    "$0" stop
    app="$TILESCAPE_DIR/TilescapeWindows.app"; mkdir -p "$app/Contents/MacOS"
    cp target/release/examples/windows "$app/Contents/MacOS/TilescapeWindows"
    printf '<?xml version="1.0"?><plist version="1.0"><dict><key>CFBundleIdentifier</key><string>app.tilescape.windows</string><key>CFBundleExecutable</key><string>TilescapeWindows</string><key>LSUIElement</key><true/></dict></plist>' > "$app/Contents/Info.plist"
    # -g: in the background.
    open -g -n --stdout "$TILESCAPE_DIR/windows" "$app" --args "${2:-3}" "${3:-100}" "${@:4}"
    until [ -s "$TILESCAPE_DIR/windows" ]; do sleep 0.02; done
    pgrep -f "$app/Contents/MacOS/TilescapeWindows" > "$TILESCAPE_DIR/windows.pid"
    guard windows
    TILESCAPE_ONLY_PIDS=$(cat "$TILESCAPE_DIR/windows.pid") TILESCAPE_ONLY_MONITOR=${TILESCAPE_SANDBOX_MONITOR:-built-in} TILESCAPE_HANDS_OFF=1 TILESCAPE_TRACE=1 \
      $bin daemon --answer-aerospace > "$TILESCAPE_DIR/log" 2>&1 & echo $! > "$TILESCAPE_DIR/tilescape.pid"
    for _ in $(seq 100); do grep -q '^tilescape: started' "$TILESCAPE_DIR/log" && break; sleep 0.02; done
    guard tilescape
    ;;
  tilescape) shift; $bin "$@" ;;
  film) shift; target/release/examples/film "$@" ;;
  more) kill -USR1 "$(cat "$TILESCAPE_DIR/windows.pid")" ;;
  fewer) kill -USR2 "$(cat "$TILESCAPE_DIR/windows.pid")" ;;
  full) kill -WINCH "$(cat "$TILESCAPE_DIR/windows.pid")" ;;
  log) cat "$TILESCAPE_DIR/log" ;;
  stop) halt tilescape release/tilescape; halt windows TilescapeWindows ;;
  *) sed -n '2,17p' "$0"; exit 1 ;;
esac
