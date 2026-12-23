#!/bin/bash
# Collects the licences of everything that is built into the apps into
# THIRD-PARTY.txt. Run it after changing dependencies.
set -euo pipefail
cd "$(dirname "$0")/.."
crates=$(for t in x86_64-pc-windows-msvc x86_64-unknown-linux-gnu aarch64-apple-darwin x86_64-apple-darwin; do
    cargo tree --workspace --locked -e normal --target $t --prefix none -f '{p}|{l}' || exit 1
done | tr -d '\r' | sed 's/ (\*)//' | grep -v '^swiftscreen' | grep . | LC_ALL=C sort -u)
registry=$(ls -d "${CARGO_HOME:-$HOME/.cargo}"/registry/src/*/ | head -1)
CRATES=$crates REGISTRY=${registry//\\//} perl -e '
    use strict;
    my (%who, %text, @list);
    for (split /\n/, $ENV{CRATES}) {
        my ($name, $version, $licence) = /^(\S+) v(\S+).*\|(.*)$/ or die "odd line: $_";
        push @list, "  $name $version ($licence)";
        opendir my $d, "$ENV{REGISTRY}$name-$version" or die "$name isn\x27t downloaded";
        my @all = sort grep /^(licen[cs]e|copying|notice|copyright|unicode)/i, readdir $d;
        # Where there is a choice, ours is MIT.
        my @mit = grep /mit/i, @all;
        @all = (@mit, grep /notice|unicode/i, @all) if @mit;
        @all or die "$name has no licence file";
        for my $f (@all) {
            next if -d "$ENV{REGISTRY}$name-$version/$f";
            open my $h, "<", "$ENV{REGISTRY}$name-$version/$f" or die;
            local $/; my $t = <$h>; $t =~ s/\r//g; $t =~ s/^\s+|\s+$//g;
            (my $k = lc $t) =~ s/\s+/ /g;
            $text{$k} //= $t; push @{$who{$k}}, $name;
        }
    }
    my $line = "-" x 78;
    print "SwiftScreen contains the following software by others.\n\nRust crates:\n", join("\n", @list), "\n";
    print "\n$line\n", join(", ", @{$who{$_}}), "\n$line\n\n$text{$_}\n" for sort { $who{$a}[0] cmp $who{$b}[0] || $a cmp $b } keys %text;
' > THIRD-PARTY.txt
cat >> THIRD-PARTY.txt <<'END'

------------------------------------------------------------------------------
Only in the Linux packages: FFmpeg (libavcodec, libavutil)
------------------------------------------------------------------------------

https://ffmpeg.org, GNU Lesser General Public License 2.1 or later. The text is
in /usr/share/common-licenses/LGPL-2.1 and at
https://www.gnu.org/licenses/old-licenses/lgpl-2.1.html. These are unmodified
builds; installer/linux/build-ffmpeg.sh shows how they are made, and the source
is next to the packages on SwiftScreen's releases page. You may replace the
libraries in /usr/lib/swiftscreen-host and /usr/lib/swiftscreen-client with
your own builds.

------------------------------------------------------------------------------
Only in the Linux packages: OpenH264
------------------------------------------------------------------------------

Copyright (c) 2013, Cisco Systems
All rights reserved.

Redistribution and use in source and binary forms, with or without modification,
are permitted provided that the following conditions are met:

* Redistributions of source code must retain the above copyright notice, this
  list of conditions and the following disclaimer.

* Redistributions in binary form must reproduce the above copyright notice, this
  list of conditions and the following disclaimer in the documentation and/or
  other materials provided with the distribution.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND
ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED
WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE FOR
ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES
(INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES;
LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON
ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
(INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS
SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
END
