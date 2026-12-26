#!/bin/sh
# Creates a throwaway Paritas array on RAM-backed loop devices, each wrapped
# in device-mapper so that a disk can be failed on demand (fail-disk.sh).
# Disks: /dev/mapper/ftp1, ftp2 (parity) and ftd1..ftd3 (data).
#
# Run as root on a test machine. Removes any earlier throwaway array.
set -e
# The arrays of the machine it runs on have numbers of their own.
export PARITAS_TEST_ALONE=1
here=$(dirname "$0")
sh "$here/teardown-dm-array.sh"
mkdir -p /dev/shm/ft
for spec in ftp1:400 ftp2:400 ftd1:250 ftd2:400 ftd3:300; do
  n=${spec%%:*}; mb=${spec##*:}
  truncate -s "${mb}M" /dev/shm/ft/$n
  loop=$(losetup -f --show /dev/shm/ft/$n)
  echo "0 $(blockdev --getsz "$loop") linear $loop 0" | dmsetup create $n
done
paritas create --parity /dev/mapper/ftp1 --parity /dev/mapper/ftp2 \
  --data /dev/mapper/ftd1 --data /dev/mapper/ftd2 --data /dev/mapper/ftd3 \
  --region-size 8M
paritas run /dev/mapper/ftp1 /dev/mapper/ftp2 /dev/mapper/ftd1 /dev/mapper/ftd2 /dev/mapper/ftd3
