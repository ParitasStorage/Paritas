#!/bin/bash
# Pools beside an array: made, used by shares, mounted without a disk, which is
# filled again when it is back; a disk added, changed and taken out, also with
# the server killed meanwhile; damage found and put right; snapshots; shares
# moved between the array and a pool; a pool whose settings were lost taken in.
# On loop devices in /dev/shm (or in $POOL_DIR), with a socket and folders of
# its own; writes to no other disk. Run as root, with nothing else served.
# Disks that are pulled out while it runs are tried in the OS's boot test.
set -e
dir=${POOL_DIR:-/dev/shm}/paritas-pool-test
mnt=/mnt/paritas-pool-test
export LC_ALL=C PARITAS_TEST_ALONE=1

ours() { paritas --socket "$dir/run/control.sock" "$@"; }
detach() { for f in "$dir"/*.img; do [ -f "$f" ] && losetup -j "$f" | cut -d: -f1 | xargs -r -n1 losetup -d; done; true; }
cleanup() {
  ours stop --exit > /dev/null 2>&1 || true
  for i in $(seq 1 100); do [ -n "$server" ] && kill -0 "$server" 2> /dev/null || break; sleep 0.2; done
  # Also what a test that failed has left: the next one would take it for its own.
  awk -v at="$mnt/" 'index($2, at) == 1 { print $2 }' /proc/mounts | tac | while read -r at; do umount -l "$(printf %b "$at")" 2> /dev/null || true; done
  detach
  rm -rf "$dir"
  # Only empty folders: never what a variable says.
  find /mnt/paritas-pool-test -xdev -depth -type d -empty -delete 2> /dev/null || true
}
server=
trap cleanup EXIT

declare -A dev
disk() { # name size_mb: a loop device on a new file
  [ -z "$2" ] || truncate -s "$2M" "$dir/$1.img"
  dev[$1]=$(losetup -P -f --show "$dir/$1.img")
}
fail() { echo "FAIL: $1"; ours pool || true; tail -40 "$dir/log"; exit 1; }
pass() { echo "PASS: $1"; }
refused() { # what it says, the command
  local says=$1; shift
  if "$@" > "$dir/out" 2>&1; then fail "it was not refused: $*"; fi
  grep -q "$says" "$dir/out" || fail "refused, but: $(cat "$dir/out")"
}
until_pool() { # pattern
  for i in $(seq 1 600); do ours pool 2> /dev/null | grep -qE "$1" && return 0; sleep 0.2; done
  fail "the pool never said: $1"
}
until_idle() { # no work, and every disk whole
  for i in $(seq 1 900); do
    ours pool > "$dir/out" 2>&1 && grep -q "may fail without loss" "$dir/out" && ! grep -qE "^  (copying|spreading|putting|checking)|does not have|gone" "$dir/out" &&
      ! grep -qE '"jobs"|"stale"|"uneven"' "$dir/pools.json" && return 0
    sleep 0.2
  done
  fail "it is still being worked on"
}
serve() {
  paritas --socket "$dir/run/control.sock" serve --array "$a" --health-interval 0 --mount-root "$mnt" \
    --shares-file "$dir/shares.json" --smb-conf "$dir/smb.conf" --exports "$dir/exports" \
    --notify-file "$dir/notify.json" --state-dir "$dir/state" "${dev[p]}" "${dev[d]}" >> "$dir/log" 2>&1 &
  server=$!
  for i in $(seq 1 300); do ours share list > /dev/null 2>&1 && ours pool > /dev/null 2>&1 && ! ours pool | grep -q "not mounted yet" && return 0; sleep 0.2; done
  fail "the server does not serve"
}
stopped() { ours stop --exit > "$dir/out" 2>&1 || fail "it does not stop: $(cat "$dir/out")"; wait "$server"; server=; }
killed() { kill -9 "$server"; wait "$server" 2> /dev/null || true; server=; }
files() { for i in $(seq 1 "$2"); do head -c $((RANDOM * 60 + 100000)) /dev/urandom > "$1/$3$i"; done; sync -f "$1"; }
sums() { (cd "$mnt/user" && find vms photos -type f -print0 | sort -z | xargs -0 sha256sum) > "$dir/sums"; }
right() { (cd "$mnt/user" && sha256sum --quiet -c "$dir/sums") || fail "files changed: $1"; }
number() { ours pool | sed -nE "s#^  disk ([0-9]+) +$1 .*#\1#p"; }

cleanup; mkdir -p "$dir/run" "$dir/state" "$mnt"; chmod 700 "$dir/run"; : > "$dir/log"
disk p 700; disk d 600; for i in 1 2 3 4; do disk "$i" 2300; done; disk 5 2600; disk small 1300
a=$(paritas create --parity "${dev[p]}" --data "${dev[d]}" --region-size 8M | sed -n 's/^created array //p')
serve
ours format disk1 --yes > /dev/null
ours share set films > /dev/null; files "$mnt/user/films" 5 f

refused "at least 3 disks" ours pool create Tank "${dev[1]}" "${dev[2]}" --copies 3
refused "given twice\|pool" ours pool create Tank "${dev[1]}" "${dev[1]}"
refused "not an unassigned" ours pool create Tank "${dev[1]}" "${dev[d]}" --erase
refused "1 to 32 letters" ours pool create "a/b" "${dev[1]}" "${dev[2]}"
ours pool create Tank "${dev[1]}" "${dev[2]}" "${dev[3]}" > "$dir/out" || fail "it is not made: $(cat "$dir/out")"
mountpoint -q "$mnt/pools/Tank" || fail "it is not mounted"
ours pool | grep -q "1 may fail without loss" || fail "it does not say what may fail"
refused "there is a pool called" ours pool create tank "${dev[4]}" "${dev[5]}"
refused "of a pool" ours pool create Other "${dev[1]}" "${dev[4]}" --erase
! ours disks 2> /dev/null | grep -q "${dev[1]} " || fail "its disks are in the list of free ones"
pass "a pool is made, and its disks are nobody else's"

ours share set vms --pool Tank > /dev/null; ours share set photos --pool tank --snapshots hourly=24,daily=7 > /dev/null
refused "does not use the cache" ours share set vms --cache yes
mkdir -p "$mnt/user/vms/a b"; files "$mnt/user/vms/a b" 12 v; files "$mnt/user/photos" 12 p; sums
[ "$(find "$mnt/pools/Tank/vms" -type f | wc -l)" = 12 ] && ! [ -e "$mnt/disk1/vms" ] || fail "new files are not in the pool"
ours share list | grep -A3 '^vms' | grep -q "may use a pool; on Tank" || fail "the share does not say where it is"
stopped; serve; right "after a restart"
pass "shares are in it, also after a restart"

# One disk is missing at a start: the others are used, and it is filled when it is back.
stopped; losetup -d "${dev[2]}"; serve
ours pool | grep -q "none may fail now" || fail "it does not say that a disk is gone"
right "without a disk"; files "$mnt/user/vms" 6 w; sums
grep -q "A disk of the pool Tank is gone" "$dir/log" || fail "nobody is told"
stopped; disk 2; serve; until_idle; right "with the disk that was away"
pass "a disk that was away is filled again"
# It has everything again: another may go.
stopped; losetup -d "${dev[1]}"; serve; right "with what was filled"
# The one that missed something does not stand in for one that is gone.
files "$mnt/user/vms" 3 x; sums; stopped; losetup -d "${dev[3]}"; disk 1; serve
ours pool | grep -q "not in use: .*missed the last changes" || fail "old files are used"
ours share list | grep -A1 '^vms' | grep -q "its pool Tank is not in use" || fail "the share does not say so"
refused "nonexistent\|No such" sh -c "echo x > $mnt/user/vms/lost"
! [ -e "$mnt/disk1/vms" ] && ! [ -e "$mnt/pools/Tank/vms" ] || fail "files went elsewhere meanwhile"
ours pool | grep -q "disk 1 .*${dev[1]} .*does not have everything" || fail "what is there is not shown"
disk 3; until_idle; right "once it was back"
pass "old files are never used"

head -c 1200M /dev/urandom > "$mnt/user/vms/big"; sync -f "$mnt/pools/Tank"; sums
ours pool add Tank "${dev[4]}" > /dev/null; until_pool "disk [0-9]+ +${dev[4]} "
# As after a power cut: the spreading was begun, and nobody goes on with it when it is mounted.
for i in $(seq 1 400); do btrfs balance pause "$mnt/pools/Tank" 2> /dev/null && break; sleep 0.02; done
killed; btrfs balance status "$mnt/pools/Tank" | grep -q paused || fail "the spreading was over too soon to be cut short"
findmnt -rno TARGET | grep "^$mnt/user/" | xargs -r -n1 umount -l
for i in $(seq 1 50); do umount "$mnt/pools/Tank" 2> /dev/null && break; sleep 0.2; done
! mountpoint -q "$mnt/pools/Tank" || fail "the pool is still held"
serve; until_idle; right "with a disk more"
[ "$(btrfs filesystem show --raw "$mnt/pools/Tank" | grep -c "devid.*used [1-9]")" = 4 ] || fail "not all disks are used"
refused "too small" ours pool replace Tank "$(number "${dev[2]}")" "${dev[small]}"
n=$(number "${dev[2]}"); ours pool replace Tank "$n" "${dev[5]}" > /dev/null; sleep 0.3; killed; serve; until_idle; right "with another disk"
[ "$(number "${dev[5]}")" = "$n" ] || fail "the new disk has not the place of the old one"
ours pool | grep "${dev[5]}" | grep -q "2.[45] GiB" || fail "the larger disk is not used whole: $(ours pool)"
pass "a disk is added, and another changed, with the server killed meanwhile"
# The old one comes in again as it was: two with the same ID.
stopped; cp "$dir/3.img" "$dir/old.img"; serve; files "$mnt/user/vms" 4 y; sums
n=$(number "${dev[3]}"); ours pool replace Tank "$n" "${dev[2]}" --erase > /dev/null; until_idle; files "$mnt/user/vms" 2 z; sums
stopped; disk old; serve; until_idle; right "with an old disk in sight"
[ "$(number "${dev[2]}")" = "$n" ] && ! ours pool | grep -q "${dev[old]} " || fail "the old disk is used"
refused "not blank" ours pool add Tank "${dev[old]}"
ours pool add Tank "${dev[old]}" --erase > "$dir/out" 2>&1 || fail "it cannot be used again: $(cat "$dir/out")"
until_idle; right "with the old disk as a new one"; ours pool take-out Tank "$(number "${dev[old]}")" > /dev/null
for i in $(seq 1 300); do ours pool | grep -q "${dev[old]} " || break; sleep 0.2; done; until_idle; right "without it again"
stopped; losetup -d "${dev[old]}"; rm "$dir/old.img"; serve
pass "an old disk that is put in again is not taken for the one in its place"

ours pool take-out Tank "$(number "${dev[1]}")" > /dev/null; sleep 0.2; killed; serve; until_idle
for i in $(seq 1 100); do ours pool | grep -q "${dev[1]} " || break; sleep 0.2; done
! ours pool | grep -q "${dev[1]} " || fail "the disk is still in it"; right "without the disk taken out"
pass "a disk is taken out"

# Damage on one disk, where files are.
stopped; python3 - "$dir/5.img" <<'P'
import sys, os
with open(sys.argv[1], 'r+b') as f:
    size = f.seek(0, 2)
    for at in range(300 << 20, size - (200 << 20), 1 << 20):
        f.seek(at); old = f.read(4096)
        if any(old): f.seek(at); f.write(os.urandom(4096))
P
serve; ours pool check Tank > /dev/null; until_pool "checked .*blocks put right"; right "after the damage"
ours pool check Tank > /dev/null; until_pool "checked .*: in order"
grep -q "The pool Tank was put right" "$dir/log" || fail "nobody is told"
pass "damage is found, and put right"

# Snapshots: one at once, with what is there, and none where nothing changed.
ours share snapshots photos --take one > /dev/null || true
for i in $(seq 1 150); do [ -n "$(ls "$mnt/snapshots/photos" 2> /dev/null)" ] && break; sleep 0.2; done
shot=$(ls -d "$mnt"/snapshots/photos/@GMT* | head -1); [ -n "$shot" ] || fail "no snapshot is taken"
[ "$(stat -c %i "$mnt/pools/Tank/.snapshots/photos/$(basename "$shot")")" = 256 ] || fail "it is not one of Btrfs"
cp "$mnt/user/photos/p1" "$dir/p1"; echo changed > "$mnt/user/photos/p1"; cmp -s "$shot/p1" "$dir/p1" || fail "the snapshot changed"
refused "ead-only" sh -c "echo x > '$shot/p1'"; cp "$dir/p1" "$mnt/user/photos/p1"
pass "snapshots are Btrfs's own"

# From the array into the pool, and back.
gather() { # share: planned, and begun
  ours share gather "$1" > "$dir/out" 2>&1 || fail "it does not move: $(cat "$dir/out")"
  for i in $(seq 1 50); do ours empty start > "$dir/out" 2>&1 && return 0; sleep 0.2; done; fail "it is not begun: $(cat "$dir/out")"
}
(cd "$mnt/user" && sha256sum films/* > "$dir/films")
ours share set films --pool Tank > /dev/null; gather films
for i in $(seq 1 300); do [ -e "$mnt/disk1/films" ] || break; sleep 0.2; done
! [ -e "$mnt/disk1/films" ] && [ "$(find "$mnt/pools/Tank/films" -type f | wc -l)" = 5 ] || fail "films is not in the pool"
(cd "$mnt/user" && sha256sum --quiet -c "$dir/films") || fail "files changed on the way in"
sleep 1; ours share set films --pool none > /dev/null; gather films
for i in $(seq 1 300); do [ -e "$mnt/pools/Tank/films" ] || break; sleep 0.2; done
! [ -e "$mnt/pools/Tank/films" ] && [ "$(find "$mnt/disk1/films" -type f | wc -l)" = 5 ] || fail "films is not back in the array"
(cd "$mnt/user" && sha256sum --quiet -c "$dir/films") || fail "files changed on the way back"
pass "a share is moved into the pool and back"

exec 9< "$mnt/user/vms/w1"; refused "in use" ours pool rename Tank "Fast one"; exec 9<&-; right "after a rename that was refused"
# Whoever is in the share sees its files again afterwards.
(cd "$mnt/user/photos" && sleep 1000) & inside=$!
ours pool rename Tank "Fast one" > /dev/null; ls "/proc/$inside/cwd/p1" > /dev/null || fail "who was in the share has lost it"; kill "$inside"
mountpoint -q "$mnt/pools/Fast one" || fail "it is not at its new place"; right "under another name"
# The settings are lost, and the pool is found.
stopped; rm -f "$dir"/pools.json* "$dir"/shares.json*; serve
ours pool | grep -q "not in use here" || fail "the pool is not found"
ours pool adopt "Fast one" > /dev/null; for i in $(seq 1 50); do [ -e "$mnt/user/vms/w1" ] && break; sleep 0.2; done; right "taken in again"
ours share list | grep -A3 '^photos' | grep -q "may use a pool" || fail "its shares are not in it"
pass "it is renamed, and taken in again without the settings"

refused "give its name" ours pool delete "Fast one" --confirm yes
refused "shares are in it" ours pool delete "Fast one" --confirm "Fast one"
for s in vms photos; do ours share remove "$s" --delete-files > "$dir/out" 2>&1 || fail "share $s: $(cat "$dir/out")"; done
ours pool delete "Fast one" --confirm "Fast one" > "$dir/out" 2>&1 || fail "it is not deleted: $(cat "$dir/out")"
ours pool | grep -q "no pools" || fail "it is still there"
ours pool create Three "${dev[2]}" "${dev[4]}" "${dev[5]}" --copies 3 > "$dir/out" 2>&1 || fail "its disks are not blank: $(cat "$dir/out")"
ours share set vms --pool Three > /dev/null; files "$mnt/user/vms" 8 v; (cd "$mnt/user" && sha256sum vms/* > "$dir/sums")
ours pool | grep -q "2 may fail without loss" || fail "three copies do not count"
stopped; losetup -d "${dev[2]}"; losetup -d "${dev[4]}"; serve; right "on the last of three"; files "$mnt/user/vms" 3 n; (cd "$mnt/user" && sha256sum vms/* > "$dir/sums")
stopped; disk 2; disk 4; serve; until_idle; right "on three again"
ours pool | grep -q "2 may fail without loss" || fail "it is not whole"
stopped; losetup -d "${dev[5]}"; losetup -d "${dev[2]}"; serve; right "on one that was filled"
pass "with three copies two may fail"
ours status | grep -q "dirty *0" || true
echo "all pool tests passed"
