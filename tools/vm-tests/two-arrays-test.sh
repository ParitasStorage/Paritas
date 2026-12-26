#!/bin/bash
# Serves two arrays at once: each keeps its files and its parity, also when the
# server is killed. One that is not known, lacks a disk, or has a number of the
# first one's is not started, and the first one is. On loop devices in /dev/shm
# (or in $TWO_ARRAYS_DIR), with a socket and folders of its own; writes to no
# other disk. Run as root.
set -e
dir=${TWO_ARRAYS_DIR:-/dev/shm}/paritas-two-arrays-test
mnt=/mnt/paritas-two-arrays-test
export LC_ALL=C

ours() { paritas --socket "$dir/run/control.sock" "$@"; }

cleanup() {
  ours stop --exit > /dev/null 2>&1 || true
  for i in $(seq 1 50); do [ -n "$server" ] && kill -0 "$server" 2> /dev/null || break; sleep 0.2; done
  for f in "$dir"/*.img; do
    [ -f "$f" ] && losetup -j "$f" | cut -d: -f1 | xargs -r -n1 losetup -d
  done
  rm -rf "$dir"
  # Only empty folders, written out in full: never what a variable says.
  rmdir /mnt/paritas-two-arrays-test/user/films /mnt/paritas-two-arrays-test/user/vms 2> /dev/null || true
  rmdir /mnt/paritas-two-arrays-test/disk[0-9]* /mnt/paritas-two-arrays-test/user /mnt/paritas-two-arrays-test 2> /dev/null || true
}
server=
trap cleanup EXIT

disk() { # name size_mb: a loop device on a new file
  truncate -s "$2M" "$dir/$1.img"
  losetup -P -f --show "$dir/$1.img"
}
fail() { echo "FAIL: $1"; ours status || true; tail -25 "$dir/log"; exit 1; }
pass() { echo "PASS: $1"; }
until_status() { # pattern, how often
  for i in $(seq 1 1500); do [ "$(ours status | grep -Ec "$1")" -ge "${2:-1}" ] && return 0; sleep 0.2; done
  fail "the status never said: $1"
}
serve() { # the first array's disks and the others'
  paritas --socket "$dir/run/control.sock" serve --array "$a" --health-interval 0 --mount-root "$mnt" \
    --shares-file "$dir/shares.json" --smb-conf "$dir/smb.conf" --exports "$dir/exports" \
    --notify-file "$dir/notify.json" --state-dir "$dir/state" "$@" >> "$dir/log" 2>&1 &
  server=$!
  for i in $(seq 1 150); do ours status 2> /dev/null | grep -q '^running' && return 0; sleep 0.2; done
  fail "the server does not serve"
}
stopped() { ours stop --exit > /dev/null; wait "$server"; server=; }
write() { # disk, name
  for i in 1 2 3; do head -c 9M /dev/urandom > "$mnt/$1/$2$i"; done
  sync; sha256sum "$mnt/$1/$2"? >> "$dir/sums"
}
right() { sha256sum --quiet -c "$dir/sums" || fail "files changed"; }

cleanup
mkdir -p "$dir/run" "$dir/state" "$mnt"
chmod 700 "$dir/run"
p1=$(disk p1 400); d1=$(disk d1 360); d2=$(disk d2 380)
p2=$(disk p2 400); d3=$(disk d3 350); d4=$(disk d4 390)
one="$p1 $d1 $d2"; two="$p2 $d3 $d4"
a=$(PARITAS_TEST_ALONE=1 paritas create --parity "$p1" --data "$d1" --data "$d2" --region-size 8M | sed -n 's/^created array //p')
b=$(paritas create --parity "$p2" --data "$d3" --data "$d4" --region-size 8M | tee "$dir/created" | sed -n 's/^created array //p')
n3=$(sed -nE 's/^its data disks are disks ([0-9]+) and ([0-9]+):.*/\1/p' "$dir/created"); n4=$((n3 + 1))
[ "$n3" -gt 2 ] || fail "the second array's numbers: $(cat "$dir/created")"

serve $one $two
until_status '^ *parity P .* active'
[ -b /dev/ublkb0 ] && ! [ -b "/dev/ublkb$((n3 - 1))" ] || fail "an array that is not known is served"
ours array | grep -q "^Main .*$a  disks 1 and 2$" || fail "the first array is not listed"
ours array | grep -q "^(not served) .*$b  disks $n3 and $n4$" || fail "the second array is not listed"
ours array add "$b" --name Fast | grep -q 'Fast is served from the next start' || fail "it is not let in"
stopped
pass "an array that is not known is left alone, until it is let in"

serve $one $two
until_status "^ *parity P of Fast .* active"
until_status '^ *parity P  .* active'
for n in 1 2 "$n3" "$n4"; do [ -b "/dev/ublkb$((n - 1))" ] || fail "disk $n has no device"; ours format "disk$n" --yes > /dev/null; done
write disk1 a; write disk2 b; write "disk$n3" c; write "disk$n4" d
right
pass "two arrays are served, each with its parity"

# New files of a share go to its own array only; what lies elsewhere is seen.
ours share set films > /dev/null
ours share set vms --array Fast --allocation most-free > /dev/null
for i in 1 2 3 4 5 6; do head -c 3M /dev/urandom > "$mnt/user/films/f$i"; head -c 3M /dev/urandom > "$mnt/user/vms/v$i"; done
[ "$(ls "$mnt"/disk[12]/films/f? | wc -l)" = 6 ] || fail "files of films are not all in the first array"
[ "$(ls "$mnt/disk$n3"/vms/v? "$mnt/disk$n4"/vms/v? 2> /dev/null | wc -l)" = 6 ] || fail "files of vms are not all in Fast"
! ls -d "$mnt/disk$n3/films" "$mnt/disk$n4/films" "$mnt"/disk[12]/vms 2> /dev/null || fail "a share has folders in the other array"
mkdir "$mnt/disk$n3/films"; echo there > "$mnt/disk$n3/films/other"
ours share set films --keep-together no > /dev/null
[ "$(cat "$mnt/user/films/other")" = there ] || fail "a file in the other array is not seen"
for i in 7 8 9; do echo $i > "$mnt/user/films/f$i"; done
[ "$(ls "$mnt/disk$n3/films")" = other ] || fail "a new file went to the other array"
if ours share set films --disks "1,$n3" > "$dir/said" 2>&1; then fail "disks of two arrays are taken"; fi
grep -q "disk $n3 belongs to another array" "$dir/said" || fail "it said: $(cat "$dir/said")"
sha256sum "$mnt"/user/films/* "$mnt"/user/vms/* >> "$dir/sums"
pass "a share keeps to its array"

kill -9 "$server"; wait "$server" 2> /dev/null || true
serve $one $two
until_status "^ *disk $n4 .* on $mnt/disk$n4"
grep -q "went on with the devices" "$dir/log" || fail "the devices were not taken over"
until_status "on $mnt/disk2"
for i in $(seq 1 50); do mountpoint -q "$mnt/user/vms" && break; sleep 0.2; done
right; write disk1 e; write "disk$n4" f; right
stopped
pass "both go on after the server was killed"

for u in "$a" "$b"; do
  paritas check --array "$u" $one $two > "$dir/check" 2>&1 || { cat "$dir/check"; fail "a check"; }
  grep -Eq '(^|[^0-9])0 mismatch' "$dir/check" || { cat "$dir/check"; fail "parity does not agree"; }
done
pass "and parity agrees in both"

serve $one "$p2" "$d3"
until_status "on $mnt/disk2"
grep -q "Fast was not started: disk $n4 not found" "$dir/log" || fail "nothing is said of the missing disk"
[ -b /dev/ublkb1 ] && ! [ -b "/dev/ublkb$((n3 - 1))" ] || fail "it is served without its disk"
for i in $(seq 1 50); do mountpoint -q "$mnt/user/films" && break; sleep 0.2; done
! ls -d "$mnt"/disk[12]/vms 2> /dev/null || fail "the share of an array that is away goes to the other"
stopped
serve $one $two
until_status "on $mnt/disk$n4"
for i in $(seq 1 50); do mountpoint -q "$mnt/user/vms" && break; sleep 0.2; done
right
stopped
pass "one that lacks a disk is not started, and the other is; with the disk it is again"
echo "two arrays test passed"
