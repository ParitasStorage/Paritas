#!/bin/sh
# A disk that drops out and comes back while the array runs, as after a
# loose cable or a hub reset: data disk 2 fails (device-mapper returns
# errors), files are written meanwhile, then the disk is "plugged in
# again" (its device removed and made anew, so the kernel sees a new
# disk). Paritas must leave the failed disk alone while it stays
# attached, take it back once it appears again, bring it up to date in
# the background while files are being written, and say so; every file
# verifies and parity is right afterwards.
#
# Run as root after setup-dm-array.sh. Takes about a minute.
set -e
# The arrays of the machine it runs on have numbers of their own.
export PARITAS_TEST_ALONE=1
here=$(dirname "$0")
log=/tmp/cb-serve.log
check() { if "$@"; then echo "PASS: $what"; else echo "FAIL: $what"; exit 1; fi; }
DEVS="/dev/mapper/ftp1 /dev/mapper/ftp2 /dev/mapper/ftd1 /dev/mapper/ftd2 /dev/mapper/ftd3"
setsid nohup paritas serve $DEVS > $log 2>&1 < /dev/null &
for i in $(seq 1 60); do
  paritas status 2> /dev/null | grep -q 'served by process' && break
  sleep 1
done
udevadm settle
for d in 1 2 3; do
  paritas format disk$d --filesystem ext4 --yes > /dev/null
  head -c 20M /dev/urandom > /mnt/disk$d/before
done
sync
sums=/tmp/cb.sha256
sha256sum /mnt/disk1/before /mnt/disk2/before /mnt/disk3/before > $sums
first=$(( $(paritas notify list | awk '$1 ~ /^[0-9]+$/ { print $1; exit }') + 1 ))
told() {
  paritas notify list | awk -v first=$first '
    $1 ~ /^[0-9]+$/ { keep = $1 >= first } keep' | tr -s ' \n' '  ' | grep -q "$1"
}
missing() { paritas status | grep -qE '^ +disk 2 .*missing'; }

# Disk 2 fails; writing to it makes the array notice.
table=$(dmsetup table ftd2)
sh "$here/fail-disk.sh" ftd2 > /dev/null
head -c 8M /dev/urandom > /mnt/disk2/during-fail
sync
for i in $(seq 1 60); do missing && break; sleep 1; done
what="disk 2 is failed"
check missing
for d in 1 2 3; do head -c 12M /dev/urandom > /mnt/disk$d/while-gone; done
sync
sha256sum /mnt/disk2/during-fail /mnt/disk1/while-gone /mnt/disk2/while-gone \
  /mnt/disk3/while-gone >> $sums

# Still attached, answering with errors: left alone, whatever the events.
udevadm trigger --subsystem-match=block --action=change
udevadm settle
sleep 3
what="a failed disk that stays attached is not taken back"
check missing

# Plugged in again: the same disk, as a new device.
dmsetup remove ftd2
echo "$table" | dmsetup create ftd2
udevadm settle
# Written to while it is brought up to date.
(for d in 1 2 3; do head -c 12M /dev/urandom > /mnt/disk$d/coming-back; done; sync) &
writer=$!
for i in $(seq 1 60); do grep -q 'was found again' $log && break; sleep 1; done
what="it is found again while the array runs"
check grep -q 'Disk 2 (/dev/.*) was found again' $log
for i in $(seq 1 120); do missing || break; sleep 1; done
what="and brought back, no longer missing"
check eval '! missing'
what="the writes made meanwhile finish"
check wait $writer
sha256sum /mnt/disk1/coming-back /mnt/disk2/coming-back /mnt/disk3/coming-back >> $sums
for i in $(seq 1 20); do told 'Disk 2 is back' && break; sleep 1; done
what="notifications say it was found and is back"
check sh -c "$(command -v paritas) notify list | tr -s ' \n' '  ' | grep -q 'Disk 2 was found again' \
  && $(command -v paritas) notify list | tr -s ' \n' '  ' | grep -q 'Disk 2 is back'"
what="the health says it is protected again"
check sh -c "paritas status | grep -q 'can survive 2 more disk failures'"

sync; echo 3 > /proc/sys/vm/drop_caches
what="every file verifies"
check sha256sum --quiet -c $sums
for d in 1 2 3; do umount /mnt/disk$d; done
paritas stop --exit > /dev/null
for i in $(seq 1 30); do pgrep -f '^paritas serve' > /dev/null || break; sleep 1; done
what="parity matches the data everywhere"
check sh -c "paritas check $DEVS | grep -q ': 0 mismatched byte(s)'"
