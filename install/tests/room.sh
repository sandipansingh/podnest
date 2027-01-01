#!/usr/bin/env bash
# Tests server/podnest-room with a small disk in memory and a stand-in for Docker. It needs root, and
# touches nothing outside its own folder.
#
#   install/tests/room.sh
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
room=$(dirname "$here")/server/podnest-room
work=$(mktemp -d) passed=0 failed=0
export PODNEST_ROOM_APP=$work/app PODNEST_ROOM_DATA=$work/disk PODNEST_ROOM_NOTE=$work/note PATH=$work/bin:$PATH
trap 'umount "$work/disk"; rm -rf "$work"' EXIT

check() {
  local what=$1; shift
  if "$@" >"$work/check" 2>&1; then passed=$((passed + 1)); echo "  ok    $what"
  else failed=$((failed + 1)); echo "  FAIL  $what"; sed 's/^/          /' "$work/check" "$work/said" | tail -8; fi
}
no() { ! "$@"; }
is() { [ "$1" = "$2" ] || { echo "got: $1"; echo "expected: $2"; return 1; }; }
run() { "$room" "$@" >"$work/said" 2>&1; }
said() { grep -q "$1" "$work/said"; }
fill() { fallocate -l "$(($(df -Pm "$work/disk" | awk 'NR == 2 { print $4 }') - $1))M" "$work/disk/other-files"; } # MB that stay free
size() { stat -c %s "$work/disk/spare-room" 2>/dev/null; }

mkdir -p "$work/app" "$work/disk" "$work/bin" "$work/up"
mount -t tmpfs -o size=4G podnest-room-test "$work/disk" || exit 2
# A part runs if there is a file with its name.
printf '#!/bin/sh\n[ -e "%s/up/$4" ] && echo true\n' "$work" >"$work/bin/docker"
printf '#!/bin/sh\necho "$1" >>"%s/started"\n[ ! -e "%s/broken" ] && touch "%s/up/podnest-caddy"\n' "$work" "$work" "$work" >"$work/app/podnest-admin"
chmod 755 "$work/bin/docker" "$work/app/podnest-admin"

run; check "does nothing where Podnest is not installed" no test -e "$work/disk/spare-room"
echo PODNEST_DATABASE=sqlite >"$work/app/.env"; touch "$work"/up/podnest-{web,engine,caddy}
run; check "keeps 256 MB back" is "$(size)" 268435456
check "and says nothing about it" is "$(cat "$work/said")" ""
rm "$work/disk/spare-room"; fill 2500
run; check "but not if builds need the space" no test -e "$work/disk/spare-room"
rm "$work/disk/other-files"; run; fill 500
run; check "a disk that is only almost full changes nothing" is "$(size)$(ls "$work/note" 2>/dev/null)" 268435456

rm "$work/disk/other-files"; fill 0
run boot; check "a full disk gets the space, before Docker starts" no test -e "$work/disk/spare-room"
check "and it says that the disk is full" said "The disk is full"
check "there is room to work" is "$(df -Pm "$work/disk" | awk 'NR == 2 { print $4 }')" 256
rm "$work/up/podnest-caddy"
run; check "starts Podnest when a part could not run" is "$(cat "$work/started")" start
run; check "but only once" is "$(cat "$work/started")" start
check "does not take the space again yet" no test -e "$work/disk/spare-room"

rm "$work/disk/other-files"; fill 0; rm "$work/up/podnest-caddy" "$work/started"
run; check "starts nothing while there is no room at all" no test -e "$work/started"
run; check "does not repeat itself each minute" is "$(cat "$work/said")" ""
rm "$work/disk/other-files"; mkdir "$work/disk/updates"; touch "$work/disk/updates/in-progress"
flock "$work/app/.lock" "$room" >"$work/said" 2>&1; check "leaves an update alone that still runs" no test -e "$work/started"
run boot; check "nor before Docker starts" no test -e "$work/started"
run; check "puts back an update that the full disk broke" is "$(head -n 1 "$work/started")" recover
rm "$work/started" "$work/note"
run; check "also one that was killed, without a full disk, and while all parts run" is "$(cat "$work/started")" recover
rm "$work/disk/updates/in-progress" "$work/up/podnest-caddy" "$work/started"
touch "$work/note"
flock "$work/app/.lock" "$room" >"$work/said" 2>&1; check "waits while another podnest-admin command works" is "$(cat "$work/said" "$work/started" 2>/dev/null)" ""
touch "$work/broken"
check "fails if Podnest does not start" no run
check "and says what may help" said "systemctl restart docker"
rm "$work/broken"
check "tries again a minute later" run
check "and says that all is well" said "has room again"
check "the space is kept back again" is "$(size)" 268435456
rm "$work/up/podnest-caddy" "$work/started"
run; check "leaves a part alone that a person stopped, when the disk was not full" no test -e "$work/started"
echo; echo "$passed passed, $failed failed"
[ "$failed" = 0 ]
