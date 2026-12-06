#!/usr/bin/env bash
# Headless GUI driver for visual checks (docs/testing.md, "Headless GUI").
#
# One session per display, fully isolated: its own Xvfb, its own config dir (prefs), its
# own log and widget map. Widgets are found by name in the map the app writes when
# LJOS_UI_DUMP is set (widgets::mark), so nothing depends on guessed coordinates.
#
#   tools/ui.sh start [opts] <photos or folder>   opts: -d 97 (display) -z 1.25 (interface
#                                                 zoom) -s 1.5 (scale factor) -g 1500x950
#                                                 -Q (full-quality preview; default quick)
#                                     Installs missing packages (apt) on first use.
#   tools/ui.sh map [regex]            names, rectangles (x y w h, px) and values (waits for idle)
#   tools/ui.sh value <name>           text of a mark (slider value, selected item, lock);
#                                     "Exposure" finds "value:Exposure"
#   tools/ui.sh click <name>|<x> <y>   left click (waits for the frame)
#   tools/ui.sh rclick <name>          right click
#   tools/ui.sh drag <slider label> <counts>   relative slider drag, one count per step
#   tools/ui.sh type <slider label> <value>    types a value into the slider's box
#   tools/ui.sh key <keysym>           e.g. Right, Left, x, z, c, Escape, ctrl+z
#   tools/ui.sh dblclick <name>|<x> <y> double click
#   tools/ui.sh pan <name> <dx> <dy>    press at the mark's center, move by dx dy px, release
#   tools/ui.sh scroll <n>|top|bottom [name]   wheel over the panel, or over a mark
#                                     (n > 0 down, n < 0 up)
#   tools/ui.sh find <name>            scrolls the panel until <name> is fully visible
#   tools/ui.sh hover <name>|<x> <y>   moves the pointer there (tooltips)
#   tools/ui.sh edge filmstrip <d>     drags the filmstrip's inner edge by d px (d > 0 grows it)
#   tools/ui.sh resize <w> <h>         window size
#   tools/ui.sh shot <file.png> [name] screenshot, optionally cropped to a mark (+8 px)
#   tools/ui.sh wait [seconds]         default 2
#   tools/ui.sh idle                   waits for rendering to finish (every action does)
#   tools/ui.sh stop
#
# Names: "slider:Exposure", "value:Exposure", "preset:Gold 200", "lock",
# "combo:white balance", "combo:lens", "check:Lens corrections", "button:<tooltip's
# first words>", "panel", "canvas", "filmstrip", "monitor". Repeated names get " #2".
# `ui.sh map` lists what is on screen now (the panel only lists its visible rows);
# click, drag, type and hover scroll the panel to a name that isn't on screen.
#
# The display is read from $UI_DISPLAY (default 97) by every command but start, which
# takes -d. Several sessions can run side by side on different displays.
set -u
here="$(cd "$(dirname "$0")/.." && pwd)"
D="${UI_DISPLAY:-97}"
cmd="${1:-}"
if [ "$cmd" = start ]; then
    shift
    zoom=1.0; scale=""; geom=""; fast=1
    while getopts "d:z:s:g:Q" o; do
        case $o in d) D=$OPTARG ;; z) zoom=$OPTARG ;; s) scale=$OPTARG ;; g) geom=$OPTARG ;; Q) fast=0 ;; *) exit 2 ;; esac
    done
    shift $((OPTIND - 1))
fi
DIR="/tmp/ljos-ui-$D"
MAP="$DIR/map.tsv"
export DISPLAY=":$D"
# WSLg sets a Wayland display that winit would prefer: the window would open on the
# real screen instead of Xvfb.
unset WAYLAND_DISPLAY
STEP="${UI_STEP:-0.6}"   # seconds per frame-ish pause (frames take 0.1–0.5 s on lavapipe)

die() { echo "ui.sh: $*" >&2; exit 1; }
win() { xdotool search --name "^Lj" 2>/dev/null | head -1; }
# Rectangle of a mark: exact name first, then a unique prefix.
rect() {
    [ -f "$MAP" ] || die "no widget map (is the app running? tools/ui.sh start ...)"
    local r
    r=$(awk -F'\t' -v n="$1" '$1==n {print $2, $3, $4, $5; exit}' "$MAP")
    [ -n "$r" ] || r=$(awk -F'\t' -v n="$1" 'index($1, n)==1 {print $2, $3, $4, $5}' "$MAP" | head -1)
    [ -n "$r" ] || return 1
    echo "$r"
}
center() { local r; r=$(rect "$1") || return 1; set -- $r; echo "$(($1 + $3 / 2)) $(($2 + $4 / 2))"; }
need() {
    center "$1" 2>/dev/null && return 0
    # Maybe a panel row scrolled out of view: look for it, then try again.
    "$0" find "$1" >/dev/null 2>&1
    center "$1" || die "no widget named '$1' (tools/ui.sh map)"
}
pause() { sleep "${1:-$STEP}"; }
# Waits until the app has no rendering left ("render idle" in the map), at most 120 s.
# On lavapipe a full-quality tile holds a frame for seconds: a click sent meanwhile
# arrives with its release in the same frame and does nothing. UI_NOWAIT=1 skips it.
alive() { pgrep -f "ljos-ui-$D/ljos" >/dev/null || die "Ljós isn't running on :$D; see $DIR/log.txt"; }
idle() {
    [ "${UI_NOWAIT:-0}" = 1 ] && return 0
    for _ in $(seq 1 240); do
        alive
        grep -q "^render	[^	]*	[^	]*	[^	]*	[^	]*	idle" "$MAP" 2>/dev/null && return 0
        sleep 0.5
    done
    echo "ui.sh: still rendering after 120 s, going on" >&2
}
focus() { local w; w=$(win); [ -n "$w" ] && xdotool windowfocus "$w" 2>/dev/null; }

case "$cmd" in
start)
    [ $# -ge 1 ] || die "start: give photos or a folder"
    # A fresh container has none of these (docs/testing.md, "Headless GUI").
    if ! command -v Xvfb >/dev/null || ! command -v xdotool >/dev/null || ! command -v xdpyinfo >/dev/null \
        || ! command -v convert >/dev/null || ! ldconfig -p | grep -q libxkbcommon-x11; then
        echo "ui.sh: installing the packages Xvfb and Ljós need (once per container)" >&2
        { apt-get update -qq && DEBIAN_FRONTEND=noninteractive apt-get install -y -qq mesa-vulkan-drivers xvfb xdotool \
            imagemagick x11-utils libxkbcommon-x11-0 libxcursor1 libxi6 libxrandr2; } >/dev/null 2>&1 \
            || die "apt-get install failed; see docs/testing.md"
    fi
    mkdir -p "$DIR/config/ljos"
    pkill -f "ljos-ui-$D/ljos" 2>/dev/null; sleep 0.3
    if ! pgrep -f "Xvfb :$D " >/dev/null; then
        # setsid: under `wsl -- bash -c` the processes of the call die with it otherwise.
        setsid Xvfb ":$D" -screen 0 1600x1000x24 </dev/null >/dev/null 2>&1 &
        for _ in $(seq 1 40); do xdpyinfo -display ":$D" >/dev/null 2>&1 && break; sleep 0.25; done
    fi
    xdpyinfo -display ":$D" >/dev/null 2>&1 || die "Xvfb :$D didn't start (a stale /tmp/.X$D-lock?)"
    # Own preferences: interface zoom set here, nothing shared with other sessions.
    printf '{"ui_zoom": %s}\n' "$zoom" > "$DIR/config/ljos/prefs.json"
    # A copy of the binary, so a rebuild during the session doesn't change it.
    cp "$here/target/release/ljos" "$DIR/ljos"
    rm -f "$MAP"
    setsid env XDG_CONFIG_HOME="$DIR/config" LJOS_UI_DUMP="$MAP" LJOS_POINTER_DRAG=1 RUST_LOG=${UI_LOG:-warn} \
        LJOS_FAST_PREVIEW=$fast ${scale:+WINIT_X11_SCALE_FACTOR=$scale} "$DIR/ljos" "$@" </dev/null > "$DIR/log.txt" 2>&1 &
    for _ in $(seq 1 60); do [ -n "$(win)" ] && break; sleep 0.5; done
    [ -n "$(win)" ] || { tail -5 "$DIR/log.txt" >&2; die "no window; see $DIR/log.txt"; }
    focus
    [ -n "$geom" ] && xdotool windowsize "$(win)" "${geom%x*}" "${geom#*x}"
    # Ready when the photo is decoded (the crop tool appears), then the first render
    # settles.
    for _ in $(seq 1 120); do grep -q "^button:Crop" "$MAP" 2>/dev/null && break; sleep 0.5; done
    grep -q "^button:Crop" "$MAP" 2>/dev/null || { tail -5 "$DIR/log.txt" >&2; die "the photo never loaded; see $DIR/log.txt"; }
    idle
    echo "display :$D  log $DIR/log.txt  map $MAP"
    ;;
map) [ -f "$MAP" ] || die "no map"; idle; sleep 0.3; if [ $# -ge 2 ]; then grep -iE -- "$2" "$MAP"; else cat "$MAP"; fi ;;
value)
    [ -f "$MAP" ] || die "no map"
    # A frame after idle: the map of the frame that drew the last action.
    idle; sleep 0.3
    awk -F'\t' -v n="$2" -v m="value:$2" '$1==n {print $6; f=1; exit} $1==m && !g {v=$6; g=1} END {if (!f && g) print v}' "$MAP"
    ;;
click | rclick)
    b=1; [ "$1" = rclick ] && b=3
    if [ $# -ge 3 ]; then xy="$2 $3"; else xy=$(need "$2") || exit 1; fi
    idle; focus; xdotool mousemove $xy; pause 0.3; xdotool click $b; pause; idle
    ;;
drag)
    xy=$(need "slider:$2") || exit 1
    n=$3; dir=1; [ "$n" -lt 0 ] && { dir=-1; n=$((-n)); }
    idle; focus; xdotool mousemove $xy; pause 0.3; xdotool mousedown 1; pause 0.4
    # Small moves with short pauses: a burst within one frame is still counted, but
    # pausing keeps it like a real hand.
    for _ in $(seq 1 "$n"); do xdotool mousemove_relative -- "$dir" 0; sleep 0.02; done
    pause 0.4; xdotool mouseup 1; pause; idle
    ;;
type)
    xy=$(need "value:$2") || exit 1
    idle; focus; xdotool mousemove $xy; pause 0.3; xdotool click 1; pause
    xdotool key ctrl+a; xdotool type --delay 50 "$3"; xdotool key Return; pause; idle
    ;;
dblclick)
    if [ $# -ge 3 ]; then xy="$2 $3"; else xy=$(need "$2") || exit 1; fi
    idle; focus; xdotool mousemove $xy; pause 0.3; xdotool click --repeat 2 --delay 80 1; pause; idle
    ;;
pan)
    xy=$(need "$2") || exit 1; set -- "$2" "$3" "$4" $xy
    idle; focus; xdotool mousemove "$4" "$5"; pause 0.3; xdotool mousedown 1; pause 0.4
    for i in 1 2 3 4 5; do xdotool mousemove $(($4 + $2 * i / 5)) $(($5 + $3 * i / 5)); sleep 0.15; done
    pause 0.4; xdotool mouseup 1; pause; idle
    ;;
key) idle; focus; xdotool key "$2"; pause; idle ;;
scroll)
    xy=$(need "${3:-panel}") || exit 1
    n=$2; case $n in top) n=-80 ;; bottom) n=80 ;; esac
    b=5; [ "$n" -lt 0 ] && { b=4; n=$((-n)); }
    idle; focus; xdotool mousemove $xy
    xdotool click --repeat "$n" --delay 15 $b
    pause; idle
    ;;
find)
    # Down until it is fully inside the panel, then from the top if it never showed.
    inside() {
        local r p; r=$(rect "$1") || return 1; p=$(rect panel) || return 1
        set -- $r $p; [ "$2" -ge "$6" ] && [ $(($2 + $4)) -le $(($6 + $8)) ]
    }
    # The ends first: rows at the bottom (lens) or top are found in one jump.
    inside "$2" && { echo "found $2"; exit 0; }
    "$0" scroll bottom >/dev/null; inside "$2" && { echo "found $2"; exit 0; }
    "$0" scroll top >/dev/null
    for pass in down up; do
        for _ in $(seq 1 25); do
            inside "$2" && { echo "found $2"; exit 0; }
            if [ $pass = down ]; then "$0" scroll 4 >/dev/null; else "$0" scroll -4 >/dev/null; fi
        done
    done
    die "'$2' not found in the panel"
    ;;
hover)
    if [ $# -ge 3 ]; then xy="$2 $3"; else xy=$(need "$2") || exit 1; fi
    focus; xdotool mousemove $xy; pause 1.5
    ;;
edge)
    # The resize grab zone is the first few pixels inside the filmstrip, on the side that
    # faces the canvas: top when it is at the bottom, right when it is on the left.
    [ "$2" = filmstrip ] || die "edge: only filmstrip"
    r=$(rect filmstrip) || die "no filmstrip"; set -- "$2" "$3" $r
    d=$2; x=$3; y=$4; w=$5; h=$6
    if [ "$w" -gt "$h" ]; then gx=$((x + w / 2)); gy=$((y + 3)); dx=0; dy=$((-d)); else gx=$((x + w - 3)); gy=$((y + h / 2)); dx=$d; dy=0; fi
    idle; focus; xdotool mousemove $gx $gy; pause 0.3; xdotool mousedown 1; pause 0.4
    for i in 1 2 3 4 5; do xdotool mousemove $((gx + dx * i / 5)) $((gy + dy * i / 5)); sleep 0.15; done
    pause 0.4; xdotool mouseup 1; pause; idle
    ;;
resize) xdotool windowsize "$(win)" "$2" "$3"; pause 2; idle ;;
shot)
    idle
    import -window root "$2" || die "import failed"
    if [ $# -ge 3 ]; then
        r=$(rect "$3") || die "no widget named '$3'"
        set -- "$2" $r
        convert "$1" -crop "$(($4 + 16))x$(($5 + 16))+$(($2 > 8 ? $2 - 8 : 0))+$(($3 > 8 ? $3 - 8 : 0))" +repage "$1"
    fi
    ;;
wait) sleep "${2:-2}" ;;
idle) idle ;;
stop)
    pkill -f "ljos-ui-$D/ljos"; pkill -f "Xvfb :$D "
    # Wait for the server to exit, or the next start finds the display still taken.
    for _ in $(seq 1 40); do pgrep -f "Xvfb :$D " >/dev/null || break; sleep 0.25; done
    true
    ;;
*) sed -n '2,39p' "$0"; exit 2 ;;
esac
