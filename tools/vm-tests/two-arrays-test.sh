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
  rmdir "$mnt"/* "$mnt" 2> /dev/null || true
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
stopped
pass "an array that is not known is left alone"

echo "{\"arrays\": [{\"uuid\": \"$a\", \"name\": \"Main\"}, {\"uuid\": \"$b\", \"name\": \"Fast\"}]}" > "$dir/arrays.json"
serve $one $two
until_status "^ *parity P of Fast .* active"
until_status '^ *parity P  .* active'
for n in 1 2 "$n3" "$n4"; do [ -b "/dev/ublkb$((n - 1))" ] || fail "disk $n has no device"; ours format "disk$n" --yes > /dev/null; done
write disk1 a; write disk2 b; write "disk$n3" c; write "disk$n4" d
right
pass "two arrays are served, each with its parity"

kill -9 "$server"; wait "$server" 2> /dev/null || true
serve $one $two
until_status "^ *disk $n4 .* on $mnt/disk$n4"
grep -q "went on with the devices" "$dir/log" || fail "the devices were not taken over"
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
stopped
serve $one $two
until_status "on $mnt/disk$n4"
right
stopped
pass "one that lacks a disk is not started, and the other is; with the disk it is again"
echo "two arrays test passed"
