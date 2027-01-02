#!/bin/bash
# An array that has files is encrypted, one disk after the other: with the array
# stopped and the server killed at every step, a file that is in use, one in no
# share, and a share that may not use every disk. On loop devices in /dev/shm
# (or in $CRYPT_DIR), with a socket and folders of its own; writes to no other
# disk. Run as root, with nothing else served.
set -e
dir=${CRYPT_DIR:-/dev/shm}/paritas-convert-test
mnt=/mnt/paritas-convert-test
export LC_ALL=C PARITAS_TEST_ALONE=1
pass='correct horse battery staple'
marker='these words are never on a disk as they are'

ours() { paritas --socket "$dir/run/control.sock" "$@"; }
detach() { for f in "$dir"/*.img; do [ -f "$f" ] && losetup -j "$f" | cut -d: -f1 | xargs -r -n1 losetup -d; done; true; }
cleanup() {
  [ -z "$holder" ] || kill "$holder" 2> /dev/null || true
  ours stop --exit > /dev/null 2>&1 || true
  for i in $(seq 1 100); do [ -n "$server" ] && kill -0 "$server" 2> /dev/null || break; sleep 0.2; done
  [ -z "$server" ] || kill -9 "$server" 2> /dev/null || true
  awk -v at="$mnt/" 'index($2, at) == 1 { print $2 }' /proc/mounts | tac | while read -r at; do umount -l "$(printf %b "$at")" 2> /dev/null || true; done
  for m in $(find /dev/mapper -name 'paritas-disk*' -printf '%f '); do cryptsetup close "$m" 2> /dev/null || true; done
  detach
  rm -rf "$dir"
  find /mnt/paritas-convert-test -xdev -depth -type d -empty -delete 2> /dev/null || true
}
server=; holder=
trap cleanup EXIT

declare -A dev
disk() { truncate -s "$2M" "$dir/$1.img"; dev[$1]=$(losetup -P -f --show "$dir/$1.img"); }
fail() { echo "FAIL: $1"; ours status || true; ours encryption || true; ours empty show 2> /dev/null || true; tail -40 "$dir/log"; exit 1; }
pass() { echo "PASS: $1"; }
refused() {
  local says=$1; shift
  if "$@" > "$dir/out" 2>&1; then fail "it was not refused: $*"; fi
  grep -q "$says" "$dir/out" || fail "refused, but: $(cat "$dir/out")"
}
serve() {
  paritas --socket "$dir/run/control.sock" serve --array "$a" --health-interval 0 --mount-root "$mnt" \
    --shares-file "$dir/config/shares.json" --smb-conf "$dir/smb.conf" --exports "$dir/exports" \
    --notify-file "$dir/notify.json" --state-dir "$dir/state" "${dev[p]}" "${dev[a]}" "${dev[b]}" "${dev[c]}" >> "$dir/log" 2>&1 &
  server=$!
  for i in $(seq 1 300); do ours encryption > "$dir/out" 2>&1 && ! ours status | grep -q "being looked at" && return 0; sleep 0.2; done
  fail "the server does not serve"
}
mounted() { for i in $(seq 1 400); do mountpoint -q "$mnt/user/films" && return 0; sleep 0.2; done; fail "the shares are not there: $1"; }
stopped() { ours stop --exit > "$dir/out" 2>&1 || fail "it does not stop: $(cat "$dir/out")"; wait "$server"; server=; }
killed() { kill -9 "$server"; wait "$server" 2> /dev/null || true; server=; }
unlock() { echo "$pass" | ours unlock --stdin > "$dir/out" 2>&1 || grep -q "nothing is encrypted" "$dir/out" || fail "it does not open: $(cat "$dir/out")"; }
sums() { (cd "$mnt/user" && find films only -type f ! -name held -print0 | sort -z | xargs -0 sha256sum) > "$dir/sums"; }
right() { (cd "$mnt/user" && sha256sum --quiet -c "$dir/sums") || fail "files changed: $1"; }
until_says() { for i in $(seq 1 "${2:-1500}"); do ours encryption > "$dir/out" 2>&1; grep -qE "$1" "$dir/out" && return 0; sleep 0.1; done; fail "it never said: $1"; }
step() { sed -n 's/.*"step": *"\([a-z]*\)".*/\1/p' "$dir/config/encryption/converting.json" 2> /dev/null || true; }
until_step() { for i in $(seq 1 3000); do [ "$(step)" = "$1" ] && return 0; sleep 0.03; done; fail "it never came to: $1"; }
sealed() { ours encryption | grep -cE '^  disk [0-9]+: open'; }

cleanup; mkdir -p "$dir/run" "$dir/state" "$dir/config" "$mnt"; chmod 700 "$dir/run"; : > "$dir/log"
disk p 900; disk a 800; disk b 800; disk c 800
a=$(paritas create --parity "${dev[p]}" --data "${dev[a]}" --data "${dev[b]}" --data "${dev[c]}" --region-size 8M | sed -n 's/^created array //p')
serve
for d in 1 2 3; do ours format disk$d --yes > /dev/null || fail "disk $d"; done
ours share set films --allocation fill-evenly > /dev/null 2>&1 || ours share set films > /dev/null
ours share set only --disks 2,3 > /dev/null; mounted "at first"
many() { for i in $(seq 1 "$2"); do mkdir -p "$mnt/disk$1/films/$1/$i"; { echo "$marker"; head -c 9000000 /dev/urandom; } > "$mnt/disk$1/films/$1/$i/f"; done; }
many 1 18; many 2 10; many 3 14
mkdir -p "$mnt/disk2/only"; { echo "$marker"; head -c 5000000 /dev/urandom; } > "$mnt/disk2/only/x"; sync; sums
refused "not set up yet" ours encryption convert --yes
key=; mkfifo "$dir/in"
( exec 3> "$dir/in"; echo "$pass" >&3
  for i in $(seq 1 100); do key=$(sed -nE 's/^ {4}([0-9A-Z]{4}(-[0-9A-Z]{4}){6})$/\1/p' "$dir/setup"); [ -n "$key" ] && break; sleep 0.1; done; echo "$key" >&3 ) &
ours encryption setup --stdin < "$dir/in" > "$dir/setup" 2>&1 || fail "no passphrase: $(cat "$dir/setup")"

# What is in no share, or in use, is not lost: it waits to be told what to do.
echo "$marker" > "$mnt/disk2/loose"; sync
ours encryption convert --yes > "$dir/out" || fail "it is not begun: $(cat "$dir/out")"
refused "being encrypted already" ours encryption convert --yes
refused "moves files itself" ours empty stop
until_says "disk 2 still has files: loose"
[ "$(cat "$mnt/disk2/loose")" = "$marker" ] && right "after a file in no share was found" || fail "the file in no share is gone"
ours encryption end-convert > /dev/null || fail "it does not end"; right "after it was ended"; [ "$(sealed)" = 0 ] || fail "a disk is encrypted"
touch "$mnt/user/films/new"; rm "$mnt/user/films/new" "$mnt/disk2/loose"
pass "a file in no share keeps its disk from being encrypted"

mkdir -p "$mnt/disk2/films/2/1"; exec 4>> "$mnt/disk2/films/2/1/held"; echo "$marker" >&4
ours encryption convert --yes > /dev/null
until_says "encrypting disk 2: waiting: files in use are tried again"
[ "$(step)" = emptying ] && [ -e "$mnt/disk2/films/2/1/held" ] || fail "a disk with a file in use is taken for empty"
# The server is killed, and the array stopped, at each step.
exec 4>&-
pass "a file in use is waited for"
until_step overwriting
killed; serve; mounted "killed while a disk was overwritten"; right "killed while a disk was overwritten"
until_says "encrypting disk 2: waiting: the passphrase has to be given"
unlock; until_step overwriting; sleep 3; stopped
grep -q '"at": *[1-9]' "$dir/config/encryption/converting.json" || [ "$(step)" = formatting ] || fail "how far it was is not kept: $(cat "$dir/config/encryption/converting.json")"
serve; unlock; mounted "stopped while a disk was overwritten"; right "stopped while a disk was overwritten"
for i in $(seq 1 3000); do [ "$(sealed)" -ge 1 ] && [ "$(step)" = emptying ] && break; sleep 0.1; done; [ "$(sealed)" -ge 1 ] || fail "disk 2 was not encrypted"
mountpoint -q "$mnt/disk2" || fail "disk 2 is not in use again"; right "with one disk encrypted"
sleep 1; killed; serve; mounted "killed while files are moved"; right "killed while files are moved"; unlock
until_step encrypting; killed; serve; mounted "killed as a disk gets its keys"; right "killed as a disk gets its keys"; unlock
until_step formatting; killed; serve; mounted "killed as a disk gets its filesystem"; right "killed as a disk gets its filesystem"; unlock
pass "it goes on after the server was killed, or stopped, at each step"

for i in $(seq 1 6000); do ours encryption | grep -q "^encrypting" || break; ours encryption | grep -q "does not go on" && fail "it does not go on"; sleep 0.1; done
[ "$(sealed)" = 3 ] && ! [ -e "$dir/config/encryption/converting.json" ] || fail "not all of it is encrypted"
grep -q "The array is encrypted" "$dir/log" || fail "nobody is told"
for d in 1 2 3; do mountpoint -q "$mnt/disk$d" || fail "disk $d is not in use"; done
right "at the end"; [ "$(cat "$mnt/user/films/2/1/held")" = "$marker" ] || fail "the file that was in use is not right"
[ -z "$(find "$mnt/disk1/only" -type f 2> /dev/null)" ] || fail "a share's file is on a disk it may not use"
ours share doubles | grep -qiE "no file|none" || fail "files are on two disks: $(ours share doubles)"
stopped
for f in p a b c; do grep -qaF "$marker" "$dir/$f.img" && fail "what was in a file can still be read on $f"; done
serve; until_says "waits for its passphrase"; unlock; mounted "after a restart"; right "after a restart"
for i in $(seq 1 600); do ours check > "$dir/out" 2>&1 && break; sleep 0.3; done
for i in $(seq 1 900); do ours status | grep "^check" > "$dir/out" || true; grep -q "last finished" "$dir/out" && break; sleep 0.3; done
grep -q "last finished .* 0 mismatched" "$dir/out" || fail "parity is wrong: $(cat "$dir/out")"
stopped; pass "every disk is encrypted, every file is right, and nothing old is left on the disks"
echo "ALL DONE"
