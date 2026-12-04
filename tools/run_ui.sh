#!/usr/bin/env bash
# Headless GUI session for visual checks: (re)starts Ljos on Xvfb :99 and waits for its window.
# Usage: tools/run_ui.sh [files or folders...]   (log: $LJOS_LOG, default /tmp/ljos-ui.log)
# Then: export DISPLAY=:99; W=$(xdotool search --name "Lj" | head -1); xdotool windowfocus $W
#       xdotool key x / mousemove X Y click 1 ; import -window root shot.png
set -u
here="$(cd "$(dirname "$0")/.." && pwd)"
pgrep -x Xvfb >/dev/null || { Xvfb :99 -screen 0 1600x1000x24 >/dev/null 2>&1 & sleep 1; }
pkill -f "target/release/ljos" ; sleep 0.5
export DISPLAY=:99
RUST_LOG=warn "$here/target/release/ljos" "$@" > "${LJOS_LOG:-/tmp/ljos-ui.log}" 2>&1 &
for _ in $(seq 1 60); do xdotool search --name "Ljós" >/dev/null 2>&1 && break; sleep 0.5; done
