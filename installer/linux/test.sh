#!/bin/bash
# Runs host and client against each other on two virtual X servers and checks
# that moving pictures, input and a clean end all work. Used on GitHub.
# Usage: test.sh <host program> <client program> <motion program> <folder for results>
set -u
host=$1 client=$2 motion=$3 out=$4
mkdir -p "$out"; cd "$out" || exit 1
export XDG_RUNTIME_DIR=$out/run HOME=$out/home; mkdir -pm700 "$XDG_RUNTIME_DIR" "$HOME"
unset WAYLAND_DISPLAY XDG_SESSION_TYPE
pids=(); trap 'kill "${pids[@]}" 2>/dev/null' EXIT
bad=0
ok() { echo "ok    $1"; }
no() { echo "FAIL  $1"; bad=1; }
check() { if eval "$2"; then ok "$1"; else no "$1"; fi; }
until_true() { for _ in $(seq "$2"); do eval "$1" && return 0; sleep 0.25; done; return 1; }
start_x() { Xvfb ":$1" -screen 0 "$2x24" -noreset -nolisten tcp >"x$1.log" 2>&1 & pids+=($!); until_true "[ -S /tmp/.X11-unix/X$1 ]" 40; }

start_x 71 1280x720; start_x 72 1280x720
DISPLAY=:71 openbox >/dev/null 2>&1 & pids+=($!)
DISPLAY=:72 openbox >/dev/null 2>&1 & pids+=($!)

DISPLAY=:71 "$host" --headless --source main --pin 123456 --config-dir "$out/h" --log host.log 2>host.err & h=$!; pids+=("$h")
sleep 1
DISPLAY=:71 "$motion" 60 40 60 >/dev/null & pids+=($!)
DISPLAY=:72 "$client" --connect 127.0.0.1 --pin 123456 --stats --config-dir "$out/c" --log client.log 2>client.err & c=$!; pids+=("$c")
until_true "grep -q 'shown [1-9]' client.log 2>/dev/null" 60
sleep 6
DISPLAY=:71 import -window root host.png; DISPLAY=:72 import -window root client.png
fps=$(sed -n 's/.*shown \([0-9]*\) decoded.*/\1/p' client.log | tail -8 | sort -n | sed -n 4p)
echo "      median ${fps:-0} fps of 60; $(grep -m1 -o 'encoding with.*' host.log); $(grep -m1 -o 'decoding with.*' client.log)"
check "pictures arrive and are shown" "[ '${fps:-0}' -ge 30 ]"

# The pointer: 25% across and 75% down on the client is the same spot on the host.
DISPLAY=:72 xdotool mousemove 100 100; sleep 0.3; DISPLAY=:72 xdotool mousemove 320 540; sleep 0.6
check "the pointer lands on the same spot" "DISPLAY=:71 xdotool getmouselocation | grep -qE 'x:(319|320|321) y:(539|540|541)'"
# Keys, as the host's X server sees them: 38 is A, 113 is Left.
DISPLAY=:71 stdbuf -oL xinput test-xi2 --root >keys.log 2>&1 & pids+=($!)
sleep 0.5; DISPLAY=:72 xdotool key a Left; sleep 1
check "keys arrive" "grep -A3 RawKeyPress keys.log | grep -q 'detail: 38' && grep -A3 RawKeyPress keys.log | grep -q 'detail: 113'"
# Closing the viewer ends both sides' session quickly.
DISPLAY=:72 xdotool key ctrl+alt+q; until_true "! kill -0 $c 2>/dev/null" 12
check "the viewer closes when asked" "! kill -0 $c 2>/dev/null && grep -q 'finished: Here' client.log"
until_true "grep -q 'client gone' host.log" 20
check "the host notices" "grep -q 'client gone' host.log"
# It must always count as the user's wish, or the client would reconnect by itself.
# On the way, two and three do without the graphics card.
here=0
for i in 1 2 3 4 5; do
    case $i in 2) how=--cpu;; 4) how=--gpu;; *) how=;; esac
    # shellcheck disable=SC2086
    DISPLAY=:72 "$client" --connect 127.0.0.1 $how --config-dir "$out/c" --log "again$i.log" & c=$!; pids+=("$c")
    until_true "grep -q 'shown [1-9]' again$i.log 2>/dev/null" 40
    DISPLAY=:72 xdotool key ctrl+alt+q; until_true "! kill -0 $c 2>/dev/null" 12
    grep -q "finished: Here" "again$i.log" && here=$((here + 1))
done
check "leaving on purpose is never taken for a lost connection ($here of 5)" "[ $here = 5 ]"
check "--cpu is remembered until --gpu" "[ \"\$(grep -l 'leaving the graphics card alone' again?.log | xargs)\" = 'again2.log again3.log' ]"
check "and shows pictures too" "grep -q 'shown [1-9]' again2.log && grep -q 'shown [1-9]' again3.log"

# Paired now: no PIN needed, and lost packets are recovered.
DISPLAY=:72 "$client" --connect 127.0.0.1 --window --drop 3 --config-dir "$out/c" --log client2.log & c=$!; pids+=("$c")
until_true "grep -q 'shown [1-9]' client2.log 2>/dev/null" 60; sleep 5
fps=$(sed -n 's/.*shown \([0-9]*\) decoded.*/\1/p' client2.log | tail -6 | sort -n | sed -n 3p)
echo "      median ${fps:-0} fps with 3% of packets lost"
check "reconnects without a PIN, and copes with loss" "[ '${fps:-0}' -ge 25 ]"
kill -TERM "$h"; until_true "! kill -0 $c 2>/dev/null" 40
check "quitting the host ends the client" "! kill -0 $c 2>/dev/null"
check "pairing secrets are private" "[ \$(stat -c %a c/client.ini) = 600 ]"

# The app windows, drawn, driven and closed.
DISPLAY=:71 "$host" --config-dir "$out/h2" --log host3.log & h=$!; pids+=("$h"); sleep 2
DISPLAY=:71 import -window root host-window.png
DISPLAY=:72 "$client" --config-dir "$out/c3" --log client3.log & c=$!; pids+=("$c"); sleep 4
DISPLAY=:72 import -window root client-window.png
check "both app windows open" "DISPLAY=:71 xdotool search --name 'SwiftScreen Host' >/dev/null && DISPLAY=:72 xdotool search --name 'SwiftScreen Client' >/dev/null"
"$client" --config-dir "$out/c3" --quit; "$host" --config-dir "$out/h2" --quit
check "--quit closes them" "! kill -0 $c 2>/dev/null && ! kill -0 $h 2>/dev/null"
[ "$bad" = 0 ] || { for f in *.log *.err; do echo "--- $f"; tail -25 "$f"; done; }
exit "$bad"
