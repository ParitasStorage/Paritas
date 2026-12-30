#!/bin/bash
# Serves two arrays at once: each keeps its files and its parity, also when the
# server is killed. One that is not known, lacks a disk, or has a number of the
# first one's is not started, and the first one is. On loop devices in /dev/shm
# (or in $TWO_ARRAYS_DIR), with a socket and folders of its own; writes to no
# other disk. Run as root.
set -e
dir=${TWO_ARRAYS_DIR:-/dev/shm}/paritas-two-arrays-test
mnt=/mnt/paritas-two-arrays-test
export LC_ALL=C

ours() { paritas --socket "$dir/run/control.sock" "$@"; }

cleanup() {
  [ -z "$holder" ] || kill "$holder" 2> /dev/null || true
  [ -z "$writer" ] || kill "$writer" 2> /dev/null || true
  ours stop --exit > /dev/null 2>&1 || true
  for i in $(seq 1 50); do [ -n "$server" ] && kill -0 "$server" 2> /dev/null || break; sleep 0.2; done
  for f in "$dir"/*.img; do
    [ -f "$f" ] && losetup -j "$f" | cut -d: -f1 | xargs -r -n1 losetup -d
  done
  rm -rf "$dir"
  # Only empty folders, written out in full: never what a variable says.
  rmdir /mnt/paritas-two-arrays-test/user/films /mnt/paritas-two-arrays-test/user/vms 2> /dev/null || true
  rmdir /mnt/paritas-two-arrays-test/disk[0-9]* /mnt/paritas-two-arrays-test/user /mnt/paritas-two-arrays-test 2> /dev/null || true
}
server= holder= writer=
trap cleanup EXIT

disk() { # name size_mb: a loop device on a new file
  truncate -s "$2M" "$dir/$1.img"
  losetup -P -f --show "$dir/$1.img"
}
fail() { echo "FAIL: $1"; ours status || true; tail -25 "$dir/log"; exit 1; }
pass() { echo "PASS: $1"; }
until_status() { # pattern, how often
  for i in $(seq 1 1500); do [ "$(ours status | grep -Ec "$1")" -ge "${2:-1}" ] && return 0; sleep 0.2; done
  fail "the status never said: $1"
}
serve() { # the first array's disks and the others'
  paritas --socket "$dir/run/control.sock" serve ${asked---array "$a"} --health-interval 0 --mount-root "$mnt" \
    --shares-file "$dir/shares.json" --smb-conf "$dir/smb.conf" --exports "$dir/exports" \
    --notify-file "$dir/notify.json" --state-dir "$dir/state" "$@" >> "$dir/log" 2>&1 &
  server=$!
  for i in $(seq 1 150); do ours status 2> /dev/null | grep -q '^running' && return 0; sleep 0.2; done
  fail "the server does not serve"
}
stopped() { ours stop --exit > /dev/null; wait "$server"; server=; }
write() { # disk, name
  for i in 1 2 3; do head -c 9M /dev/urandom > "$mnt/$1/$2$i"; done
  sync; sha256sum "$mnt/$1/$2"? >> "$dir/sums"
}
right() { sha256sum --quiet -c "$dir/sums" || fail "files changed"; }

cleanup
mkdir -p "$dir/run" "$dir/state" "$mnt"
chmod 700 "$dir/run"
p1=$(disk p1 400); d1=$(disk d1 360); d2=$(disk d2 380)
p2=$(disk p2 400); d3=$(disk d3 350); d4=$(disk d4 390)
one="$p1 $d1 $d2"; two="$p2 $d3 $d4"
a=$(PARITAS_TEST_ALONE=1 paritas create --parity "$p1" --data "$d1" --data "$d2" --region-size 8M | sed -n 's/^created array //p')
b=$(paritas create --parity "$p2" --data "$d3" --data "$d4" --region-size 8M | tee "$dir/created" | sed -n 's/^created array //p')
n3=$(sed -nE 's/^its data disks are disks ([0-9]+) and ([0-9]+):.*/\1/p' "$dir/created"); n4=$((n3 + 1))
[ "$n3" -gt 2 ] || fail "the second array's numbers: $(cat "$dir/created")"

serve $one $two
until_status '^ *parity P .* active'
[ -b /dev/ublkb0 ] && ! [ -b "/dev/ublkb$((n3 - 1))" ] || fail "an array that is not known is served"
ours array | grep -q "^Main .*$a  disks 1 and 2$" || fail "the first array is not listed"
ours array | grep -q "^(not served) .*$b  disks $n3 and $n4$" || fail "the second array is not listed"
ours array add "$b" --name Fast | grep -q 'Fast is started' || fail "it is not let in, and started"
[ -b "/dev/ublkb$((n3 - 1))" ] || fail "it is let in, but not served"
stopped
pass "an array that is not known is left alone, until it is let in"

serve $one $two
until_status "^ *parity P of Fast .* active"
until_status '^ *parity P  .* active'
for n in 1 2 "$n3" "$n4"; do [ -b "/dev/ublkb$((n - 1))" ] || fail "disk $n has no device"; ours format "disk$n" --yes > /dev/null; done
write disk1 a; write disk2 b; write "disk$n3" c; write "disk$n4" d
right
pass "two arrays are served, each with its parity"

# New files of a share go to its own array only; what lies elsewhere is seen.
ours share set films > /dev/null
ours share set vms --array Fast --allocation most-free > /dev/null
for i in 1 2 3 4 5 6; do head -c 3M /dev/urandom > "$mnt/user/films/f$i"; head -c 3M /dev/urandom > "$mnt/user/vms/v$i"; done
[ "$(ls "$mnt"/disk[12]/films/f? | wc -l)" = 6 ] || fail "files of films are not all in the first array"
[ "$(ls "$mnt/disk$n3"/vms/v? "$mnt/disk$n4"/vms/v? 2> /dev/null | wc -l)" = 6 ] || fail "files of vms are not all in Fast"
! ls -d "$mnt/disk$n3/films" "$mnt/disk$n4/films" "$mnt"/disk[12]/vms 2> /dev/null || fail "a share has folders in the other array"
mkdir "$mnt/disk$n3/films"; echo there > "$mnt/disk$n3/films/other"
ours share set films --keep-together no > /dev/null
[ "$(cat "$mnt/user/films/other")" = there ] || fail "a file in the other array is not seen"
for i in 7 8 9; do echo $i > "$mnt/user/films/f$i"; done
[ "$(ls "$mnt/disk$n3/films")" = other ] || fail "a new file went to the other array"
if ours share set films --disks "1,$n3" > "$dir/said" 2>&1; then fail "disks of two arrays are taken"; fi
grep -q "disk $n3 belongs to another array" "$dir/said" || fail "it said: $(cat "$dir/said")"
sha256sum "$mnt"/user/films/* "$mnt"/user/vms/* >> "$dir/sums"
pass "a share keeps to its array"
# Its files are brought along when it changes to the other array.
mkdir -p "$mnt/user/films/deep/er" "$mnt/disk1/films/only/here"
for i in 1 2 3 4 5; do head -c 2M /dev/urandom > "$mnt/user/films/deep/er/g$i"; done
ln "$mnt/disk1/films/f1" "$mnt/disk1/films/f1too" 2> /dev/null || ln "$mnt/disk2/films/f1" "$mnt/disk2/films/f1too"
echo held > "$mnt/user/films/held"; sleep 1000 < "$mnt/user/films/held" & holder=$!
(cd "$mnt/user/films" && find . -type f | sort | xargs sha256sum) > "$dir/films"
ours share set films --array Fast > /dev/null
ours share gather films > "$dir/said" || { cat "$dir/said"; fail "no plan is made"; }
grep -Eq '^Share films: [0-9]+ file\(s\), .* to move' "$dir/said" || fail "it said: $(cat "$dir/said")"
[ "$(ls "$mnt"/disk[12]/films/deep/er/g? | wc -l)" = 5 ] || fail "a plan moves files"
ours empty start | grep -q 'being moved into its array' || fail "it does not start"
for i in $(seq 1 300); do [ "$(find "$mnt"/disk[12]/films -type f 2> /dev/null | wc -l)" -le 1 ] && break; sleep 0.2; done
[ "$(find "$mnt"/disk[12]/films -type f | xargs -n1 basename)" = held ] || fail "left: $(find "$mnt"/disk[12]/films -type f)"
(cd "$mnt/user/films" && sha256sum --quiet -c "$dir/films") || fail "files of the share changed"
if ours array stop Fast > "$dir/said" 2>&1; then fail "an array that files go to is stopped"; fi
kill $holder; wait $holder 2> /dev/null || true
for i in $(seq 1 400); do ls -d "$mnt"/disk[12]/films > /dev/null 2>&1 || break; sleep 0.2; done
! ls -d "$mnt"/disk[12]/films 2> /dev/null || fail "its folder is still in the other array"
(cd "$mnt/user/films" && sha256sum --quiet -c "$dir/films") || fail "files of the share changed"
[ "$(stat -c %h "$mnt/user/films/f1")" = 2 ] || fail "a file with two names is two now"
for i in $(seq 1 50); do ours empty show | grep -q 'no disk is being emptied' && break; sleep 0.2; done
ours empty show | grep -q 'no disk is being emptied' || fail "it does not end by itself: $(ours empty show)"
ours share gather films | grep -q '^Share films: 0 file(s)' || fail "something is outside its array still"
ours empty stop > /dev/null
echo new > "$mnt/user/films/new"; ls "$mnt/disk$n3/films/new" "$mnt/disk$n4/films/new" 2> /dev/null | grep -q . || fail "a new file goes to the old array"
ours share set films --array Main > /dev/null; ours share gather films > /dev/null; ours empty start > /dev/null
for i in $(seq 1 300); do ls -d "$mnt/disk$n3/films" "$mnt/disk$n4/films" > /dev/null 2>&1 || break; sleep 0.2; done
(cd "$mnt/user/films" && sha256sum --quiet -c "$dir/films") || fail "files of the share changed on the way back"
sed -i '/user\/films/d' "$dir/sums"; sha256sum "$mnt"/user/films/f? >> "$dir/sums"
for i in $(seq 1 50); do ours empty show | grep -q 'no disk is being emptied' && break; sleep 0.2; done
pass "a share is moved to another array with its files, and back, while it is used"

kill -9 "$server"; wait "$server" 2> /dev/null || true
serve $one $two
until_status "^ *disk $n4 .* on $mnt/disk$n4"
grep -q "went on with the devices" "$dir/log" || fail "the devices were not taken over"
grep -q "Fast was not stopped cleanly: resyncing" "$dir/log" || fail "the second array's parity is not looked at"
for i in $(seq 1 100); do grep -q "Fast: resync done" "$dir/log" && break; sleep 0.2; done
grep -q "Fast: resync done" "$dir/log" || fail "the second array's parity is not made anew"
until_status "on $mnt/disk2"
for i in $(seq 1 50); do mountpoint -q "$mnt/user/vms" && break; sleep 0.2; done
right; write disk1 e; write "disk$n4" f; right
stopped
pass "both go on after the server was killed"

for u in "$a" "$b"; do
  paritas check --array "$u" $one $two > "$dir/check" 2>&1 || { cat "$dir/check"; fail "a check"; }
  grep -Eq '(^|[^0-9])0 mismatch' "$dir/check" || { cat "$dir/check"; fail "parity does not agree"; }
done
pass "and parity agrees in both"

serve $one "$p2" "$d3"
until_status "on $mnt/disk2"
grep -q "Fast was not started: disk $n4 not found" "$dir/log" || fail "nothing is said of the missing disk"
[ -b /dev/ublkb1 ] && ! [ -b "/dev/ublkb$((n3 - 1))" ] || fail "it is served without its disk"
for i in $(seq 1 50); do mountpoint -q "$mnt/user/films" && break; sleep 0.2; done
! ls -d "$mnt"/disk[12]/vms 2> /dev/null || fail "the share of an array that is away goes to the other"
stopped
serve $one $two
until_status "on $mnt/disk$n4"
for i in $(seq 1 50); do mountpoint -q "$mnt/user/vms" && break; sleep 0.2; done
right
stopped
pass "one that lacks a disk is not started, and the other is; with the disk it is again"

# Checked, added to and changed, each array by itself.
serve $one $two
until_status "on $mnt/disk$n4"
ours check --array Fast | grep -q 'parity check started' || fail "a check of the second array does not start"
until_status '^check .*last finished .* 0 mismatched'
[ "$(ours status | grep -c '^check .*last finished')" = 1 ] || fail "both arrays say they were checked"
d5=$(disk d5 370)
ours add "$d5" --array Fast | grep -q "disk $((n4 + 1))" || fail "a disk is not added to the second array"
until_status "^ *disk $((n4 + 1)) .* active"
ours array | grep -q "^Fast .*  disks $n3, $n4 and $((n4 + 1))$" || fail "the new disk is not listed: $(ours array)"
ours format "disk$((n4 + 1))" --yes > /dev/null
write "disk$((n4 + 1))" g; right
pass "a second array is checked, and gets a disk, by itself"

p3=$(disk p3 420); d6=$(disk d6 380); d7=$(disk d7 400)
ours swap "disk$n3" "$d6" > /dev/null || fail "a disk of the second array is not changed"
ours swap disk1 "$d7" > /dev/null || fail "not one in each array at the same time"
if ours swap --cancel > "$dir/said" 2>&1; then
  # Right only if the first of them was done already: these disks are fast.
  ours status | grep -Eq "^ *disk $n3 +$d6 .* active" || fail "one of two changes is ended without saying which"
  ours swap disk1 "$d7" --erase > /dev/null || fail "an ended change is not made again"
else
  grep -Eq 'say in which|no disk is being changed' "$dir/said" || fail "it said: $(cat "$dir/said")"
fi
write disk2 h; write "disk$n4" i
until_status "^ *disk $n3 +$d6 .* active"; until_status "^ *disk 1 +$d7 .* active"
right
ours swap "parity P of Fast" "$p3" > /dev/null || fail "its parity disk is not changed"
until_status "^ *parity P of Fast +$p3 .* active"
until_status "^ *parity P +$p1 .* active"
right
stopped
one="$p1 $d7 $d2"; two="$p3 $d6 $d4 $d5"
for u in "$a" "$b"; do
  paritas check --array "$u" $one $two > "$dir/check" 2>&1 || { cat "$dir/check"; fail "a check"; }
  grep -Eq '(^|[^0-9])0 mismatch' "$dir/check" || { cat "$dir/check"; fail "parity does not agree"; }
done
serve $one $two
until_status "on $mnt/disk$((n4 + 1))"
right
stopped
# One stopped and started by itself, while the first is written to.
serve $one $two
until_status "on $mnt/disk$((n4 + 1))"; until_status "on $mnt/disk2"
(while [ -d "$dir" ] && ! [ -e "$dir/enough" ]; do head -c 2M /dev/urandom > "$mnt/disk2/busy" 2>> "$dir/errors"; sleep 0.05; done) & writer=$!
if ours array stop Main > "$dir/said" 2>&1; then fail "the first array is stopped by itself"; fi
sleep 1000 < "$mnt/disk$n4/d1" & holder=$!
if ours array stop Fast > "$dir/said" 2>&1; then fail "an array in use is stopped"; fi
grep -q 'Fast goes on: .*in use' "$dir/said" || fail "it said: $(cat "$dir/said")"
grep -q 'Open there: .*d1' "$dir/said" || fail "it does not name the file: $(cat "$dir/said")"
ours open-files > "$dir/said"; grep -A3 "disk$n4/d1$" "$dir/said" | grep -q "used by sleep (pid $holder)" || { cat "$dir/said"; fail "who uses it is not listed"; }
right
kill $holder; wait $holder 2> /dev/null || true
ours share set onfast --array Fast > /dev/null
ours array stop Fast | grep -q 'Fast is stopped' || fail "it does not stop"
ours array | grep -q "^Fast .*; stopped$" || fail "it is not listed as stopped: $(ours array)"
! ours status | grep -q "disk $n3 " || fail "its disks are still there"
ours share list | grep -A3 '^onfast' | grep -q 'its array Fast is stopped' || { ours share list; fail "a share of a stopped array does not say so"; }
ours share remove onfast > /dev/null
[ -b /dev/ublkb1 ] && ! [ -b "/dev/ublkb$((n3 - 1))" ] || fail "its devices are still there"
paritas check --array "$b" $two > "$dir/check" 2>&1 && grep -Eq '(^|[^0-9])0 mismatch' "$dir/check" || { cat "$dir/check"; fail "it was not closed cleanly"; }
for i in 1 2 3; do ours array start Fast | grep -q 'Fast is started' || fail "it does not start again"; right; [ $i = 3 ] || ours array stop Fast > /dev/null || fail "it does not stop again"; done
touch "$dir/enough"; wait $writer; ! [ -s "$dir/errors" ] || { cat "$dir/errors"; fail "the first array was disturbed"; }
p8=$(disk p8 300); d8=$(disk d8 250)
ours create --parity "$p8" --data "$d8" | grep -q 'is started' || fail "a further array is not made while the others are used"
ours array | grep -q '^Array 2 ' || fail "it is not listed: $(ours array)"
ours array forget "Array 2" > /dev/null || fail "it is not forgotten"
! ours array | grep -q '^Array 2 ' || fail "it is still known"
right
stopped
pass "an array is stopped, started, made and forgotten by itself, while another is written to"

# As the Paritas OS starts it: nobody says which array is the first.
asked=
serve $two $one
until_status "on $mnt/disk$((n4 + 1))"; until_status "on $mnt/disk2"
[ "$(ours status | sed -n 's/^array *//p' | head -1)" = "$a" ] || fail "another array is taken for the first"
right
stopped
paritas --socket "$dir/run/control.sock" serve --health-interval 0 --mount-root "$mnt" --shares-file "$dir/shares.json" \
  --smb-conf "$dir/smb.conf" --exports "$dir/exports" --notify-file "$dir/notify.json" --state-dir "$dir/state" $two >> "$dir/log" 2>&1 &
server=$!
for i in $(seq 1 100); do ours status 2> /dev/null | grep -q 'the disks of Main, the first array, are not there' && break; sleep 0.2; done
ours status | grep -q 'the disks of Main, the first array, are not there' || fail "nothing is said of the first array: $(ours status)"
! [ -b "/dev/ublkb$((n3 - 1))" ] || fail "the second array is taken for the first"
stopped
unset asked
pass "disks are changed in both at the same time, and a parity disk of the second"
# Deleted files are brought back while the array is used, to another disk.
serve $two $one
until_status "on $mnt/disk1"; until_status "on $mnt/disk2"
ours share set back > /dev/null; mkdir -p "$mnt/disk2/back/a folder with a longer name" "$dir/kept"
for i in $(seq 1 25); do head -c $((RANDOM * 4 + 9000)) /dev/urandom > "$mnt/disk2/back/a folder with a longer name/deleted, with a long name $i"; done
cp -a "$mnt/disk2/back/a folder with a longer name/." "$dir/kept"; sync; sleep 40
rm "$mnt/disk2/back/a folder with a longer name/"*[27]
if ours undelete restore --to back > "$dir/said" 2>&1; then fail "something is brought back before it was looked for"; fi
ours undelete find disk2 > "$dir/said" || { cat "$dir/said"; fail "nothing is found"; }
ours undelete show with a long name > "$dir/said"; [ "$(grep -c 'with a long name .*' "$dir/said")" -ge 5 ] || { cat "$dir/said"; fail "they are not listed"; }
ours undelete restore --to back long name > "$dir/said" || { cat "$dir/said"; fail "they are not brought back"; }
for i in 2 7 12 17 22; do cmp "$dir/kept/deleted, with a long name $i" "$mnt/user/back/Recovered Files/back/a folder with a longer name/deleted, with a long name $i" || { cat "$dir/said"; fail "file $i is another"; }; done
! [ -e "$mnt/disk2/back/Recovered Files" ] || fail "they are written to the disk that they were on"
[ "$(stat -c '%a %U:%G' "$mnt/user/back/Recovered Files/back/a folder with a longer name/deleted, with a long name 2")" = "664 root:users" ] || fail "whose they are"
ours undelete restore --to back long name 22 > /dev/null; ls "$mnt/user/back/Recovered Files/back/a folder with a longer name/" | grep -q '(1)' || fail "one is written over"
ours share set only2 --disks 2 > /dev/null
if ours undelete restore --to only2 > "$dir/said" 2>&1; then fail "they are written to their own disk"; fi
grep -q 'no other disk' "$dir/said" || fail "it said: $(cat "$dir/said")"
pass "deleted files are brought back, to another disk, while the array is used"

echo "two arrays test passed"
