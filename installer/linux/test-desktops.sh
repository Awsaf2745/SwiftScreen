#!/bin/bash
# Opens the client the way a person would, under the window managers of common
# desktops, and compares what appears with the host's screen. Used on GitHub.
# Usage: test-desktops.sh <host program> <client program> <folder for results> <window manager>...
set -u
host=$1 client=$2 out=$3; shift 3
mkdir -p "$out"; cd "$out" || exit 1
unset WAYLAND_DISPLAY
export XDG_SESSION_TYPE=x11
pids=(); trap 'kill "${pids[@]}" 2>/dev/null' EXIT
until_true() { for _ in $(seq "$2"); do eval "$1" && return 0; sleep 0.25; done; return 1; }
# start_x <number> <size> [more options]
start_x() {
    n=$1 size=$2; shift 2
    Xvfb ":$n" -screen 0 "${size}x24" -noreset -nolisten tcp "$@" >"x$n.log" 2>&1 & pids+=($!)
    until_true "[ -S /tmp/.X11-unix/X$n ]" 40
}

# One screen to look at, shared by a host for each window manager.
start_x 80 1280x720
convert -seed 7 -size 1280x720 plasma:red-blue -fill white -draw "rectangle 200,200 500,400" -fill black -draw "rectangle 700,300 1000,500" picture.png
DISPLAY=:80 display -window root picture.png
DISPLAY=:80 import -window root host.png

# How different two screens are, from 0 to 1, leaving out the lines of text.
distance() {
    convert "$1" -crop 1280x560+0+60 +repage "a-$2"; convert "$2" -crop 1280x560+0+60 +repage "b-$2"
    compare -metric RMSE "a-$2" "b-$2" null: 2>&1 | sed 's/.*(\(.*\)).*/\1/'
    rm -f "a-$2" "b-$2"
}
# look <file> [left edge]: saves the screen in question, or the one that starts there.
look() { import -window root "all-$1"; convert "all-$1" -crop "1280x720+${2:-$side}+0" +repage "$1"; rm -f "all-$1"; }
# same <file> <file>
same() { d=$(distance "$1" "$2"); echo "      $2 differs by $d"; awk "BEGIN{exit !($d < 0.06)}"; }
looks_right() { look "$1"; same host.png "$1"; }

# try <number> <name> <window manager's command>
try() {
    n=$1 name=$2; shift 2
    export DISPLAY=:$n XDG_RUNTIME_DIR=$out/run$n HOME=$out/home$n; mkdir -pm700 "$XDG_RUNTIME_DIR" "$HOME"
    bad=0; pids=() side=0
    check() { if eval "$2"; then echo "ok    $name: $1"; else echo "FAIL  $name: $1"; bad=1; fi; }
    if [ "$name" = two-screens ]; then
        # The left one counts as the main one. The app's window will be on the right one.
        side=1280
        xrandr --setmonitor left 1280/300x720/200+0+0 screen; xrandr --setmonitor right 1280/300x720/200+1280+0 none
        xrandr --listactivemonitors
    fi
    dbus-run-session -- "$@" >"wm-$name.log" 2>&1 & pids+=($!)
    until_true "xprop -root _NET_SUPPORTING_WM_CHECK | grep -q 'window id'" 60
    check "the window manager runs" "xprop -root _NET_SUPPORTING_WM_CHECK | grep -q 'window id'"
    # Something else is open as well, and must end up behind the picture.
    xmessage -geometry 1200x600+40+60 "Another window" & pids+=($!)
    until_true "xdotool search --name xmessage >/dev/null 2>&1" 40
    DISPLAY=:80 "$host" --headless --source main --bind 127.0.0.$n --pin 123456 --config-dir "$out/h$n" --log "host-$name.log" & pids+=($!)
    "$client" --config-dir "$out/c$n" --log "client-$name.log" & c=$!; pids+=("$c")
    until_true "xdotool search --name 'SwiftScreen Client' >/dev/null 2>&1" 40; sleep 1
    app=$(xdotool search --name 'SwiftScreen Client' | tail -1)
    if [ "$side" != 0 ]; then xdotool windowmove "$app" $((side + 400)) 60; xdotool mousemove 100 100; sleep 0.5; fi
    xdotool windowactivate "$app"; sleep 0.5
    # The address, then the PIN it asks for.
    xdotool key Tab; xdotool type "127.0.0.$n"; xdotool key Return
    until_true "grep -q NeedPin client-$name.log" 40; sleep 1
    look "pin-$name.png"; [ "$side" = 0 ] || look "left-before.png" 0
    xdotool type 123456; xdotool key Return
    until_true "grep -q 'shown [1-9]' client-$name.log" 40; sleep 6
    check "the picture is on the screen" "looks_right shown-$name.png"
    if [ "$side" != 0 ]; then look "left-after.png" 0; check "and the other screen is left alone" "same left-before.png left-after.png"; fi
    xdotool key F11; sleep 1.5; look "window-$name.png"
    check "F11 makes it a window with a title bar" "! same host.png window-$name.png >/dev/null"
    xdotool key F11; sleep 1.5
    check "and F11 again fills the screen" "looks_right again-$name.png"
    xdotool key ctrl+alt+q; until_true "grep -q 'session ended: Here' client-$name.log" 20; sleep 1
    check "leaving goes back to the app's window" "grep -q 'session ended: Here' client-$name.log && xdotool search --name 'SwiftScreen Client' >/dev/null 2>&1"
    "$client" --config-dir "$out/c$n" --quit
    # Started again, where the mouse is, it connects by itself.
    xdotool mousemove $((side + 100)) 100
    "$client" --config-dir "$out/c$n" --log "client2-$name.log" & c=$!; pids+=("$c")
    until_true "grep -qs 'shown [1-9]' client2-$name.log" 60; sleep 6
    check "a paired client connects and shows it by itself" "looks_right auto-$name.png"
    "$client" --config-dir "$out/c$n" --quit
    grep -h "viewer:\|the window is" "client-$name.log" "client2-$name.log" | sed 's/^/      /'
    if [ "$bad" != 0 ]; then for f in "wm-$name.log" "host-$name.log" "client-$name.log" "client2-$name.log"; do echo "--- $f"; tail -30 "$f"; done; fi
    kill "${pids[@]}" 2>/dev/null
    return "$bad"
}

all=0 last=80 jobs=()
# begin <name> <size> <options for Xvfb> <window manager's command>
begin() {
    last=$((last + 1)); name=$1 size=$2 options=$3; shift 3
    # shellcheck disable=SC2086
    start_x "$last" "$size" $options
    (trap - EXIT; try "$last" "$name" "$@") >"result-$name.txt" 2>&1 & jobs+=("$!:$name")
}
finish() { for j in "${jobs[@]}"; do wait "${j%%:*}" || all=1; cat "result-${j#*:}.txt"; done; jobs=(); }

for wm in "$@"; do
    case $wm in
        muffin) set -- muffin --sm-disable;;
        mutter) set -- mutter --x11 --sm-disable;;
        xfwm4) set -- xfwm4 --compositor=on;;
        *) set -- "$wm";;
    esac
    begin "$wm" 1280x720 "" "$@"
done
finish
begin two-screens 2560x720 "" openbox
begin unlisted-screen 1280x720 "-extension RANDR" openbox
finish
# GitHub keeps these for a while, and there are many.
mogrify -format jpg -quality 80 ./*.png && rm -f ./*.png
exit "$all"
