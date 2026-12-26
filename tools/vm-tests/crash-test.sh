#!/bin/sh
# Kills the server (SIGKILL) while every slot is being written, then starts
# the array again (resyncing the dirty regions) and checks all parity.
# Run as root; builds a fresh throwaway array first.
set -e
# The arrays of the machine it runs on have numbers of their own.
export PARITAS_TEST_ALONE=1
here=$(dirname "$0")
DEVS="/dev/mapper/ftp1 /dev/mapper/ftp2 /dev/mapper/ftd1 /dev/mapper/ftd2 /dev/mapper/ftd3"
sh "$here/setup-dm-array.sh" > /dev/null
setsid nohup paritas serve $DEVS > /tmp/ft-serve.log 2>&1 < /dev/null &
for i in $(seq 1 30); do
  [ -b /dev/ublkb0 ] && [ -b /dev/ublkb1 ] && [ -b /dev/ublkb2 ] && break
  sleep 1
done
udevadm settle
for i in 0 1 2; do
  mkfs.ext4 -q -F /dev/ublkb$i
  mkdir -p /mnt/ft$i
  mount /dev/ublkb$i /mnt/ft$i
done
for i in 0 1 2; do (head -c 150M /dev/urandom > /mnt/ft$i/stream; sync) & done
sleep 4
pkill -KILL -f '^paritas serve /dev/mapper/ftp1'
echo "killed the server mid-write"
sleep 2
for i in 0 1 2; do umount -l /mnt/ft$i 2>/dev/null || true; done
wait 2>/dev/null || true
paritas check $DEVS | tr '\r' '\n' | grep -E "resync|checked"
paritas check $DEVS | tr '\r' '\n' | grep -q "checked .*: 0 mismatched" && echo "PASS: parity consistent after the crash"
