#!/bin/sh
# Has a data disk that is larger than parity use all of itself once parity is
# larger (`paritas grow`), served, with a filesystem and files on it, and the
# server killed in between; then a parity check must find no mismatch. Then erasing (`paritas erase`): what is
# refused, a disk with partitions, and a data disk's filesystem, which is then
# made anew. Needs ublk. Uses throwaway loop devices in /dev/shm (or in
# $GROW_TEST_DIR) and a server with a socket and folders of its own; writes to
# no other disk. Run as root.
set -e
# The arrays of the machine it runs on have numbers of their own.
export PARITAS_TEST_ALONE=1
dir=${GROW_TEST_DIR:-/dev/shm}/paritas-grow-test
mnt=/mnt/paritas-grow-test
export LC_ALL=C

ours() { paritas --socket "$dir/run/control.sock" "$@"; }

cleanup() { # the server, every loop device on the test's files, then the files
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
  ours check > /dev/null
  until_status '^check +last finished just now: 0 mismatched'
}

size() { df --output=size -B1M "$mnt/$1" | tail -1 | tr -d ' '; }

serve() {
  paritas --socket "$dir/run/control.sock" serve --health-interval 0 --mount-root "$mnt" \
    --shares-file "$dir/shares.json" --smb-conf "$dir/smb.conf" --exports "$dir/exports" \
    --notify-file "$dir/notify.json" --state-dir "$dir/state" \
    "$p" "$d1" "$d2" "$p2" >> "$dir/log" 2>&1 &
  server=$!
  for i in $(seq 1 100); do ours status > /dev/null 2>&1 && return 0; sleep 0.2; done
  fail "the server does not answer"
}

cleanup
mkdir -p "$dir/run" "$dir/state" "$mnt"
chmod 700 "$dir/run"
p=$(disk p 420)
d1=$(disk d1 1000)
d2=$(disk d2 400)
p2=$(disk p2 1100)
spare=$(disk spare 200)
# What was on the disk before, where it is not used at first.
head -c 500M /dev/urandom | dd of="$d1" bs=1M seek=450 conv=fsync status=none

paritas create --parity "$p" --data "$d1" --data "$d2" --region-size 8M > /dev/null
serve
until_status '^ *parity P .* active'
ours format disk1 --yes > /dev/null
ours format disk2 --yes --filesystem ext4 > /dev/null
mkdir -p "$mnt/disk1/files"
for i in 1 2 3 4 5; do head -c 20M /dev/urandom > "$mnt/disk1/files/$i"; done
(cd "$mnt/disk1/files" && sha256sum ./* > "$dir/sums")
was=$(size disk1)

refused 'as large as the smallest parity disk' grow disk1
refused 'uses all of its disk' grow disk2
refused 'parity disk' grow P
pass "a disk cannot grow past parity"

ours swap P "$p2" > /dev/null
for i in $(seq 1 300); do ours status | grep -q '^changing' || break; sleep 0.2; done
until_status '^ *parity P .* active'
sync
ours grow disk1 | grep -q 'being made ready' || fail "disk 1 does not grow"
for i in $(seq 1 100); do ours status | grep -Eq '^growing .* [1-9][0-9.]*%, ' && break; sleep 0.05; done
# It goes on from what was recorded last: it need not be ready again at once.
kill -9 "$server"
wait "$server" 2> /dev/null || true
serve
for i in $(seq 1 150); do mountpoint -q "$mnt/disk1" && break; sleep 0.2; done
ours status | grep -q '^growing ' || fail "it does not go on after the server was killed"
[ "$(size disk1)" = "$was" ] || fail "it is larger already"
(cd "$mnt/disk1/files" && sha256sum --quiet -c "$dir/sums") || fail "files changed"
pass "it goes on after the server was killed"
head -c 20M /dev/urandom > "$mnt/disk1/files/6"
(cd "$mnt/disk1/files" && sha256sum ./6 >> "$dir/sums")
until_status '^growing .*ready to be larger'
[ "$(size disk1)" = "$was" ] || fail "it is larger already"
no_mismatch
pass "it is made ready while it is used, and nothing changes yet"

ours stop > /dev/null
for i in $(seq 1 100); do mountpoint -q "$mnt/disk1" || break; sleep 0.2; done
ours start > /dev/null
for i in $(seq 1 100); do mountpoint -q "$mnt/disk1" && [ "$(size disk1)" -gt 900 ] && break; sleep 0.2; done
[ "$(size disk1)" -gt 900 ] || fail "its filesystem has $(size disk1) MiB"
(cd "$mnt/disk1/files" && sha256sum --quiet -c "$dir/sums") || fail "files changed"
ours status | grep -q '^growing' && fail "it grows still"
# Into the new part, over what was on the disk before.
head -c 500M /dev/urandom > "$mnt/disk1/files/7"
(cd "$mnt/disk1/files" && sha256sum ./7 >> "$dir/sums")
no_mismatch
pass "it is larger after the next start, with its files, and parity agrees"

ours stop > /dev/null
for i in $(seq 1 100); do mountpoint -q "$mnt/disk1" || break; sleep 0.2; done
gens() { paritas scan "$p2" "$d1" "$d2" | grep -o ' gen [0-9]*'; }
before=$(gens)
tiny=$(disk tiny 12)
refused 'too small' add "$tiny"
refused 'too small to be parity' add "$p" --erase --parity
[ -n "$before" ] && [ "$(gens)" = "$before" ] || fail "the array was opened for a disk that was refused"
ours start > /dev/null
for i in $(seq 1 100); do mountpoint -q "$mnt/disk1" && break; sleep 0.2; done
pass "a disk that cannot be added is refused without opening the array"

printf 'label: gpt\n,64M\n,\n' | sfdisk -q "$spare"
udevadm settle
mkfs.ext4 -q "${spare}p1"
mkdir "$dir/m"
mount "${spare}p1" "$dir/m"
refused "in use: mounted" erase "$spare" --confirm "$spare"
umount "$dir/m"
refused 'pass --confirm' erase "$spare"
refused 'to confirm' erase "$spare" --confirm /dev/other
refused 'is not an unassigned disk' erase "$d1" --confirm "$d1"
refused 'is not an unassigned disk' erase "$p2" --confirm "$p2"
refused 'parity disk' erase P --confirm P
blkid -p "${spare}p1" | grep -q ext4 || fail "it was erased though that was refused"
pass "a disk in use, one of the array, and one not confirmed are not erased"

ours erase "$spare" --confirm "$spare" | grep -q 'blank now' || fail "the disk is not erased"
if blkid -p "$spare" > /dev/null; then fail "something is left on it"; fi
printf 'label: gpt\n,64M\n,\n' | sfdisk -q "$spare"
udevadm settle
if blkid -p "${spare}p1" | grep -q ext4; then fail "its old filesystem is back"; fi
ours erase "$spare" --confirm "$spare" > /dev/null
refused 'blank already' erase "$spare" --confirm "$spare"
pass "a disk that is not in the array is erased"

# The cache's disk, mounted or not, until it is the cache no more.
cache=$(disk cache 1200)
ours cache set "$cache" > /dev/null
echo keep > "$mnt/cache/held"
refused 'is not an unassigned disk' erase "$cache" --confirm "$cache"
# Those of the array and the cache are not to be had while the array is stopped,
# either; one of another array is.
other=$(disk other 300)
paritas create --without-parity --data "$other" > /dev/null
ours stop > /dev/null
for i in $(seq 1 100); do mountpoint -q "$mnt/disk1" || break; sleep 0.2; done
for d in "$cache" "$d1" "$d2" "$p2"; do
  refused 'is not an unassigned disk' erase "$d" --confirm "$d"
done
refused 'array is stopped' erase disk1 --confirm disk1
ours erase "$other" --confirm "$other" | grep -q 'blank now' || fail "another array's disk is not erased"
if paritas scan "$other" | grep -q ' array '; then fail "it is of an array still"; fi
ours start > /dev/null
for i in $(seq 1 100); do mountpoint -q "$mnt/cache" && mountpoint -q "$mnt/disk2" && break; sleep 0.2; done
[ "$(cat "$mnt/cache/held")" = keep ] || fail "the cache's file is gone"
ours cache remove --force > /dev/null
ours erase "$cache" --confirm "$cache" | grep -q 'blank now' || fail "the disk that was the cache is not erased"
pass "nor is the cache, nor a disk of the array while that is stopped"

# With no disk mounted at /boot, one labelled as the boot stick is taken for it.
if ! mountpoint -q /boot; then
  printf 'label: gpt\n,64M,U\n' | sfdisk -q "$spare"
  udevadm settle
  mkfs.vfat -n PARITAS "${spare}p1" > /dev/null
  refused 'boot stick' erase "$spare" --confirm "$spare"
  blkid -p "${spare}p1" | grep -q PARITAS || fail "the boot stick was erased"
  mkfs.vfat -n OTHER "${spare}p1" > /dev/null
  ours erase "$spare" --confirm "$spare" > /dev/null
  pass "a boot stick that is not mounted is not erased"
fi

echo keep > "$mnt/disk2/held"
sleep 60 < "$mnt/disk2/held" &
holds=$!
refused 'in use by' erase disk2 --confirm disk2
kill $holds
wait $holds 2> /dev/null || true
[ "$(cat "$mnt/disk2/held")" = keep ] || fail "it was erased though it is in use"
ours erase disk2 --confirm disk2 | grep -q 'format it anew' || fail "disk 2 is not erased"
if mountpoint -q "$mnt/disk2"; then fail "disk 2 is mounted still"; fi
ours status | grep -Eq '^ *disk 2 .*no filesystem' || fail "disk 2 has a filesystem still"
ours format disk2 --yes > /dev/null
[ "$(findmnt -no FSTYPE "$mnt/disk2")" = xfs ] || fail "disk 2 is not XFS"
[ ! -e "$mnt/disk2/held" ] || fail "its files are there"
(cd "$mnt/disk1/files" && sha256sum --quiet -c "$dir/sums") || fail "disk 1's files changed"
no_mismatch
pass "a data disk's filesystem is erased and made anew, and parity agrees"
