#!/bin/sh
# The cache: a disk outside the array that shares write to first. Refuses
# an array disk and a disk that is not blank (without --erase), makes the
# cache on a throwaway loop disk (partitioned, formatted, mounted at
# /mnt/cache), and checks each share mode: yes (new files on the cache,
# moved to the array by the mover, which keeps owners, modes, times,
# extended attributes, hard links and empty folders, and leaves a file in
# use where it is), only (kept on the cache), prefer (brought over from
# the data disks), and the cache's minimum free space (new files go to the
# data disks below it). Then: the settings, a stop and a start (the cache
# unmounted and mounted again), a parity check without a mismatch, and
# removing the cache (refused while shares' files are on it).
#
# Run as root after setup-dm-array.sh, with nothing else serving it.
# Uses a 1.3 GB file in /var/tmp. Takes about two minutes.
set -e
# The arrays of the machine it runs on have numbers of their own.
export PARITAS_TEST_ALONE=1
here=$(dirname "$0")
log=/tmp/cache-serve.log
out=/tmp/cache-test.out
fails=0
pass() { echo "PASS: $1"; }
fail() { echo "FAIL: $1"; fails=$((fails + 1)); }
expect_ok() {
  what=$1; pattern=$2; shift 2
  if "$@" > $out 2>&1 && grep -q -- "$pattern" $out; then pass "$what"; else fail "$what"; sed 's/^/    /' $out; fi
}
expect_refused() {
  what=$1; pattern=$2; shift 2
  if "$@" > $out 2>&1; then fail "$what (it succeeded)"; sed 's/^/    /' $out
  elif grep -q -- "$pattern" $out; then pass "$what"; else fail "$what"; sed 's/^/    /' $out; fi
}
mover_ran() {
  before=$(paritas cache show | grep -c 'last run' || true)
  paritas cache mover start > /dev/null
  for i in $(seq 1 60); do
    paritas cache show | grep -q '^           running' || { [ "$i" -gt 1 ] && break; }
    sleep 1
  done
  paritas cache show | grep -q 'last run'
}
on_disks() { ls /mnt/disk1/"$1" /mnt/disk2/"$1" /mnt/disk3/"$1" 2> /dev/null | grep -q .; }
DEVS="/dev/mapper/ftp1 /dev/mapper/ftp2 /dev/mapper/ftd1 /dev/mapper/ftd2 /dev/mapper/ftd3"
shares=/tmp/cache-shares.json
rm -rf $shares /tmp/cache-state
img=/var/tmp/paritas-cache-test.img
rm -f $img
truncate -s 1300M $img
loop=$(losetup -f --show -P $img)
cleanup() {
  paritas stop --exit > /dev/null 2>&1 || true
  sleep 2
  losetup -d $loop 2> /dev/null || true
  rm -f $img
}
trap cleanup EXIT

setsid nohup paritas serve --shares-file $shares --smb-conf /tmp/cache-smb.conf \
  --exports /tmp/cache-exports --state-dir /tmp/cache-state $DEVS > $log 2>&1 < /dev/null &
for i in $(seq 1 60); do
  paritas status 2> /dev/null | grep -q 'served by process' && break
  sleep 1
done
udevadm settle
for d in 1 2 3; do paritas format disk$d --filesystem ext4 --yes > /dev/null; done

expect_ok "no cache at first" "no cache" paritas cache show
expect_refused "a disk of the array is refused" "not an unassigned disk" \
  paritas cache set /dev/mapper/ftd1 --erase
mkfs.ext4 -q -F $loop
udevadm settle
expect_refused "a disk that is not blank needs --erase" "not blank" paritas cache set $loop
expect_ok "the cache is made" "is the cache (xfs), mounted on /mnt/cache" \
  paritas cache set $loop --erase
udevadm settle
[ "$(findmnt -no SOURCE /mnt/cache)" = "${loop}p1" ] && [ "$(findmnt -no FSTYPE /mnt/cache)" = xfs ] \
  && pass "it is the disk's one partition, xfs, on /mnt/cache" || fail "mounted from ${loop}p1"
[ "$(lsblk -no PARTLABEL ${loop}p1)" = paritas-cache ] \
  && pass "its partition is named paritas-cache" || fail "partition name"
grep -q '"uuid"' $shares && pass "kept in the shares file" || fail "shares file"
expect_refused "a second cache is refused" "a cache already" paritas cache set /dev/mapper/ftd1
expect_ok "status shows it" "cache      ${loop}p1 on $loop (xfs), mounted on /mnt/cache" paritas status
expect_ok "and the mover's schedule" "mover      every day at 03:40" paritas cache show
expect_ok "a small cache keeps a tenth of it free" "1.2 GiB; 129.8 MiB kept free" paritas cache show

# Yes: new files on the cache, moved to the array.
expect_ok "a share writes to the cache first" "share media created" \
  paritas share set media --cache yes
mkdir -p /mnt/user/media/a/b /mnt/user/media/empty
head -c 20M /dev/urandom > /mnt/user/media/a/b/film
head -c 3M /dev/urandom > /mnt/user/media/kept
chown nobody:users /mnt/user/media/kept
chmod 640 /mnt/user/media/kept
touch -d '2020-01-02 03:04:05' /mnt/user/media/kept
setfattr -n user.note -v hello /mnt/user/media/kept
ln /mnt/user/media/kept /mnt/user/media/a/kept-too
ln -s ../kept /mnt/user/media/a/link
sync
[ -f /mnt/cache/media/a/b/film ] && ! on_disks media/a/b/film \
  && pass "the new file is on the cache only" || fail "the new file is on the cache only"
sums=/tmp/cache.sha256
(cd /mnt/user/media && sha256sum a/b/film kept) > $sums
sleep 16
expect_ok "what waits for the mover is shown" "waiting    2[0-9].[0-9] MiB on the cache" paritas cache show
expect_ok "the share lists the cache" "on cache" paritas share list
if mover_ran; then pass "the mover runs"; else fail "the mover runs"; fi
expect_ok "and says what it did" "last run just now: 4 file(s) moved (23.0 MiB)" paritas cache show
! [ -e /mnt/cache/media/a/b/film ] && on_disks media/a/b/film \
  && pass "the file is on a data disk, not the cache" || fail "the file moved"
(cd /mnt/user/media && sha256sum -c --quiet $sums) && pass "it reads the same" || fail "checksums"
k=$(ls -d /mnt/disk*/media/kept)
[ "$(stat -c '%U:%G %a %Y' $k)" = "nobody:users 640 $(date -d '2020-01-02 03:04:05' +%s)" ] \
  && pass "its owner, mode and time are kept" || { fail "owner, mode and time"; stat $k; }
[ "$(getfattr --only-values -n user.note $k 2> /dev/null)" = hello ] \
  && pass "and its extended attributes" || fail "extended attributes"
[ "$(stat -c %i $k)" = "$(stat -c %i $(dirname $k)/a/kept-too)" ] \
  && pass "hard links stay one file" || fail "hard links"
[ "$(readlink $(dirname $k)/a/link)" = ../kept ] && pass "links are moved as links" || fail "links"
on_disks media/empty && ! [ -e /mnt/cache/media/empty ] \
  && pass "an empty folder is moved too" || fail "empty folder"
! [ -e /mnt/cache/media/a ] && pass "folders emptied on the cache go" || fail "folders left"
[ -d /mnt/cache/media ] && pass "the share's own folder stays" || fail "the share's folder"

# A copy cut short (a power cut) is cleared by the next run.
mkdir -p /mnt/disk2/.paritas-mover && echo cut > /mnt/disk2/.paritas-mover/moving
! find /mnt/user/media -name '*mover*' | grep -q . && pass "the mover's copies are outside the share" \
  || fail "copies in the share"

# A file in use stays where it is, until it is closed.
echo start > /mnt/user/media/open.txt
exec 3>> /mnt/user/media/open.txt
if mover_ran; then pass "the mover runs with a file open"; else fail "the mover runs"; fi
[ -f /mnt/cache/media/open.txt ] && pass "a file in use stays on the cache" || fail "in use moved"
expect_ok "and is listed as left in use" "left: media/open.txt: in use" paritas cache show
echo more >&3
exec 3>&-
if mover_ran; then pass "the mover runs again"; else fail "the mover runs again"; fi
! ls -d /mnt/disk*/.paritas-mover /mnt/cache/.paritas-mover 2> /dev/null | grep -q . \
  && pass "a copy left by a run cut short is cleared, and the mover's folders removed" \
  || fail "old copy cleared"
! [ -e /mnt/cache/media/open.txt ] && [ "$(cat /mnt/user/media/open.txt)" = "start
more" ] && pass "once closed, it moves, with what was written" || fail "closed file"

# Only: kept on the cache.
paritas share set scratch --cache only > /dev/null
head -c 2M /dev/urandom > /mnt/user/scratch/tmp
mover_ran > /dev/null
[ -f /mnt/cache/scratch/tmp ] && ! on_disks scratch/tmp \
  && pass "a share kept on the cache keeps its files there" || fail "only"

# Prefer: brought over from the data disks.
paritas share set appdata > /dev/null
head -c 4M /dev/urandom > /mnt/user/appdata/db
on_disks appdata/db && pass "without the cache, files go to the data disks" || fail "no cache"
paritas share set appdata --cache prefer > /dev/null
mover_ran > /dev/null
[ -f /mnt/cache/appdata/db ] && ! on_disks appdata/db \
  && pass "a share preferring the cache gets its files brought over" || fail "prefer"

# Its minimum free space: below it, new files go to the data disks.
expect_refused "a bad time is refused" "not a time of day" paritas cache settings --mover-at 25:00
expect_ok "the mover can run only when asked" "runs only when asked" \
  paritas cache settings --mover-at off
expect_ok "and say so" "mover      only when asked" paritas cache show
expect_ok "the minimum free space is set" "kept free on the cache" \
  paritas cache settings --min-free 1300M
head -c 1M /dev/urandom > /mnt/user/media/overflow
on_disks media/overflow && ! [ -e /mnt/cache/media/overflow ] \
  && pass "with the cache short of room, new files go to the data disks" || fail "overflow"
paritas cache settings --min-free 2G > /dev/null

# Stopped and started: unmounted and mounted again.
paritas stop > /dev/null
! findmnt /mnt/cache > /dev/null && pass "a stop unmounts the cache" || fail "stop"
paritas start > /dev/null
for i in $(seq 1 60); do [ -f /mnt/user/scratch/tmp ] && break; sleep 1; done
findmnt /mnt/cache > /dev/null && [ -f /mnt/user/appdata/db ] \
  && pass "a start mounts it again, under the shares" || fail "start"

# Parity followed every move.
paritas check > /dev/null
for i in $(seq 1 120); do paritas status | grep -q '^check .*last finished' && break; sleep 1; done
expect_ok "a parity check finds no mismatch" "last finished just now: 0 mismatched" paritas status

# Removed: refused while shares' files are on it.
expect_refused "removing it is refused while shares' files are on it" \
  "after setting shares appdata, scratch to" paritas cache remove
expect_ok "but can be forced" "no longer used; its disk ($loop) keeps its files" \
  paritas cache remove --force
! findmnt /mnt/cache > /dev/null && pass "it is unmounted" || fail "unmounted"
grep -q '"uuid"' $shares && fail "still in the shares file" || pass "and forgotten"
[ -f /mnt/user/media/a/b/film ] && pass "the shares go on without it" || fail "shares without it"
expect_ok "status shows no cache" "no cache" paritas cache show

echo
if [ $fails -eq 0 ]; then echo "all passed"; else echo "$fails failed"; exit 1; fi
