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
start_x() { Xvfb ":$1" -screen 0 1280x720x24 -noreset -nolisten tcp >"x$1.log" 2>&1 & pids+=($!); until_true "[ -S /tmp/.X11-unix/X$1 ]" 40; }

# One screen to look at, shared by a host for each window manager.
start_x 80
convert -seed 7 -size 1280x720 plasma:red-blue -fill white -draw "rectangle 200,200 500,400" -fill black -draw "rectangle 700,300 1000,500" picture.png
DISPLAY=:80 display -window root picture.png
DISPLAY=:80 import -window root host.png

# How different two screens are, from 0 to 1, leaving out the lines of text.
distance() {
    convert "$1" -crop 1280x560+0+60 +repage "a-$2"; convert "$2" -crop 1280x560+0+60 +repage "b-$2"
    compare -metric RMSE "a-$2" "b-$2" null: 2>&1 | sed 's/.*(\(.*\)).*/\1/'
    rm -f "a-$2" "b-$2"
}
looks_right() { DISPLAY=:$1 import -window root "$2"; d=$(distance host.png "$2"); echo "      $2 differs by $d"; awk "BEGIN{exit !($d < 0.06)}"; }

try() {
    n=$1 name=$2; shift 2
    export DISPLAY=:$n XDG_RUNTIME_DIR=$out/run$n HOME=$out/home$n; mkdir -pm700 "$XDG_RUNTIME_DIR" "$HOME"
    bad=0; pids=()
    check() { if eval "$2"; then echo "ok    $name: $1"; else echo "FAIL  $name: $1"; bad=1; fi; }
    dbus-run-session -- "$@" >"wm-$name.log" 2>&1 & pids+=($!)
    until_true "xprop -root _NET_SUPPORTING_WM_CHECK | grep -q 'window id'" 60
    check "the window manager runs" "xprop -root _NET_SUPPORTING_WM_CHECK | grep -q 'window id'"
    DISPLAY=:80 "$host" --headless --source main --bind 127.0.0.$n --pin 123456 --config-dir "$out/h$n" --log "host-$name.log" & pids+=($!)
    "$client" --config-dir "$out/c$n" --log "client-$name.log" & c=$!; pids+=("$c")
    until_true "xdotool search --name 'SwiftScreen Client' >/dev/null 2>&1" 40; sleep 1
    # The address, then the PIN it asks for.
    xdotool key Tab; xdotool type "127.0.0.$n"; xdotool key Return
    until_true "grep -q NeedPin client-$name.log" 40; sleep 1
    import -window root "pin-$name.png"
    xdotool type 123456; xdotool key Return
    until_true "grep -q 'shown [1-9]' client-$name.log" 40; sleep 6
    check "the picture is on the screen" "looks_right $n shown-$name.png"
    xdotool key F11; sleep 1.5; import -window root "window-$name.png"; xdotool key F11; sleep 1.5
    check "it still is after F11, twice" "looks_right $n again-$name.png"
    xdotool key ctrl+alt+q; until_true "grep -q 'session ended: Here' client-$name.log" 20; sleep 1
    check "leaving goes back to the app's window" "grep -q 'session ended: Here' client-$name.log && xdotool search --name 'SwiftScreen Client' >/dev/null 2>&1"
    "$client" --config-dir "$out/c$n" --quit
    # Started again, it connects by itself.
    "$client" --config-dir "$out/c$n" --log "client2-$name.log" & c=$!; pids+=("$c")
    until_true "grep -qs 'shown [1-9]' client2-$name.log" 60; sleep 6
    check "a paired client connects and shows it by itself" "looks_right $n auto-$name.png"
    "$client" --config-dir "$out/c$n" --quit
    if [ "$bad" != 0 ]; then for f in "wm-$name.log" "host-$name.log" "client-$name.log" "client2-$name.log"; do echo "--- $f"; tail -30 "$f"; done; fi
    kill "${pids[@]}" 2>/dev/null
    return "$bad"
}

n=80 jobs=()
for wm in "$@"; do
    n=$((n + 1)); start_x "$n"
    case $wm in
        muffin) set -- muffin --sm-disable;;
        mutter) set -- mutter --x11 --sm-disable;;
        xfwm4) set -- xfwm4 --compositor=on;;
        *) set -- "$wm";;
    esac
    (trap - EXIT; try "$n" "$wm" "$@") >"result-$wm.txt" 2>&1 & jobs+=("$!:$wm")
done
all=0
for j in "${jobs[@]}"; do
    wait "${j%%:*}" || all=1
    cat "result-${j#*:}.txt"
done
exit "$all"
