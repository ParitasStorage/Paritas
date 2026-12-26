#!/bin/sh
# Serves the throwaway array with files on it, then makes a few sectors of
# data disk 2 unreadable, in the middle of a file (device-mapper `flakey`
# with `error_reads`: reads fail, writes go through, but the sectors stay
# unreadable, as on a drive that cannot remap them). Reading every file must
# still give the right data, with no error reaching the filesystem: the
# array reconstructs the sectors from parity, finds that rewriting does not
# fix them, and fails the disk.
#
# Sectors that a rewrite does fix (the usual case) are covered by the unit
# tests: device-mapper's `dust` target, which simulates them, is not in
# Debian's kernel.
#
# Run as root after setup-dm-array.sh.
set -e
# The arrays of the machine it runs on have numbers of their own.
export PARITAS_TEST_ALONE=1
DEVS="/dev/mapper/ftp1 /dev/mapper/ftp2 /dev/mapper/ftd1 /dev/mapper/ftd2 /dev/mapper/ftd3"
log=/tmp/ft-serve.log
sums=/tmp/ft.sha256
DATA_OFFSET=34816 # sectors: where a member's data region starts (17 MiB)
modprobe dm-flakey

setsid nohup paritas serve $DEVS > $log 2>&1 < /dev/null &
for i in $(seq 1 30); do
  [ -b /dev/ublkb0 ] && [ -b /dev/ublkb1 ] && [ -b /dev/ublkb2 ] && break
  sleep 1
done
udevadm settle
for i in 0 1 2; do
  mkfs.ext4 -q -F /dev/ublkb$i
  mkdir -p /mnt/ft$i
  mount /dev/ublkb$i /mnt/ft$i
  head -c 60M /dev/urandom > /mnt/ft$i/blob
done
sync
(cd /mnt && find ft0 ft1 ft2 -type f -exec sha256sum {} + > $sums)

# Disk 2's array device is /dev/ublkb1. Find a block in the middle of its
# blob (ext4 blocks are 4 KiB), and make 8 sectors there unreadable.
block=$(filefrag -v /mnt/ft1/blob | awk '$1 == "0:" { sub(/\.\./, "", $4); print $4 + 1000 }')
bad=$((DATA_OFFSET + block * 8 + 3))
s=$(blockdev --getsz /dev/mapper/ftd2)
dev=$(dmsetup table ftd2 | awk '{ print $4 }')
dmsetup suspend ftd2
dmsetup load ftd2 <<EOF
0 $bad linear $dev 0
$bad 8 flakey $dev $bad 0 1 1 error_reads
$((bad + 8)) $((s - bad - 8)) linear $dev $((bad + 8))
EOF
dmsetup resume ftd2
echo "sectors $bad..$((bad + 8)) of ftd2 are unreadable"
if dd if=/dev/mapper/ftd2 of=/dev/null bs=512 skip=$bad count=1 iflag=direct 2> /dev/null; then
  echo "FAIL: the bad sector is readable"; exit 1
fi

sync; echo 3 > /proc/sys/vm/drop_caches
check() { if "$@"; then echo "PASS: $what"; else echo "FAIL: $what"; exit 1; fi; }
what="all files verify despite the bad sectors"
check sh -c "cd /mnt && sha256sum --quiet -c $sums"
what="the rewrite was checked and found not to hold"
check grep -q 'still unreadable after being rewritten' $log
for i in 0 1 2; do umount /mnt/ft$i; done
pkill -INT -f '^paritas serve /dev/mapper/ftp1'
while pgrep -f '^paritas serve /dev/mapper/ftp1' > /dev/null; do sleep 1; done
what="disk 2 was failed"
check sh -c "paritas status $DEVS | grep 'disk 2' | grep -q missing"
errors=$(grep -c ' bytes at ' $log || true)
echo "request errors returned to the filesystems: $errors"
[ "$errors" = 0 ]
