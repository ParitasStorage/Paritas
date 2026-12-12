#!/bin/sh
# Removes the throwaway array made by setup-dm-array.sh (unmounting and
# stopping it first if it is being served).
for i in 0 1 2; do umount -l /mnt/ft$i 2>/dev/null; done
# Only the server of this array: never other paritas processes.
if pkill -INT -f '^paritas serve /dev/mapper/ftp1'; then sleep 3; fi
for n in ftp1 ftp2 ftd1 ftd2 ftd3 ftn2 ftnq; do dmsetup remove $n 2>/dev/null; done
for f in /dev/shm/ft/*; do
  [ -e "$f" ] || continue
  losetup -j "$f" | cut -d: -f1 | xargs -r -n1 losetup -d
done
rm -rf /dev/shm/ft
true
