#!/bin/bash
# Files deleted from a real XFS filesystem are found, with their names, and
# come back byte for byte. As root, with the example `undelete` built:
#   UNDELETE_DIR=/somewhere bash tools/vm-tests/undelete-test.sh
set -euo pipefail
here=$(cd "$(dirname "$0")/../.." && pwd)
tool=${UNDELETE:-$here/target/debug/examples/undelete}
dir=${UNDELETE_DIR:-/var/tmp}/paritas-undelete-test
fail() { echo "FAIL: $*"; exit 1; }
pass() { echo "PASS: $*"; }
cleanup() { umount "$dir/m" 2> /dev/null || true; rm -rf "$dir"; }
trap cleanup EXIT
cleanup; mkdir -p "$dir/m" "$dir/out"

for shape in "" "-b size=1024" "-i size=1024 -n size=16384" "-m crc=0,finobt=0,rmapbt=0,reflink=0"; do
  umount "$dir/m" 2> /dev/null || true; rm -rf "$dir/img" "$dir/out"/*; truncate -s 1200M "$dir/img"
  # shellcheck disable=SC2086
  mkfs.xfs -q -f $shape "$dir/img" 2> /dev/null || { echo "SKIP: $shape is not made here"; continue; }
  mount -o loop "$dir/img" "$dir/m" 2> /dev/null || { echo "SKIP: $shape is not mounted here"; continue; }
  mkdir -p "$dir/m/films/a season of them" "$dir/m/gone/in it" "$dir/m/small/deep"
  for i in $(seq 1 60); do
    { printf '\x1a\x45\xdf\xa3'; head -c $((RANDOM * 40 + 5000)) /dev/urandom; printf end; } > "$dir/m/films/a season of them/a film with a long name, episode $i.mkv"
    { head -c 9000 /dev/urandom; printf end; } > "$dir/m/gone/in it/a text with a long name $i"
  done
  for i in 1 2 3 4 5; do { head -c "${i}23456" /dev/urandom; printf end; } > "$dir/m/small/deep/photo $i ä.jpg"; done
  echo stays > "$dir/m/films/stays"
  # In many pieces.
  for i in $(seq 1 9); do printf "%0100000dend" "$i" >> "$dir/m/films/pieces.bin"; sync "$dir/m/films/pieces.bin"; head -c 50000 /dev/zero > "$dir/m/films/between$i"; sync; done
  touch "$dir/sums"; : > "$dir/sums"
  while IFS= read -r f; do echo "$(stat -c %i "$f") $(sha256sum < "$f" | cut -c1-64) ${f#"$dir/m/"}" >> "$dir/sums"; done < <(find "$dir/m/films/a season of them" "$dir/m/gone" "$dir/m/small" -type f; echo "$dir/m/films/pieces.bin")
  # A file that is deleted within half a minute is in the log only.
  umount "$dir/m"; mount -o loop "$dir/img" "$dir/m"
  rm "$dir/m/films/a season of them/"*[37].mkv "$dir/m/films/pieces.bin"; rm -r "$dir/m/gone" "$dir/m/small"
  umount "$dir/m"; before=$(sha256sum < "$dir/img")
  THOROUGH=1 "$tool" "$dir/img" "$dir/out" > "$dir/found" || fail "($shape) nothing is read"
  [ "$(sha256sum < "$dir/img")" = "$before" ] || fail "($shape) the disk was written to"
  n=0; named=0; whole=0
  while read -r inode sum path; do
    case $path in *[37].mkv | gone/* | small/* | */pieces.bin) ;; *) ! grep -q "^$inode " "$dir/found" || fail "($shape) $path is not deleted"; continue ;; esac
    n=$((n + 1))
    [ -e "$dir/out/$inode" ] && [ "$(sha256sum < "$dir/out/$inode" | cut -c1-64)" = "$sum" ] && whole=$((whole + 1)) || echo "not whole: $path: $(grep "^$inode " "$dir/found" || true)"
    # The top folder is small: what was deleted in it may have lost its own name.
    end=${path#gone/}; end=${end#small/}
    grep -E "^$inode " "$dir/found" | grep -qF "$end" && named=$((named + 1)) || echo "not named: $path: $(grep "^$inode " "$dir/found" || true)"
  done < "$dir/sums"
  echo "($shape): $n deleted, $whole whole, $named with their path, $(wc -l < "$dir/found") found"
  [ "$n" = 78 ] && [ "$whole" -ge 77 ] && [ "$named" -ge 77 ] || fail "($shape) too few came back"
  # Without looking through the free room, the names lead there: the folder
  # `gone` is in the top one, which is small, and kept no name.
  quick=$("$tool" "$dir/img" | wc -l); echo "($shape): $quick found quickly"
  [ "$quick" -ge 13 ] || fail "($shape) the quick search finds less than there is in the lists"
  # Written over since: said so.
  mount -o loop "$dir/img" "$dir/m"; xfs_io -x -c "resblks 0" "$dir/m" > /dev/null; cat /dev/urandom > "$dir/m/new" 2> /dev/null || true; umount "$dir/m"
  rm -f "$dir/out"/*; "$tool" "$dir/img" "$dir/out" > "$dir/found"
  over=0; still=0
  while read -r inode _ overwritten _; do
    if [ "$overwritten" != 0 ]; then over=$((over + 1)); continue; fi
    grep -q "^$inode $(sha256sum < "$dir/out/$inode" | cut -c1-64) " "$dir/sums" || fail "($shape) said to be whole, and is not: $(grep "^$inode " "$dir/found")"
    still=$((still + 1))
  done < "$dir/found"
  echo "($shape): then $over written over, $still still whole"
  [ "$over" -gt 0 ] || [ -n "$shape" ] || fail "($shape) nothing is said to be written over"
  pass "deleted files come back (${shape:-as it is made})"
done
echo "undelete test passed"
