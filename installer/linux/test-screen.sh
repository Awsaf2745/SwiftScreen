#!/bin/bash
# Checks both ways of adding a second screen on a real X server with a dummy
# graphics driver: it appears, streams, takes the mouse, and goes away again.
# Usage: test-screen.sh <host program> <client program> <motion program> <folder for results>
set -u
host=$1 client=$2 motion=$3 out=$4
mkdir -p "$out"; cd "$out" || exit 1
export XDG_RUNTIME_DIR=$out/run HOME=$out/home; mkdir -pm700 "$XDG_RUNTIME_DIR" "$HOME"
unset WAYLAND_DISPLAY XDG_SESSION_TYPE
pids=(); trap 'kill "${pids[@]}" 2>/dev/null' EXIT
bad=0
check() { if eval "$2"; then echo "ok    $1"; else echo "FAIL  $1"; bad=1; fi; }
until_true() { for _ in $(seq "$2"); do eval "$1" && return 0; sleep 0.25; done; return 1; }
cat > xorg.conf <<EOF
Section "Device"
  Identifier "D"
  Driver "dummy"
  VideoRam 256000
EndSection
Section "Monitor"
  Identifier "M"
  HorizSync 5-1000
  VertRefresh 5-200
EndSection
Section "Screen"
  Identifier "S"
  Device "D"
  Monitor "M"
  DefaultDepth 24
  SubSection "Display"
    Depth 24
    Modes "1280x720"
  EndSubSection
EndSection
EOF
Xorg :73 -config "$out/xorg.conf" -logfile "$out/xorg.log" -noreset -nolisten tcp >xorg.err 2>&1 & pids+=($!)
Xvfb :74 -screen 0 1280x720x24 -noreset -nolisten tcp >/dev/null 2>&1 & pids+=($!)
if ! until_true "[ -S /tmp/.X11-unix/X73 ] && [ -S /tmp/.X11-unix/X74 ]" 40; then tail -20 xorg.log xorg.err; exit 1; fi
sleep 1
DISPLAY=:73 openbox >/dev/null 2>&1 & pids+=($!)
DISPLAY=:74 openbox >/dev/null 2>&1 & pids+=($!)
export DISPLAY=:73
xrandr > before.txt
size() { xrandr | sed -n 's/.*current \([0-9]*\) x \([0-9]*\).*/\1x\2/p'; }
was=$(size); left=${was%x*}
ways="port area"; grep -q '^DUMMY1' before.txt || { echo "      this driver has no spare output, so only trying a larger desktop"; ways=area; }
if [ "$ways" = area ] && xrandr | grep -q "current \(.*\), maximum \1$"; then echo "      and it can't have a larger desktop either: nothing to test here"; exit 0; fi
port=47900
for way in $ways; do
    port=$((port + 10))
    "$host" --headless --second-screen $way --port $port --pin 123456 --config-dir "$out/h-$way" --log "host-$way.log" & h=$!; pids+=("$h")
    sleep 1
    DISPLAY=:74 "$client" --connect 127.0.0.1:$port --pin 123456 --config-dir "$out/c-$way" --log "client-$way.log" & c=$!; pids+=("$c")
    until_true "grep -q 'shown [1-9]' client-$way.log 2>/dev/null" 60
    "$motion" 6 $((left + 100)) 60 >/dev/null & pids+=($!)
    sleep 3
    xrandr > "during-$way.txt"; xrandr --listmonitors >> "during-$way.txt"
    check "$way: a second screen appears on the right" "xrandr --listmonitors | grep -qE '1280/[0-9]+x720/[0-9]+\+$left\+0'"
    fps=$(sed -n 's/.*shown \([0-9]*\) decoded.*/\1/p' client-$way.log | tail -4 | sort -n | sed -n 2p)
    check "$way: it streams (${fps:-0} fps)" "[ '${fps:-0}' -ge 30 ]"
    DISPLAY=:74 import -window root "screen-$way.png"
    DISPLAY=:74 xdotool mousemove 100 100; sleep 0.3; DISPLAY=:74 xdotool mousemove 640 360; sleep 0.6
    echo "      $(xdotool getmouselocation 2>/dev/null)"
    check "$way: the mouse reaches it" "xdotool getmouselocation | grep -qE 'x:$((left + 640)) y:(359|360|361)'"
    kill -TERM "$h"; until_true "! kill -0 $h 2>/dev/null" 40
    sleep 0.5
    check "$way: everything is as before afterwards" "[ \"\$(size)\" = $was ] && ! xrandr | grep -q SwiftScreen && [ \$(xrandr --listmonitors | grep -c '^ ') = 1 ]"
done
[ "$bad" = 0 ] || { for f in before.txt during-*.txt host-*.log client-*.log; do echo "--- $f"; tail -30 "$f"; done; xrandr; }
exit "$bad"
