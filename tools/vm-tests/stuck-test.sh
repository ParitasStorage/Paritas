#!/bin/bash
# A server that is killed while it writes to a disk that it serves itself: its
# thread waits for an answer that only it could give. Files are
# moved by a process of its own for that reason: the server is gone at once, and
# the next one takes the disks over.
#
# As root, with `paritas` in the PATH and nothing else served:
#   STUCK_DIR=/somewhere bash tools/vm-tests/stuck-test.sh [TIMES]
set -euo pipefail
dir=${STUCK_DIR:-/var/tmp}/paritas-stuck-test; mnt=${STUCK_MNT:-/mnt/paritas-stuck-test}; times=${1:-10}
fail() { echo "FAIL: $*"; tail -20 "$dir/log" || true; exit 1; }
ours() { paritas --socket "$dir/run/control.sock" "$@"; }
server=
cleanup() {
  ours stop --exit > /dev/null 2>&1 || true
  for i in $(seq 1 50); do [ -n "$server" ] && kill -0 "$server" 2> /dev/null || break; sleep 0.2; done
  for f in "$dir"/*.img; do losetup -j "$f" | cut -d: -f1 | xargs -r -n1 losetup -d; done
  rm -rf "$dir"
}
trap cleanup EXIT
umask 022; rm -rf "$dir"; mkdir -p "$dir/run"
disk() { truncate -s "$2M" "$dir/$1.img"; losetup -f --show "$dir/$1.img"; }
p=$(disk p 520); d1=$(disk d1 500); d2=$(disk d2 500)
paritas create --parity "$p" --data "$d1" --data "$d2" --region-size 8M > /dev/null
serve() {
  paritas --socket "$dir/run/control.sock" serve --health-interval 0 --mount-root "$mnt" --shares-file "$dir/shares.json" --smb-conf "$dir/smb.conf" \
    --exports "$dir/exports" --notify-file "$dir/notify.json" --state-dir "$dir/state" "$p" "$d1" "$d2" >> "$dir/log" 2>&1 &
  server=$!; disown
  for i in $(seq 1 ${2:-300}); do timeout 5 paritas --socket "$dir/run/control.sock" status 2> /dev/null | grep -q "on $mnt/disk${b:-0}," && return; sleep 0.2; done
  [ -n "${1:-}" ] || fail "it does not start"
}
a= b=
serve fresh 1
for i in $(seq 1 300); do [ "$(grep -c "^disk [0-9]*: /dev/ublkb" "$dir/log")" = 2 ] && break; sleep 0.2; done
# Numbers that another array on this machine has are left out.
read -r a b < <(sed -n 's/^disk \([0-9]*\): .*/\1/p' "$dir/log" | xargs)
ours format "disk$a" --yes > /dev/null || fail "disk $a is not formatted"; ours format "disk$b" --yes > /dev/null
ours share set films > /dev/null
stuck=0
for n in $(seq 1 "$times"); do
  mkdir -p "$mnt/disk$a/films/$n"
  for i in $(seq 1 60); do head -c 200000 /dev/urandom > "$mnt/disk$a/films/$n/$i"; done
  (cd "$mnt/disk$a/films" && sha256sum "$n"/*) >> "$dir/sums"; sync -f "$mnt/disk$a"
  ours share set films --disks "$b" > /dev/null
  ours empty plan "disk$a" > /dev/null 2>&1 || true
  ours empty start > /dev/null || fail "disk 1 is not emptied"
  sleep "0.$((RANDOM % 9 + 1))"; kill -9 "$server"; at=$SECONDS
  for i in $(seq 1 600); do kill -0 "$server" 2> /dev/null || break; sleep 0.1; done
  ! kill -0 "$server" 2> /dev/null || fail "killed $((SECONDS - at)) s ago, and still there: $(cat /proc/$server/task/*/wchan)"
  took=$((SECONDS - at)); [ "$took" -lt 15 ] || stuck=$((stuck + 1))
  serve
  for i in $(seq 1 100); do ours empty show 2> /dev/null | grep -q "being emptied" || break; sleep 0.3; done
  ours empty stop > /dev/null 2>&1 || true
  (cd "$mnt/user/films" && sha256sum --quiet -c "$dir/sums") || fail "a file is not right after $n"
  echo "$n: ended after $took s"
  ours share set films --disks all > /dev/null
done
echo "stuck $stuck of $times times"
ours stop --exit > /dev/null; sleep 2
paritas check "$p" "$d1" "$d2" > "$dir/check" 2>&1 || { cat "$dir/check"; fail "parity is not checked"; }
grep -Eq '(^|[^0-9])0 mismatch' "$dir/check" || { cat "$dir/check"; fail "parity is not right"; }
! pgrep -f "$dir/run/control.hands" > /dev/null || fail "the process that moves files stays"
echo "PASS: a server that is killed while it writes to its own disk ends, and the next one goes on"
