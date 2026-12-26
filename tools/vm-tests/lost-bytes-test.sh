#!/bin/sh
# A rebuild that meets bytes nothing can rebuild: parity Q is gone and data
# disk 1 is being rebuilt onto a new disk when a few sectors of data disk 2
# cannot be read, in the middle of a file. Those bytes are lost on disk 2
# and on disk 1; the rebuild records them, overwrites the unreadable
# sectors, and finishes. Then both disks are still found and mounted, the
# file reads with an error (not wrong data), `paritas lost` names it, other
# files verify, and rewriting it makes it whole for good.
#
# device-mapper's `flakey` keeps the sectors unreadable even once written
# (Debian's kernel has no `dust`, which would let a write fix them): the
# first rebuild records the loss and is set aside there; the sectors are
# then made readable, as a drive that remapped them on that write, and the
# rebuild goes on.
#
# Run as root after setup-dm-array.sh. Uses /mnt/disk1..3.
set -e
# The arrays of the machine it runs on have numbers of their own.
export PARITAS_TEST_ALONE=1
here=$(dirname "$0")
log=/tmp/lt-serve.log
DATA_OFFSET=34816 # sectors: where a member's data region starts (17 MiB)
modprobe dm-flakey
check() { if "$@"; then echo "PASS: $what"; else echo "FAIL: $what"; exit 1; fi; }

serve() {
  setsid nohup paritas serve "$@" > $log 2>&1 < /dev/null &
  for i in $(seq 1 60); do
    paritas status 2> /dev/null | grep -q 'served by process' && break
    sleep 1
  done
  udevadm settle
}
stop_server() {
  paritas stop --exit > /dev/null
  while pgrep -f '^paritas serve' > /dev/null; do sleep 1; done
}

ALL="/dev/mapper/ftp1 /dev/mapper/ftp2 /dev/mapper/ftd1 /dev/mapper/ftd2 /dev/mapper/ftd3"
serve $ALL
# XFS on disk 2, where `paritas lost` finds files (XFS needs 300 MB: the
# others are smaller).
for d in 1 2 3; do
  fs=ext4; [ $d = 2 ] && fs=xfs
  paritas format disk$d --filesystem $fs --yes > /dev/null
  head -c 60M /dev/urandom > /mnt/disk$d/blob
  head -c 1M /dev/urandom > /mnt/disk$d/small
done
sync
sha256sum /mnt/disk1/blob /mnt/disk2/blob /mnt/disk3/blob /mnt/disk3/small > /tmp/lt.sha256
# Disk 2's blob: a block in its middle (XFS blocks are 4 KiB).
block=$(filefrag -v /mnt/disk2/blob | awk '$1 == "0:" { sub(/\.\./, "", $4); print $4 + 1000 }')
stop_server

# Q gone, disk 1 replaced by a new disk; disk 2 unreadable at `bad`.
dmsetup remove ftn1 2> /dev/null || true
truncate -s 250M /dev/shm/ft/ftn1
loop=$(losetup -f --show /dev/shm/ft/ftn1)
echo "0 $(blockdev --getsz "$loop") linear $loop 0" | dmsetup create ftn1
DEVS="/dev/mapper/ftp1 /dev/mapper/ftn1 /dev/mapper/ftd2 /dev/mapper/ftd3"
bad=$((DATA_OFFSET + block * 8 + 3))
s=$(blockdev --getsz /dev/mapper/ftd2)
dev=$(dmsetup table ftd2 | awk '{ print $4 }')
good_table=$(dmsetup table ftd2)
dmsetup suspend ftd2
dmsetup load ftd2 << EOF
0 $bad linear $dev 0
$bad 8 flakey $dev $bad 0 1 1 error_reads
$((bad + 8)) $((s - bad - 8)) linear $dev $((bad + 8))
EOF
dmsetup resume ftd2
echo "sectors $bad..$((bad + 8)) of ftd2 are unreadable"

# Replacing rebuilds at once.
paritas replace disk1 /dev/mapper/ftn1 $DEVS > /tmp/lt-run1.log 2>&1 || true
what="the rebuild records the bytes it cannot rebuild as lost"
check grep -q 'disk 2: 4096 unreadable byte(s) cannot be rebuilt: recorded as lost on disks 1 and 2' /tmp/lt-run1.log
what="and stops there while the sectors stay unreadable"
check sh -c "paritas status $DEVS | grep 'disk 1' | grep -q rebuilding"

# The drive remapped them when they were overwritten.
dmsetup suspend ftd2
echo "$good_table" | dmsetup load ftd2
dmsetup resume ftd2
paritas run $DEVS > /tmp/lt-run2.log 2>&1
what="then the rebuild finishes"
check sh -c "paritas status $DEVS | grep 'disk 1' | grep -q active"

serve $DEVS
sync; echo 3 > /proc/sys/vm/drop_caches
what="the status says what is lost"
check sh -c "paritas status | grep 'disk 2' | grep -q 'lost (paritas lost)'"
what="the disks with lost bytes are still found and mounted"
check sh -c "findmnt -no FSTYPE /mnt/disk1 | grep -qx ext4 && findmnt -no FSTYPE /mnt/disk2 | grep -qx xfs"
what="the file with lost bytes reads with an error, not wrong data"
check sh -c "! cat /mnt/disk2/blob > /dev/null 2>&1"
what="paritas lost names it"
check sh -c "paritas lost | tee /tmp/lt-lost.log | grep -qx '    /mnt/disk2/blob'"
cat /tmp/lt-lost.log
what="files elsewhere verify"
check sh -c "grep disk3 /tmp/lt.sha256 | sha256sum --quiet -c"
what="a notification tells"
check sh -c "paritas notify list | grep -q 'Disk 2: .* could not be rebuilt and .* lost'"
head -c 60M /dev/urandom > /tmp/lt-new
dd if=/tmp/lt-new of=/mnt/disk2/blob bs=1M conv=notrunc,fsync status=none
sync; echo 3 > /proc/sys/vm/drop_caches
what="rewritten, the file reads again"
check cmp -s /tmp/lt-new /mnt/disk2/blob
what="and nothing is lost on disk 2"
check sh -c "! paritas lost | grep -q 'Disk 2:'"
stop_server
serve $DEVS
# (The record was already read back by a later process: `paritas replace`
# wrote it, and the server found it. What disk 1 lost is in ext4's journal,
# which the filesystem rewrites, so it may be gone by now, rightly.)
what="after a restart, disk 2 stays whole"
check sh -c "! paritas lost | grep -q 'Disk 2:' && cmp -s /tmp/lt-new /mnt/disk2/blob"
stop_server
rm -f /tmp/lt-new
echo "all passed"
