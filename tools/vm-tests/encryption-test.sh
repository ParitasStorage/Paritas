#!/bin/bash
# Encrypted disks of an array: the passphrase chosen, disks formatted, locked at
# a stop and opened with the passphrase or the recovery key; a server that is
# killed, a disk that is lost and rebuilt, a header that is destroyed, and a disk
# written to in another computer. On loop devices in /dev/shm (or in $CRYPT_DIR),
# with a socket and folders of its own; writes to no other disk. Run as root,
# with nothing else served.
set -e
dir=${CRYPT_DIR:-/dev/shm}/paritas-crypt-test
mnt=/mnt/paritas-crypt-test
export LC_ALL=C PARITAS_TEST_ALONE=1
pass='correct horse battery staple'
# In each file: found nowhere but in what is opened.
marker='these words are never on a disk as they are'

ours() { paritas --socket "$dir/run/control.sock" "$@"; }
detach() { for f in "$dir"/*.img; do [ -f "$f" ] && losetup -j "$f" | cut -d: -f1 | xargs -r -n1 losetup -d; done; true; }
opened() { find /dev/mapper -name 'paritas-disk*' | wc -l; }
fast() { find /dev/mapper -name 'paritas-fast-*' | wc -l; }
cleanup() {
  ours stop --exit > /dev/null 2>&1 || true
  for i in $(seq 1 100); do [ -n "$server" ] && kill -0 "$server" 2> /dev/null || break; sleep 0.2; done
  awk -v at="$mnt/" 'index($2, at) == 1 { print $2 }' /proc/mounts | tac | while read -r at; do umount -l "$(printf %b "$at")" 2> /dev/null || true; done
  for m in paritas-disk1 paritas-disk2 elsewhere-test $(find /dev/mapper -name 'paritas-fast-*' -printf '%f '); do [ -e "/dev/mapper/$m" ] && cryptsetup close "$m" 2> /dev/null; done
  detach
  rm -rf "$dir"
  find /mnt/paritas-crypt-test -xdev -depth -type d -empty -delete 2> /dev/null || true
}
server=
trap cleanup EXIT

declare -A dev
disk() { # name size_mb: a loop device on a new file
  [ -z "$2" ] || truncate -s "$2M" "$dir/$1.img"
  dev[$1]=$(losetup -P -f --show "$dir/$1.img")
}
fail() { echo "FAIL: $1"; ours status || true; ours encryption || true; tail -40 "$dir/log"; exit 1; }
pass() { echo "PASS: $1"; }
refused() { # what it says, the command
  local says=$1; shift
  if "$@" > "$dir/out" 2>&1; then fail "it was not refused: $*"; fi
  grep -q "$says" "$dir/out" || fail "refused, but: $(cat "$dir/out")"
}
unlock() { echo "$1" | ours unlock --stdin; }
serve() { # the disks that are there
  paritas --socket "$dir/run/control.sock" serve --array "$a" --health-interval 0 --mount-root "$mnt" \
    --shares-file "$dir/config/shares.json" --smb-conf "$dir/smb.conf" --exports "$dir/exports" \
    --notify-file "$dir/notify.json" --state-dir "$dir/state" "$@" >> "$dir/log" 2>&1 &
  server=$!
  for i in $(seq 1 300); do
    ours encryption > "$dir/out" 2>&1 && ! ours status | grep -q "being looked at" && return 0
    sleep 0.2
  done
  fail "the server does not serve"
}
mounted() { for i in $(seq 1 400); do mountpoint -q "$mnt/user/films" && return 0; sleep 0.2; done; fail "the shares are not there: $1"; }
all() { serve "${dev[p]}" "${dev[d]}" "${dev[e]}"; }
stopped() { ours stop --exit > "$dir/out" 2>&1 || fail "it does not stop: $(cat "$dir/out")"; wait "$server"; server=; }
killed() { kill -9 "$server"; wait "$server" 2> /dev/null || true; server=; }
files() { for i in $(seq 1 "$1"); do { echo "$marker"; head -c $((RANDOM * 60 + 100000)) /dev/urandom; } > "$mnt/user/films/$2$i"; done; sync -f "$mnt/user/films"; }
sums() { (cd "$mnt/user" && find films -type f -print0 | sort -z | xargs -0 sha256sum) > "$dir/sums"; }
right() { (cd "$mnt/user" && sha256sum --quiet -c "$dir/sums") || fail "files changed: $1"; }
checked() { # no place where parity is wrong; not with CRYPT_QUICK, as each takes a minute
  [ -z "$CRYPT_QUICK" ] || return 0
  # After a rebuild, or a check that was begun by itself.
  for i in $(seq 1 600); do ours check > "$dir/out" 2>&1 && break; sleep 0.3; done
  grep -q "parity check started" "$dir/out" || fail "no parity check $1: $(cat "$dir/out")"
  for i in $(seq 1 600); do ours status | grep "^check" > "$dir/out" || true; grep -q "last finished" "$dir/out" && break; sleep 0.3; done
  grep -q "last finished .* 0 mismatched" "$dir/out" || fail "parity is wrong $1: $(cat "$dir/out")"
}

cleanup; mkdir -p "$dir/run" "$dir/state" "$dir/config" "$mnt"; chmod 700 "$dir/run"; : > "$dir/log"
disk p 700; disk d 600; disk e 600
a=$(paritas create --parity "${dev[p]}" --data "${dev[d]}" --data "${dev[e]}" --region-size 8M | sed -n 's/^created array //p')
all
ours encryption | grep -q "nothing is encrypted" || fail "it does not say that nothing is"
refused "not set up yet" ours format disk1 --encrypt --yes
refused "nothing is encrypted" sh -c "echo x | paritas --socket $dir/run/control.sock unlock --stdin"
refused "too short" sh -c "echo short | paritas --socket $dir/run/control.sock encryption setup --stdin"
# The key is typed in as it was shown; wrong first.
setup() { # an awk program that says what is typed in for the key
  mkfifo "$dir/in"
  ( exec 3> "$dir/in"; echo "$pass" >&3
    for i in $(seq 1 100); do key=$(sed -nE 's/^ {4}([0-9A-Z]{4}(-[0-9A-Z]{4}){6})$/\1/p' "$dir/out"); [ -n "$key" ] && break; sleep 0.1; done
    echo "$key" > "$dir/key"; echo "$key" | awk "$1" >&3 ) &
  ours encryption setup --stdin < "$dir/in" > "$dir/out" 2>&1; local r=$?; wait $!; rm "$dir/in"; return $r
}
setup '{ print "0000-0000-0000-0000-0000-0000-0000" }' && fail "a wrong recovery key is taken"
[ -e "$dir/config/encryption/recovery.luks" ] && fail "it is set up all the same"
setup '{ print }' || fail "it is not set up: $(cat "$dir/out")"
key=$(cat "$dir/key")
refused "has a passphrase already" sh -c "echo '$pass two' | paritas --socket $dir/run/control.sock encryption setup --stdin"
pass "a passphrase is chosen, with a recovery key that has to be typed in"

ours format disk1 --encrypt --yes > "$dir/out" || fail "not formatted: $(cat "$dir/out")"
grep -q "xfs, encrypted" "$dir/out" || fail "it does not say that it is encrypted: $(cat "$dir/out")"
# The other one of the array is encrypted without being asked.
ours format disk2 --filesystem btrfs --yes | grep -q "btrfs, encrypted" || fail "the second disk is in the clear"
[ -s "$dir/config/encryption/disk1.luks" ] && [ -s "$dir/config/encryption/disk2.luks" ] || fail "no copies of the headers"
[ "$(opened)" = 2 ] || fail "$(opened) are open"
ours share set films --allocation fill-evenly > /dev/null 2>&1 || ours share set films > /dev/null
mounted "after formatting"; files 12 f; sums
echo "$marker" > "$mnt/disk2/two"; sync -f "$mnt/disk2"; checked "at first"
stopped
[ "$(opened)" = 0 ] || fail "it is open after a stop"
for f in p d e; do grep -qaF "$marker" "$dir/$f.img" && fail "what is in a file can be read on ${f}"; done
grep -rqaF -e "$pass" -e "$key" "$dir/log" "$dir/config" "$dir/state" "$dir"/*.img && fail "the passphrase or the key is written somewhere"
pass "disks are encrypted, and locked at a stop"

all
ours encryption | grep -q "waits for its passphrase" || fail "it does not wait"
[ "$(opened)" = 0 ] && ! mountpoint -q "$mnt/disk1" || fail "something is mounted while it waits"
ours status | grep -q "locked" || fail "the status does not say so"
refused "encrypted and locked" ours format disk1 --yes --erase
refused "neither" sh -c "echo 'not the one it is' | paritas --socket $dir/run/control.sock unlock --stdin"
ours check | grep -q "parity check started" || fail "no check while it is locked"
stopped; all
unlock "$pass" > "$dir/out" || fail "it does not open: $(cat "$dir/out")"
mounted "after the passphrase"; right "after it was locked"
grep -q "written to while" "$dir/log" && fail "a disk is said to be written to elsewhere"
stopped; all; unlock "$(echo "$key" | tr -d - | tr A-Z a-z)" > /dev/null || fail "the recovery key does not open it"
mounted "after the recovery key"; right "opened with the recovery key"
pass "everything waits for the passphrase, and the recovery key does as well"

# A server that is killed leaves them open: the next one goes on.
killed; [ "$(opened)" = 2 ] || fail "$(opened) are open after the server was killed"
all; mounted "after the server was killed"; right "after the server was killed"
ours encryption | grep -q "waits" && fail "it waits although the disks are open"
files 4 k; sums; checked "after the server was killed"
stopped; [ "$(opened)" = 0 ] || fail "what the killed server left is open after a stop"
pass "a server that is killed goes on without the passphrase"

# A disk that is gone is opened from parity, and rebuilt as it was.
losetup -d "${dev[d]}"; serve "${dev[p]}" "${dev[e]}"; unlock "$pass" > /dev/null || fail "it does not open without a disk"
mounted "without a disk"; right "without a disk"; files 3 g; sums
disk n 600; ours replace disk1 "${dev[n]}" > /dev/null || fail "it is not replaced"
for i in $(seq 1 300); do ours status | grep -qiE "rebuilding|emulated" || break; sleep 0.5; done
right "after a rebuild"; stopped
serve "${dev[p]}" "${dev[n]}" "${dev[e]}"; unlock "$pass" > /dev/null; mounted "after a rebuild"; right "from the new disk"; checked "after a rebuild"
pass "a lost disk is rebuilt without being opened"

# Its header is destroyed, parity too: the copy on the boot drive brings it back.
stopped; serve "${dev[p]}" "${dev[n]}" "${dev[e]}"
dd if=/dev/zero of=/dev/ublkb0 bs=1M count=3 conv=fsync status=none
unlock "$pass" > "$dir/out" || fail "the other disk does not open: $(cat "$dir/out")"
mountpoint -q "$mnt/disk1" && fail "a disk without a header is mounted"
refused "neither" sh -c "echo 'not the one it is' | paritas --socket $dir/run/control.sock encryption restore-header disk1 --stdin"
echo "$pass" | ours encryption restore-header disk1 --stdin > "$dir/out" || fail "its header does not come back: $(cat "$dir/out")"
mounted "after its header was lost"; right "after its header was lost"; checked "after its header was lost"
pass "a header that is destroyed is brought back"

# Another passphrase, then another recovery key: the old ones open nothing.
new='five other words for it'
two() { printf '%s\n%s\n' "$1" "$2"; }
refused "neither" sh -c "printf 'not the one it is\n$new\n' | paritas --socket $dir/run/control.sock encryption change-passphrase --stdin"
refused "too short" sh -c "printf '$pass\nshort\n' | paritas --socket $dir/run/control.sock encryption change-passphrase --stdin"
two "$pass" "$new" | ours encryption change-passphrase --stdin > "$dir/out" || fail "the passphrase is not changed: $(cat "$dir/out")"
right "after the passphrase was changed"; stopped; serve "${dev[p]}" "${dev[n]}" "${dev[e]}"
refused "neither" sh -c "echo '$pass' | paritas --socket $dir/run/control.sock unlock --stdin"
unlock "$new" > /dev/null || fail "the new passphrase does not open it"; mounted "with the new passphrase"; right "with the new passphrase"
# Killed while it is changed: whichever was reached, the new one opens all of them.
third='words of a third kind here'
( two "$new" "$third" | ours encryption change-passphrase --stdin > /dev/null 2>&1 ) & sleep 9; killed; wait
all_open() { [ "$(opened)" = 2 ]; }
serve "${dev[p]}" "${dev[n]}" "${dev[e]}"; mounted "after it was killed while the passphrase was changed"; stopped
serve "${dev[p]}" "${dev[n]}" "${dev[e]}"; now=$third; unlock "$third" > /dev/null 2>&1 || { now=$new; unlock "$new" > /dev/null || fail "neither passphrase opens it after it was cut short"; }
mounted "after the change was cut short"; all_open || fail "only $(opened) are open after the change was cut short"; right "after the change was cut short"
echo "the passphrase in use after it was cut short: $([ "$now" = "$third" ] && echo the new one || echo the old one)"
if [ "$now" = "$new" ]; then two "$new" "$third" | ours encryption change-passphrase --stdin > /dev/null; fi
for d in /dev/ublkb0 /dev/ublkb1; do
  for old in "$pass" "$new"; do printf %s "$old" | cryptsetup open --test-passphrase --key-file - $d 2> /dev/null && fail "an old passphrase still opens $d"; done
  printf %s "$third" | cryptsetup open --test-passphrase --key-file - $d || fail "the passphrase does not open $d"
done
pass=$third
: > "$dir/out"; mkfifo "$dir/in"
( exec 3> "$dir/in"; echo "$pass" >&3
  for i in $(seq 1 200); do k=$(sed -nE 's/^ {4}([0-9A-Z]{4}(-[0-9A-Z]{4}){6})$/\1/p' "$dir/out"); [ -n "$k" ] && break; sleep 0.1; done
  echo "$k" > "$dir/key"; echo "$k" >&3 ) &
ours encryption renew-key --stdin < "$dir/in" > "$dir/out" 2>&1 || fail "no other recovery key: $(cat "$dir/out")"
wait $!; rm "$dir/in"; old=$key; key=$(cat "$dir/key")
stopped; serve "${dev[p]}" "${dev[n]}" "${dev[e]}"
refused "neither" sh -c "echo '$old' | paritas --socket $dir/run/control.sock unlock --stdin"
unlock "$key" > /dev/null || fail "the new recovery key does not open it"; mounted "with the new recovery key"; right "with the new recovery key"
stopped; serve "${dev[p]}" "${dev[n]}" "${dev[e]}"; unlock "$pass" > /dev/null; mounted "at the end of the changes"
pass "the passphrase and the recovery key are changed, also when that is cut short"

# With a key on the boot drive it starts by itself; without it, it waits again.
refused "neither" sh -c "echo 'not the one it is' | paritas --socket $dir/run/control.sock encryption start-alone on --stdin"
echo "$pass" | ours encryption start-alone on --stdin > "$dir/out" || fail "no key is kept: $(cat "$dir/out")"
stopped; serve "${dev[p]}" "${dev[n]}" "${dev[e]}"; mounted "started by itself"; right "started by itself"; all_open || fail "$(opened) are open after it started by itself"
two "$pass" "words that come and go" | ours encryption change-passphrase --stdin > /dev/null || fail "not changed beside a key on the drive"; pass='words that come and go'
stopped; serve "${dev[p]}" "${dev[n]}" "${dev[e]}"; mounted "by itself, after the passphrase was changed"
tar -cf "$dir/before.tar" -C "$dir/config" encryption
echo "$pass" | ours encryption start-alone off --stdin > /dev/null || fail "the key stays"
[ -e "$dir/config/encryption/start.key" ] && fail "the key is on the drive still"
cp "$dir/config/encryption/recovery.luks" "$dir/now.luks"; tar -xf "$dir/before.tar" -C "$dir" encryption/start.key
cryptsetup open --test-passphrase --key-file "$dir/encryption/start.key" "$dir/now.luks" 2> /dev/null && fail "a key that was removed still opens it"
stopped; serve "${dev[p]}" "${dev[n]}" "${dev[e]}"; until_waits() { ours encryption | grep -q "waits for its passphrase"; }; until_waits || fail "it does not wait again"
unlock "$pass" > /dev/null; mounted "after the key was removed"; right "after the key was removed"
pass "with a key on the boot drive it starts by itself, and without it waits again"

# A file that is damaged on its disk, under the encryption, is made anew from parity.
{ echo "$marker"; head -c 3000000 /dev/urandom; } > "$mnt/disk1/films/silent"; sync -f "$mnt/disk1"; sums; sleep 125 # one that was just written waits for the next time
summed() { ours checksums start > /dev/null 2>&1 || true; for i in $(seq 1 600); do ours checksums show > "$dir/out" 2>&1; grep -qE "$1" "$dir/out" && return 0; sleep 0.3; done; fail "the checksums never said $1: $(cat "$dir/out")"; }
summed "^last .* 0 damaged"
at=$(filefrag -v -b4096 "$mnt/disk1/films/silent" | awk '$1 == "0:" { sub(/\.\..*/, "", $4); print $4; exit }')
[ "$at" -gt 0 ] || fail "where the file lies is not known: $(filefrag -v "$mnt/disk1/films/silent")"
stopped; part=${dev[n]}p2; [ -b "$part" ] || part=${dev[n]}p1
start=$(( $(cat /sys/class/block/"$(basename "$part")"/start) * 512 + 3145728 + at * 4096 ))
head -c 4096 /dev/urandom | dd of="${dev[n]}" bs=4096 seek=$((start / 4096)) conv=notrunc,fsync status=none
echo 3 > /proc/sys/vm/drop_caches; serve "${dev[p]}" "${dev[n]}" "${dev[e]}"; unlock "$pass" > /dev/null; mounted "with a damaged file"
(cd "$mnt/user" && sha256sum --quiet -c "$dir/sums") > /dev/null 2>&1 && fail "the file is not damaged"
summed "^damaged: "
ours checksums mend "$mnt/disk1/films/silent" > "$dir/out" 2>&1 || fail "it is not mended: $(cat "$dir/out")"
for i in $(seq 1 200); do ours checksums show | grep -q "^damaged: " || break; sleep 0.3; done
echo 3 > /proc/sys/vm/drop_caches; right "after a file was made anew from parity"
grep -q "it was repaired from parity (4.0 KiB were wrong)" "$dir/log" || fail "nobody is told that it was repaired"
pass "a file that is damaged under the encryption is repaired from parity"

# Its filesystem is checked, and erased with its keys.
ours fsck disk1 > "$dir/out" 2>&1 || fail "it is not checked: $(cat "$dir/out")"
mountpoint -q "$mnt/disk1" || fail "not mounted after the check"; right "after the check"
# As in any Linux: written to there, parity does not follow, which is noticed.
stopped; part=${dev[n]}p2; [ -b "$part" ] || part=${dev[n]}p1
printf %s "$pass" | cryptsetup open --key-file - "$part" elsewhere-test || fail "another Linux does not open it"
mkdir -p "$dir/there"; mount /dev/mapper/elsewhere-test "$dir/there"; echo new > "$dir/there/films/from-elsewhere"
umount "$dir/there"; cryptsetup close elsewhere-test
serve "${dev[p]}" "${dev[n]}" "${dev[e]}"; unlock "$pass" > /dev/null; mounted "after another computer had it"
[ "$(cat "$mnt/user/films/from-elsewhere")" = new ] || fail "what was written elsewhere is not there"
grep -q "was written to while the array was stopped\|were written to while" "$dir/log" "$dir/notify.json" "$dir/state"/* 2> /dev/null || grep -rq "was written \(.*\)to elsewhere" "$dir/log" || fail "nobody is told that it was written to elsewhere"
for i in $(seq 1 300); do ours status | grep -qi "parity check.*running\|checking" || break; sleep 0.5; done
checked "after another computer had it"
pass "a disk is checked, and read and written in another Linux"

# The cache and a pool: encrypted as well, and not taken for free disks while locked.
start() { serve "${dev[p]}" "${dev[n]}" "${dev[e]}"; }
for i in c1 c2 f1 f2 f3 f4; do disk $i 1400; done
ours cache set "${dev[c1]}" --mirror "${dev[c2]}" > "$dir/out" || fail "no cache: $(cat "$dir/out")"
[ "$(fast)" = 2 ] || fail "the cache beside an encrypted array is in the clear"
ours pool create Fast "${dev[f1]}" "${dev[f2]}" --encrypt > "$dir/out" || fail "no pool: $(cat "$dir/out")"
[ "$(fast)" = 4 ] || fail "$(fast) fast disks are open, not 4"
ours share set films --cache yes > /dev/null; ours share set vms --pool Fast > /dev/null
all_sums() { (cd "$mnt/user" && find films vms -type f -print0 | sort -z | xargs -0 sha256sum) > "$dir/sums"; }
in_vms() { for i in $(seq 1 "$1"); do { echo "$marker"; head -c 300000 /dev/urandom; } > "$mnt/user/vms/$2$i"; done; sync -f "$mnt/user/vms"; }
files 5 c; in_vms 6 v; all_sums
[ -e "$mnt/cache/films/c1" ] && [ -e "$mnt/pools/Fast/vms/v1" ] || fail "the files are not on the cache and the pool"
stopped; [ "$(fast)" = 0 ] || fail "$(fast) fast disks are open after a stop"
for f in c1 c2 f1 f2; do grep -qaF "$marker" "$dir/$f.img" && fail "what is in a file can be read on $f"; done
start
for f in c1 c2 f1 f2; do ours disks 2> /dev/null | grep -q "${dev[$f]} " && fail "$f is taken for a free disk while it is locked"; done
refused "not an unassigned\|cache\|pool" ours erase "${dev[f1]}" --confirm "${dev[f1]}"
ours encryption | grep -q "Fast 1: locked" || fail "the pool's disks are not listed: $(ours encryption)"
unlock "$pass" > /dev/null || fail "it does not open"; mounted "with a cache"; right "on the cache and in the pool"
[ "$(fast)" = 4 ] || fail "$(fast) fast disks are open after the passphrase"
ours disks 2> /dev/null | grep "/dev/dm-\|/dev/mapper" && fail "what is opened is taken for a disk"
killed; start; mounted "after a kill, with a cache"; right "after a kill, with a cache"
pass "the cache and a pool are encrypted, and wait for the passphrase"

until_pool() { for i in $(seq 1 600); do ours pool 2> /dev/null | grep -qE "$1" && return 0; sleep 0.2; done; fail "the pool never said: $1"; }
whole() { for i in $(seq 1 900); do ours pool > "$dir/out" 2>&1; grep -q "may fail without loss" "$dir/out" && ! grep -qE "^  (copying|spreading|putting|checking)|does not have|gone" "$dir/out" && ! grep -qE '"jobs"|"stale"|"uneven"' "$dir/config/pools.json" && return 0; sleep 0.2; done; fail "the pool is still being worked on: $(cat "$dir/out")"; }
# One that was away is filled again, through its own keys.
stopped; losetup -d "${dev[f2]}"; start; unlock "$pass" > /dev/null; mounted "without a disk of the pool"; right "without a disk of the pool"
in_vms 3 w; all_sums; stopped; disk f2; start; unlock "$pass" > /dev/null; whole; right "with the disk that was away"
# A disk more, one in the place of another, and one taken out.
ours pool add Fast "${dev[f3]}" > /dev/null || fail "no disk more"; whole; [ "$(fast)" = 5 ] || fail "the new disk of the pool is in the clear"
ours pool replace Fast 1 "${dev[f4]}" > "$dir/out" || fail "not replaced: $(cat "$dir/out")"; whole
for i in $(seq 1 100); do [ "$(fast)" = 5 ] && break; sleep 0.2; done; [ "$(fast)" = 5 ] || fail "the old disk is still open: $(fast)"
ours pool take-out Fast 2 > "$dir/out" || fail "not taken out: $(cat "$dir/out")"; whole
for i in $(seq 1 100); do [ "$(fast)" = 4 ] && break; sleep 0.2; done; [ "$(fast)" = 4 ] || fail "what was taken out is still open: $(fast)"
right "after its disks changed"; for f in f1 f2 f3 f4; do sync; grep -qaF "$marker" "$dir/$f.img" && fail "what is in a file can be read on $f"; done
pass "disks of an encrypted pool come, go and are filled again"

# The passphrase is changed on them too.
two "$pass" "$new" | ours encryption change-passphrase --stdin > "$dir/out" || fail "not changed: $(cat "$dir/out")"; grep -q "but for" "$dir/out" && fail "$(cat "$dir/out")"
stopped; start; refused "neither" sh -c "echo '$pass' | paritas --socket $dir/run/control.sock unlock --stdin"
pass=$new; unlock "$pass" > /dev/null; mounted "after the change, with a pool"; right "after the change, with a pool"; [ "$(fast)" = 4 ] || fail "$(fast) fast disks open with the new passphrase"
ours cache mover start > /dev/null; for i in $(seq 1 300); do ours cache show | grep -q "last run just now: 5 file(s) moved" && break; sleep 0.2; done; right "after the mover"
ours share set films --cache no > /dev/null; ours cache remove > "$dir/out" || fail "the cache stays: $(cat "$dir/out")"; [ "$(fast)" = 2 ] || fail "the cache's disks stay open: $(fast)"
right "without the cache"; rm -r "$mnt/user/vms/"*; ours share remove vms --delete-files --yes > "$dir/out" 2>&1 || ours share remove vms > "$dir/out" 2>&1 || fail "the share stays: $(cat "$dir/out")"
ours pool delete Fast --confirm Fast > "$dir/out" || fail "the pool stays: $(cat "$dir/out")"; [ "$(fast)" = 0 ] || fail "a deleted pool is open"
for f in f3 f4; do head -c 4194304 "$dir/$f.img" | tr -d '\0' | head -c 1 | grep -q . && fail "the keys are still on $f"; done
sums; pass "the cache and the pool go, with their keys"

# A disk whose header is not there at all is not taken for an empty one.
stopped; start; dd if=/dev/zero of=/dev/ublkb0 bs=1M count=3 conv=fsync status=none
unlock "$pass" > /dev/null
ours encryption | grep -q "disk 1: it was encrypted, and its header is damaged" || fail "nobody is told: $(ours encryption)"
refused "encrypted and locked" ours format disk1 --yes --erase
echo "$pass" | ours encryption restore-header disk1 --stdin > /dev/null || fail "its header does not come back"
mounted "after the header came back"; right "after the header came back"
pass "a disk without its header is not offered for formatting"

ours erase disk1 --confirm disk1 > "$dir/out" 2>&1 || fail "not erased: $(cat "$dir/out")"
[ -e "$dir/config/encryption/disk1.luks" ] && fail "the keys of an erased disk are kept"
head -c 3145728 /dev/ublkb0 | tr -d '\0' | head -c 1 | grep -q . && fail "the keys are still on the erased disk"
ours format disk1 --yes | grep -q "xfs, encrypted" || fail "it is not encrypted when it is formatted anew"
checked "after it was erased"; stopped; [ "$(opened)" = 0 ] || fail "open at the end"
pass "an erased disk has no keys left"
echo "ALL DONE"
