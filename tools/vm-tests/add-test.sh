#!/bin/sh
# Adds a data disk to an array with `paritas add`, with no server running:
# the new disk is full of random data (as a used disk would be), so folding
# it into parity has something to fold. Then a full parity check must find
# no mismatch. Also checks the refusals: a disk that is not blank without
# --erase, and one larger than parity. Uses throwaway loop devices in
# /dev/shm; touches no other disk. Run as root.
set -e
dir=/dev/shm/paritas-add-test

cleanup() { # every loop device on the test's files, then the files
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
big=$(disk big 400)

paritas create --parity "$p" --data "$d1" --data "$d2" --force > /dev/null
paritas run "$p" "$d1" "$d2" > /dev/null
check "$p" "$d1" "$d2"
echo "PASS: an array with two data disks, parity computed"

if paritas add "$new" "$p" "$d1" "$d2" > "$dir/out" 2>&1; then fail "a disk with data was added without --erase"; fi
grep -q 'not blank' "$dir/out" || { cat "$dir/out"; fail "the refusal says why"; }
echo "PASS: a disk that is not blank needs --erase"

if paritas add "$big" "$p" "$d1" "$d2" > "$dir/out" 2>&1; then fail "a disk larger than parity was added"; fi
grep -q 'larger than the smallest parity' "$dir/out" || { cat "$dir/out"; fail "the refusal says why"; }
grep -q 'the largest data disk this array takes is [0-9.]* MiB' "$dir/out" \
  || { cat "$dir/out"; fail "the refusal gives the largest disk the array takes"; }
echo "PASS: a disk larger than parity is refused"

paritas add "$new" --erase "$p" "$d1" "$d2" > "$dir/out" 2>&1 || { cat "$dir/out"; fail "add the disk"; }
grep -q 'added as disk 3' "$dir/out" || { cat "$dir/out"; fail "it becomes disk 3"; }
echo "PASS: the disk is added as disk 3 and folded in"

paritas status "$p" "$d1" "$d2" "$new" | grep -q 'disk 3 .*active' || fail "disk 3 is active"
check "$p" "$d1" "$d2" "$new"
echo "PASS: parity covers all three data disks"
echo "all passed"
