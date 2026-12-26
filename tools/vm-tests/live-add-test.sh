#!/bin/sh
# Adds disks while the array is served and written to (`paritas add`): a data
# disk during a parity check, a second parity disk, one in the place of a disk
# that was taken out, and, to an array without parity, a larger disk and then
# parity. The server is killed in between. After each, a parity check must
# find no mismatch, and every file must be right. Needs ublk. Uses throwaway
# loop devices in /dev/shm (or in $LIVE_ADD_DIR) and a server with a socket
# and folders of its own; writes to no other disk. Run as root.
set -e
# The arrays of the machine it runs on have numbers of their own.
export PARITAS_TEST_ALONE=1
dir=${LIVE_ADD_DIR:-/dev/shm}/paritas-live-add-test
mnt=/mnt/paritas-live-add-test
export LC_ALL=C

ours() { paritas --socket "$dir/run/control.sock" "$@"; }

cleanup() { # the server, every loop device on the test's files, then the files
  touch "$dir/stop" 2> /dev/null || true
  sleep 1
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

fail() { echo "FAIL: $1"; ours status || true; tail -20 "$dir/log"; exit 1; }
pass() { echo "PASS: $1"; }

refused() { # words command...: it fails, and says so
  words=$1; shift
  if out=$(ours "$@" 2>&1 < /dev/null); then fail "not refused: $*"; fi
  echo "$out" | grep -q -- "$words" || fail "$* said: $out"
}

until_status() { # pattern: waits for a line of the status
  for i in $(seq 1 1500); do ours status | grep -Eq "$1" && return 0; sleep 0.2; done
  fail "the status never said: $1"
}

no_mismatch() {
  # One begun before ends first.
  for i in $(seq 1 600); do ours check > /dev/null 2>&1 && break; sleep 0.2; done
  until_status '^check +last finished just now: 0 mismatched'
}

serve() {
  paritas --socket "$dir/run/control.sock" serve --health-interval 0 --mount-root "$mnt" \
    --shares-file "$dir/shares.json" --smb-conf "$dir/smb.conf" --exports "$dir/exports" \
    --notify-file "$dir/notify.json" --state-dir "$dir/state" "$@" >> "$dir/log" 2>&1 &
  server=$!
  for i in $(seq 1 100); do ours status > /dev/null 2>&1 && break; sleep 0.2; done
  for i in $(seq 1 100); do mountpoint -q "$mnt/disk1" && return 0; ours status | grep -q 'no filesystem' && return 0; sleep 0.2; done
  fail "the server does not serve"
}

# Writes files to a disk, reading each back, until told to stop.
write() { # name of the disk
  (
    i=0
    while [ ! -e "$dir/stop" ]; do
      i=$((i + 1)); f=$mnt/$1/w$((i % 12))
      head -c 1500k /dev/urandom > "$dir/one-$1"
      { dd if="$dir/one-$1" of="$f" bs=1M conv=fsync status=none && cmp -s "$dir/one-$1" "$f"; } || echo "$f" >> "$dir/wrong"
      sha256sum "$f" > "$dir/sums-$1-$((i % 12))"
    done
  ) &
}
stop_writing() {
  touch "$dir/stop"; sleep 1.5; rm "$dir/stop"
  [ ! -e "$dir/wrong" ] || fail "written wrong: $(cat "$dir/wrong")"
}
files_right() { cat "$dir"/sums-* | sha256sum --quiet -c || fail "files changed"; }

cleanup
mkdir -p "$dir/run" "$dir/state" "$mnt"
chmod 700 "$dir/run"
p=$(disk p 500); d1=$(disk d1 360); d2=$(disk d2 420); q=$(disk q 520); d3=$(disk d3 380); small=$(disk small 12)

paritas create --parity "$p" --data "$d1" --region-size 8M > /dev/null
serve "$p" "$d1"
until_status '^ *parity P .* active'
ours format disk1 --yes > /dev/null
write disk1
refused 'too small' add "$small" --erase
refused 'already in the array' add "$d1" --erase
ours check > /dev/null || true
ours add "$d2" | grep -q 'added as disk 2; disk 2 is folded into parity' || fail "a data disk is not added"
[ -b /dev/ublkb1 ] || fail "it has no device"
ours format disk2 --yes > /dev/null
write disk2
until_status '^ *disk 2 .* active'
stop_writing; files_right; no_mismatch
pass "a data disk is added while the array is written to"

write disk1; write disk2
ours add "$q" --parity | grep -q 'added as parity Q' || fail "a parity disk is not added"
refused 'can be added only when every member is active' add "$d3"
until_status '^ *parity Q .* active'
stop_writing; files_right; no_mismatch
ours status | grep -q 'can survive 2 more' || fail "it does not survive two"
pass "a second parity disk too"

# Killed: the next server has them all.
kill -9 "$server"; wait "$server" 2> /dev/null || true
serve "$p" "$d1" "$d2" "$q"
for i in $(seq 1 100); do mountpoint -q "$mnt/disk2" && break; sleep 0.2; done
files_right
until_status '^dirty +0'
no_mismatch
pass "after a crash all are there"

# Taken out, and another disk in its place: with the number, and its own size.
write disk1
ours empty plan disk2 > /dev/null 2>&1 || true
ours remove disk2 --with-files --yes > /dev/null
for i in $(seq 1 600); do ours status | grep -q '^ *disk 2 ' || break; sleep 0.2; done
was=$(blockdev --getsize64 /dev/ublkb1)
ours add "$d3" | grep -q 'added as disk 2' || fail "a disk is not added in its place"
[ "$(blockdev --getsize64 /dev/ublkb1)" -lt "$was" ] || fail "it has the old one's device"
ours format disk2 --yes > /dev/null
mountpoint -q "$mnt/disk2" || fail "it is not mounted"
rm -f "$dir"/sums-disk2-*
write disk2
until_status '^ *disk 2 .* active'
stop_writing; files_right; no_mismatch
pass "a disk is added in the place of one that was taken out"
ours stop > /dev/null
ls /sys/block | grep -q ublkb && fail "a device is left"
ours start > /dev/null
for i in $(seq 1 100); do mountpoint -q "$mnt/disk2" && break; sleep 0.2; done
files_right
pass "and the array stops and starts as ever"
ours stop --exit > /dev/null; wait "$server" 2> /dev/null || true
rm -f "$dir"/sums-*

# Without parity: a larger disk, written to where nothing was before.
a=$(disk a 360); b=$(disk b 800); c=$(disk c 900)
paritas create --without-parity --data "$a" --region-size 8M > /dev/null
serve "$a"
ours format disk1 --yes > /dev/null
write disk1
ours add "$b" | grep -q 'nothing protects it' || fail "a disk is not added without parity"
ours format disk2 --yes > /dev/null
head -c 600M /dev/urandom > "$mnt/disk2/large"; sync
sha256sum "$mnt/disk2/large" > "$dir/sums-large"
ours add "$c" --parity | grep -q 'added as parity P' || fail "the first parity disk is not added"
until_status '^ *parity P .* active'
stop_writing; files_right; no_mismatch
ours status | grep -q 'can survive 1 more' || fail "it is not protected"
pass "an array without parity gets a larger disk, and parity, while it is used"
grep -E 'panicked|[Ee]rror:' "$dir/log" && fail "the server complained" || true
echo "live add test passed"
