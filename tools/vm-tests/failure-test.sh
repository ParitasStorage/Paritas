#!/bin/sh
# Serves the throwaway array, puts ext4 on each slot and fills it, then
# fails data disk 2 while writing to every slot, then parity Q. Every file
# must still verify, and no request error may reach the filesystems.
# Run as root after setup-dm-array.sh.
set -e
# The arrays of the machine it runs on have numbers of their own.
export PARITAS_TEST_ALONE=1
here=$(dirname "$0")
DEVS="/dev/mapper/ftp1 /dev/mapper/ftp2 /dev/mapper/ftd1 /dev/mapper/ftd2 /dev/mapper/ftd3"
log=/tmp/ft-serve.log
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
  cp -a /usr/share/doc /mnt/ft$i/doc
done
sync
sums=/tmp/ft.sha256
(cd /mnt && find ft0 ft1 ft2 -type f -exec sha256sum {} + > $sums)
echo "files: $(wc -l < $sums)"

(for i in 0 1 2; do head -c 10M /dev/urandom > /mnt/ft$i/during; done; sync) &
writer=$!
sleep 1
sh "$here/fail-disk.sh" ftd2
wait $writer || true
sync; echo 3 > /proc/sys/vm/drop_caches
(cd /mnt && sha256sum --quiet -c $sums) && echo "PASS: all files verify after losing disk 2"
(cd /mnt && find ft0 ft1 ft2 -name during -exec sha256sum {} + >> $sums)

sh "$here/fail-disk.sh" ftp2
head -c 30M /dev/urandom > /mnt/ft1/after; sync
(cd /mnt && sha256sum ft1/after >> $sums)
echo 3 > /proc/sys/vm/drop_caches
(cd /mnt && sha256sum --quiet -c $sums) && echo "PASS: all files verify after losing parity Q too"
errors=$(grep -c ' bytes at ' $log || true)
echo "request errors returned to the filesystems: $errors"
[ "$errors" = 0 ]
