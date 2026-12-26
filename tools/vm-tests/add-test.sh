#!/bin/sh
# Adds a data disk to an array with `paritas add`, with no server running:
# the new disk is full of random data (as a used disk would be), so folding
# it into parity has something to fold. Then a full parity check must find
# no mismatch. Then a disk larger than parity, added and used as far as
# parity goes (the rest of it left unpartitioned), and a second parity disk
# added with --parity and computed: a check covers both. Also the refusals:
# a disk that is not blank without --erase, and a parity disk smaller than
# the data disks. Uses throwaway loop devices in /dev/shm; touches no other
# disk. Run as root.
set -e
# The arrays of the machine it runs on have numbers of their own.
export PARITAS_TEST_ALONE=1
dir=/dev/shm/paritas-add-test

cleanup() { # the server, every loop device on the test's files, then the files
  paritas stop --exit > /dev/null 2>&1 || true
  for f in "$dir"/*; do
    [ -f "$f" ] && losetup -j "$f" | cut -d: -f1 | xargs -r -n1 losetup -d
  done
  rm -rf "$dir"
}
trap cleanup EXIT

disk() { # name size_mb [random]: a loop device on a new file
  if [ "$3" = random ]; then
    head -c "$(($2 * 1024 * 1024))" /dev/urandom > "$dir/$1"
  else
    truncate -s "$2M" "$dir/$1"
  fi
  losetup -f --show "$dir/$1"
}

fail() { echo "FAIL: $1"; exit 1; }

check() { # devices...
  out=$(paritas check "$@")
  echo "$out" | grep -q ' 0 mismatched' || { echo "$out"; fail "parity mismatch"; }
}

cleanup
mkdir -p "$dir"
p=$(disk p 300)
d1=$(disk d1 200 random)
d2=$(disk d2 250 random)
new=$(disk new 280 random)
big=$(disk big 400 random)
q_small=$(disk qsmall 200)
q=$(disk q 500)
big2=$(disk big2 450 random)

paritas create --parity "$p" --data "$d1" --data "$d2" --force > /dev/null
paritas run "$p" "$d1" "$d2" > /dev/null
check "$p" "$d1" "$d2"
echo "PASS: an array with two data disks, parity computed"

if paritas add "$new" "$p" "$d1" "$d2" > "$dir/out" 2>&1; then fail "a disk with data was added without --erase"; fi
grep -q 'not blank' "$dir/out" || { cat "$dir/out"; fail "the refusal says why"; }
echo "PASS: a disk that is not blank needs --erase"

paritas add "$new" --erase "$p" "$d1" "$d2" > "$dir/out" 2>&1 || { cat "$dir/out"; fail "add the disk"; }
grep -q 'added as disk 3' "$dir/out" || { cat "$dir/out"; fail "it becomes disk 3"; }
echo "PASS: the disk is added as disk 3 and folded in"

paritas status "$p" "$d1" "$d2" "$new" | grep -q 'disk 3 .*active' || fail "disk 3 is active"
check "$p" "$d1" "$d2" "$new"
echo "PASS: parity covers all three data disks"

paritas add "$big" --erase "$p" "$d1" "$d2" "$new" > "$dir/out" 2>&1 || { cat "$dir/out"; fail "add the larger disk"; }
grep -q 'added as disk 4' "$dir/out" || { cat "$dir/out"; fail "it becomes disk 4"; }
grep -q 'It uses [0-9.]* MiB of its [0-9.]* MiB: no more than the smallest parity disk' "$dir/out" \
  || { cat "$dir/out"; fail "it says how much of it is used"; }
# The data partitions' sizes, read from the partition tables.
pbytes=$(partx -gbo SIZE --nr 2 "$p")
bigbytes=$(partx -gbo SIZE --nr 2 "$big")
[ "$bigbytes" = "$pbytes" ] || fail "its data partition ($bigbytes) is parity's size ($pbytes)"
[ "$(blockdev --getsize64 "$big")" -gt $((bigbytes + 64 * 1024 * 1024)) ] || fail "the rest of it is unused"
echo "PASS: a disk larger than parity is added, using as much as parity holds"
check "$p" "$d1" "$d2" "$new" "$big"
echo "PASS: parity covers the four data disks"

if paritas add "$q_small" --parity "$p" "$d1" "$d2" "$new" "$big" > "$dir/out" 2>&1; then
  fail "a parity disk smaller than the data disks was added"
fi
grep -q 'too small to be parity' "$dir/out" || { cat "$dir/out"; fail "the refusal says why"; }
echo "PASS: a parity disk smaller than the data disks is refused"
paritas add "$q" --parity "$p" "$d1" "$d2" "$new" "$big" > "$dir/out" 2>&1 || { cat "$dir/out"; fail "add parity Q"; }
grep -q 'added as parity Q' "$dir/out" || { cat "$dir/out"; fail "it becomes parity Q"; }
grep -q 'computed from the data disks' "$dir/out" || { cat "$dir/out"; fail "it says Q is computed"; }
paritas status "$p" "$q" "$d1" "$d2" "$new" "$big" | grep -q 'parity Q .*active' || fail "parity Q is active"
check "$p" "$q" "$d1" "$d2" "$new" "$big"
echo "PASS: parity Q is added and computed: a check covers P and Q"
# P lost: Q alone still covers the data disks.
paritas status "$q" "$d1" "$d2" "$new" "$big" | grep -q 'can survive 1 more' \
  || { paritas status "$q" "$d1" "$d2" "$new" "$big"; fail "without P, Q still protects"; }
echo "PASS: without P, the array is still protected by Q"

# Through the server, as the web page does: refused while the array runs,
# then added with it stopped, and the array starts again by itself.
all="$p $q $d1 $d2 $new $big"
setsid nohup paritas serve --shares-file "$dir/shares.json" --smb-conf "$dir/smb.conf" \
  --exports "$dir/exports" --state-dir "$dir/state" $all > "$dir/serve.log" 2>&1 < /dev/null &
for i in $(seq 1 60); do paritas status 2> /dev/null | grep -q 'served by process' && break; sleep 1; done
if paritas add "$big2" --erase > "$dir/out" 2>&1; then fail "a disk was added while the array runs"; fi
grep -q 'stop it first' "$dir/out" || { cat "$dir/out"; fail "the refusal says to stop it"; }
paritas stop > /dev/null
paritas add "$big2" --erase > "$dir/out" 2>&1 || { cat "$dir/out"; fail "add through the server"; }
grep -q 'added as disk 5; the array is starting' "$dir/out" || { cat "$dir/out"; fail "it becomes disk 5"; }
grep -q 'It uses [0-9.]* MiB of its' "$dir/out" || { cat "$dir/out"; fail "it says how much is used"; }
for i in $(seq 1 120); do paritas status 2> /dev/null | grep -q 'disk 5 .*active' && break; sleep 1; done
paritas status | grep -q 'disk 5 .*active' || { paritas status; fail "disk 5 is folded in"; }
echo "PASS: through the server, a disk is added with the array stopped, which starts again"
paritas stop --exit > /dev/null
for i in $(seq 1 30); do paritas status 2> /dev/null | grep -q 'served by process' || break; sleep 1; done
check $all "$big2"
echo "PASS: parity covers all five data disks"
echo "all passed"
