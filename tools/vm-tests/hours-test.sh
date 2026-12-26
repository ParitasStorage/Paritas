#!/bin/sh
# Scheduled parity checks in the hours chosen for them (`paritas check
# --hours`), on a served array: one that is due does not begin outside them,
# begins in them, pauses at their end, goes on where it was after a restart, and
# goes on at any time if told to. Needs ublk. Uses throwaway loop devices in
# /dev/shm (or in $HOURS_TEST_DIR) and a server with a socket and folders of its
# own; writes to no other disk. Run as root.
set -e
# The arrays of the machine it runs on have numbers of their own.
export PARITAS_TEST_ALONE=1
dir=${HOURS_TEST_DIR:-/dev/shm}/paritas-hours-test
export LC_ALL=C

ours() { paritas --socket "$dir/run/control.sock" "$@"; }

cleanup() { # the server, every loop device on the test's files, then the files
  end
  for f in "$dir"/*.img; do
    [ -f "$f" ] && losetup -j "$f" | cut -d: -f1 | xargs -r -n1 losetup -d
  done
  rm -rf "$dir"
}
server=
trap cleanup EXIT

serve() {
  paritas --socket "$dir/run/control.sock" serve --health-interval 0 --no-mount \
    --shares-file "$dir/shares.json" --smb-conf "$dir/smb.conf" --exports "$dir/exports" \
    --notify-file "$dir/notify.json" --state-dir "$dir/state" "$p" "$d" >> "$dir/log" 2>&1 &
  server=$!
  for i in $(seq 1 100); do ours status > /dev/null 2>&1 && return 0; sleep 0.2; done
  fail "the server does not answer"
}

end() { # the server, waiting for its end
  [ -n "$server" ] || return 0
  ours stop --exit > /dev/null 2>&1 || true
  for i in $(seq 1 100); do kill -0 "$server" 2> /dev/null || break; sleep 0.2; done
  server=
}

fail() { echo "FAIL: $1"; ours status || true; tail -20 "$dir/log"; exit 1; }
pass() { echo "PASS: $1"; }

line() { ours status | grep '^check '; }
place() { line | sed -n 's/^check  *\([0-9]*\)\.[0-9]*% of .*/\1/p'; }
at() { date -d "$1" +%H:%M; }
# hours FROM TO: from now, such as "-1 hour" "+1 hour".
hours() { ours check --hours "$(at "$1")-$(at "$2")" > /dev/null; }

cleanup
mkdir -p "$dir/run" "$dir/state"
chmod 700 "$dir/run"
truncate -s 900M "$dir/p.img"
truncate -s 900M "$dir/d.img"
p=$(losetup -f --show "$dir/p.img")
d=$(losetup -f --show "$dir/d.img")
paritas create --parity "$p" --data "$d" --region-size 8M > /dev/null
serve
for i in $(seq 1 600); do ours status | grep -Eq '^ *parity P .* active' && break; sleep 0.2; done

if ours check --hours 7-8 > /dev/null 2>&1; then fail "hours that are none were taken"; fi
ours check --every 30 --hours 1:00-6:30 | grep -q 'every 30 days, from 01:00 to 06:30 only' || fail "the hours are not told"
line | grep -q 'from 01:00 to 06:30 only' || fail "the status does not have the hours"
pass "the hours are kept and shown"

# Due for long, with its hours an hour away.
hours "+1 hour" "+2 hours"
end
sed -i 's/"next_due": [0-9a-z]*/"next_due": 5/' "$dir/state/parity-checks.json"
serve
sleep 5
[ -z "$(place)" ] || fail "it began outside its hours"
pass "a check that is due waits for its hours"

hours "-1 hour" "+1 hour"
for i in $(seq 1 100); do [ -n "$(place)" ] && break; sleep 0.1; done
[ -n "$(place)" ] || fail "it did not begin in its hours"
ours notify list | grep -q 'A scheduled parity check started' || fail "it is not told of"
for i in $(seq 1 300); do n=$(place); [ "${n:-0}" -ge 5 ] && break; sleep 0.1; done
hours "+1 hour" "+2 hours"
sleep 1
line | grep -q 'waiting: for its hours, ' || fail "it does not wait after its hours"
n=$(place)
sleep 4
[ "$(place)" = "$n" ] || fail "it went on outside its hours"
pass "it begins in them, and pauses at their end"

end
serve
sleep 3
line | grep -q 'waiting: for its hours, ' || fail "it does not wait after a restart"
[ "$(place)" -ge $((n - 1)) ] || fail "it lost its place: $(place) after $n"
pass "it waits after a restart, too, where it was"

ours check --resume | grep -q 'goes on now' || fail "it does not go on"
sleep 1
line | grep -q waiting && fail "it waits still"
for i in $(seq 1 1500); do line | grep -q 'last finished' && break; sleep 0.2; done
line | grep -q 'last finished .*: 0 mismatched' || fail "it does not end well"
pass "it goes on if told to, to its end"

# One that someone starts runs at any time.
ours check > /dev/null
sleep 1
line | grep -q '% of .*0 mismatched' || fail "a check that was started does not run"
line | grep -q waiting && fail "a check that was started keeps to the hours"
ours check --cancel > /dev/null
ours check --hours any | grep -q 'at any time of day' || fail "the hours do not go"
pass "one that is started by hand does not keep to them"
