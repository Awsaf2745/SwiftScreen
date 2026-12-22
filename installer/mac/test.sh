#!/bin/bash
# Runs the installed host and client against each other on one Mac: the host adds
# a display, and the client shows it on the real one. Used on GitHub.
# Usage: test.sh <helpers, compiled from try.swift> <folder for results>
set -u
helper=$1 out=$2
mkdir -p "$out"; cd "$out" || exit 1
host="/Applications/SwiftScreen Host.app/Contents/MacOS/swiftscreen-host"
client="/Applications/SwiftScreen Client.app/Contents/MacOS/swiftscreen-client"
pids=(); trap 'kill "${pids[@]}" 2>/dev/null' EXIT
bad=0
check() { if eval "$2"; then echo "ok    $1"; else echo "FAIL  $1"; bad=1; fi; }
until_true() { for _ in $(seq "$2"); do eval "$1" && return 0; sleep 0.25; done; return 1; }
screens() { "$helper" screens; }
median() { sed -n 's/.*shown \([0-9]*\) decoded.*/\1/p' "$1" | tail -8 | sort -n | sed -n 4p; }

"$helper" mode 1920 1080 && sleep 1.5
screens | tee before.txt
"$host" --headless --quiet --pin 123456 --config-dir "$out/h" --log host.log 2>host.err & h=$!; pids+=("$h")
until_true "nc -z 127.0.0.1 47800" 40
"$client" --connect 127.0.0.1 --pin 123456 --config-dir "$out/c" --log client.log 2>client.err & c=$!; pids+=("$c")
until_true "grep -q 'shown [1-9]' client.log 2>/dev/null" 80
screens | tee during.txt
check "a second display appears" "[ \$(grep -c '' during.txt) = \$((\$(grep -c '' before.txt) + 1)) ] && grep -q 'vendor 21331' during.txt"
check "and changes nothing about the first" "[ \"\$(grep -v 'vendor 21331' during.txt)\" = \"\$(cat before.txt)\" ]"
"$helper" motion 60 2 >motion.txt & m=$!; pids+=("$m")
sleep 8
screencapture -x -D1 main.png; screencapture -x -D2 second.png
echo "      median $(median client.log) fps of $(tail -1 motion.txt); $(grep -o 'encoding with.*' host.log | tail -1); $(grep -o 'decoding .*' client.log | tail -1); $(grep -o 'drawing with.*' client.log)"
check "pictures arrive and are shown" "[ '$(median client.log || echo 0)' -ge 15 ]"
diff=$("$helper" compare main.png second.png); echo "      difference $diff"
check "the client shows what is on the second display" "[ ${diff%% *} -le 6 ]"

# The pointer: a quarter across the picture and three quarters down is the same
# spot over there. The picture is in the middle, as large as it fits.
read -r _ x y w hh _ < <(grep -v 'vendor 21331' during.txt)
read -r _ x2 y2 w2 h2 _ < <(grep 'vendor 21331' during.txt)
spot=$(awk "BEGIN{k=$w/$w2; if ($hh/$h2<k) k=$hh/$h2; printf \"%d %d\", $x+($w-$w2*k)/2+$w2*k/4, $y+($hh-$h2*k)/2+$h2*k*3/4}")
"$helper" move $spot; sleep 0.7
at=$("$helper" where); echo "      the mouse was moved to $spot and is at $at"
check "the pointer lands on the same spot" "[ \$((${at% *} - ($x2 + $w2 / 4))) -ge -2 ] && [ \$((${at% *} - ($x2 + $w2 / 4))) -le 2 ] && [ \$((${at#* } - ($y2 + $h2 * 3 / 4))) -ge -2 ] && [ \$((${at#* } - ($y2 + $h2 * 3 / 4))) -le 2 ]"
screencapture -x -D1 pointer.png
"$helper" leave; until_true "! kill -0 $c 2>/dev/null" 20
check "the viewer closes when asked" "! kill -0 $c 2>/dev/null && grep -q 'finished: Here' client.log"
until_true "grep -q 'client gone' host.log" 20
check "the host notices" "grep -q 'client gone' host.log"
until_true "[ \"\$(screens)\" = \"\$(cat before.txt)\" ]" 20
check "and takes its display away" "[ \"\$(screens)\" = \"\$(cat before.txt)\" ]"

# The same host again, for a screen of another size that is already paired.
kill $m; "$helper" mode 1024 768 && sleep 1.5
screens >before.txt
"$client" --connect 127.0.0.1 --config-dir "$out/c" --log client2.log 2>>client.err & c=$!; pids+=("$c")
until_true "grep -q 'shown [1-9]' client2.log 2>/dev/null" 80
screens | tee during.txt
"$helper" motion 60 2 >motion2.txt & m=$!; pids+=("$m")
sleep 6; screencapture -x -D1 main2.png; screencapture -x -D2 second2.png
diff=$("$helper" compare main2.png second2.png); echo "      median $(median client2.log) fps, difference $diff"
check "it also works a second time, in another size" "grep 'vendor 21331' during.txt | grep -q 'pixels 1024x768' && [ \$(grep -c '' during.txt) = 2 ] && [ ${diff%% *} -le 6 ]"
kill -9 $h; until_true "[ \"\$(screens)\" = \"\$(cat before.txt)\" ]" 40
check "even a killed host leaves no display behind" "[ \"\$(screens)\" = \"\$(cat before.txt)\" ] && ! pgrep -f hold-display"
kill -TERM $c; until_true "! kill -0 $c 2>/dev/null" 40
check "the client quits when told to" "! kill -0 $c 2>/dev/null"

# The other half of the programs, for Intel; in a window, and losing packets.
if arch -x86_64 /usr/bin/true 2>/dev/null; then
    arch -x86_64 "$host" --headless --quiet --source main --config-dir "$out/h" --log host-intel.log 2>>host.err & h=$!; pids+=("$h")
    until_true "nc -z 127.0.0.1 47800" 80
    arch -x86_64 "$client" --connect 127.0.0.1 --window --stats --drop 3 --config-dir "$out/c" --log client-intel.log 2>>client.err & c=$!; pids+=("$c")
    until_true "grep -q 'shown [1-9]' client-intel.log 2>/dev/null" 80; sleep 6
    screencapture -x -D1 window.png
    echo "      median $(median client-intel.log) fps; $(grep -o 'encoding with.*' host-intel.log | tail -1)"
    check "it also works for Intel, paired, with packets lost" "[ '$(median client-intel.log || echo 0)' -ge 10 ]"
    kill -TERM $h; until_true "! kill -0 $h 2>/dev/null" 40
    check "the host quits when told to" "! kill -0 $h 2>/dev/null"
    until_true "! kill -0 $c 2>/dev/null" 40
    check "which ends the client" "! kill -0 $c 2>/dev/null"
fi
check "pairing secrets are private" "[ \$(stat -f %Lp c/client.ini) = 600 ]"

# The app windows, drawn and closed. The moving one would hide them.
kill $m
"$host" --config-dir "$out/h2" --log host3.log & h=$!; pids+=("$h"); sleep 1.5
screencapture -x -D1 host-window.png
"$client" --config-dir "$out/c3" --log client3.log & c=$!; pids+=("$c"); sleep 1.5
screencapture -x -D1 client-window.png
"$client" --config-dir "$out/c3" --quit; "$host" --config-dir "$out/h2" --quit
check "--quit closes them" "! kill -0 $c 2>/dev/null && ! kill -0 $h 2>/dev/null"
[ "$bad" = 0 ] || { for f in *.log *.err; do echo "--- $f"; tail -25 "$f"; done; }
exit "$bad"
