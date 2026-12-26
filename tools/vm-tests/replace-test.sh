#!/bin/sh
# Replaces the disks that failure-test.sh failed (data disk 2 and parity Q)
# with new, larger disks, then drops data disk 3 out of the array, writes to
# it while emulated, and re-adds it. After each change every file must
# verify and a full parity check must find no mismatch.
# Run as root right after failure-test.sh (its server still running).
set -e
# The arrays of the machine it runs on have numbers of their own.
export PARITAS_TEST_ALONE=1
here=$(dirname "$0")
log=/tmp/ft-serve.log
sums=/tmp/ft.sha256

add_disk() { # name size_mb: a new blank throwaway disk (replacing any earlier one)
  dmsetup remove $1 2>/dev/null || true
  [ -e /dev/shm/ft/$1 ] && losetup -j /dev/shm/ft/$1 | cut -d: -f1 | xargs -r -n1 losetup -d
  rm -f /dev/shm/ft/$1
  truncate -s "$2M" /dev/shm/ft/$1
  loop=$(losetup -f --show /dev/shm/ft/$1)
  echo "0 $(blockdev --getsz "$loop") linear $loop 0" | dmsetup create $1
}

stop_server() {
  for i in 0 1 2; do umount /mnt/ft$i 2>/dev/null || true; done
  pkill -INT -f '^paritas serve /dev/mapper/ftp1' || true
  for i in $(seq 1 60); do
    pgrep -f '^paritas serve /dev/mapper/ftp1' > /dev/null || return 0
    sleep 1
  done
  echo "FAIL: the server did not stop"; exit 1
}

serve() { # devices...: serve them and mount every slot that is served
  setsid nohup paritas serve "$@" > $log 2>&1 < /dev/null &
  for i in $(seq 1 30); do
    [ -b /dev/ublkb0 ] && [ -b /dev/ublkb1 ] && [ -b /dev/ublkb2 ] && break
    sleep 1
  done
  udevadm settle
  for i in 0 1 2; do mount /dev/ublkb$i /mnt/ft$i; done
}

verify() { # what
  sync; echo 3 > /proc/sys/vm/drop_caches
  (cd /mnt && sha256sum --quiet -c $sums) && echo "PASS: all files verify $1"
}

check() { # devices...
  out=$(paritas check "$@")
  echo "$out" | grep 'mismatched'
  echo "$out" | grep -q ' 0 mismatched' || { echo "FAIL: parity mismatch"; exit 1; }
}

stop_server
add_disk ftn2 450
add_disk ftnq 400
DEVS="/dev/mapper/ftp1 /dev/mapper/ftnq /dev/mapper/ftd1 /dev/mapper/ftn2 /dev/mapper/ftd3"
paritas replace disk2 /dev/mapper/ftn2 /dev/mapper/ftp1 /dev/mapper/ftd1 /dev/mapper/ftd3 /dev/mapper/ftn2
paritas replace Q /dev/mapper/ftnq $DEVS
paritas status $DEVS
check $DEVS
serve $DEVS
verify "after replacing disk 2 and parity Q"
stop_server

# A disk that is in use elsewhere is refused without --force.
if paritas replace disk3 /dev/mapper/ftd1 /dev/mapper/ftp1 /dev/mapper/ftnq \
    /dev/mapper/ftd1 /dev/mapper/ftn2 2> /tmp/ft-refused.log; then
  echo "FAIL: replaced a disk with another member"; exit 1
fi
grep -q 'pass --force' /tmp/ft-refused.log && echo "PASS: refused a disk that belongs to the array"

# Disk 3 drops out; slot 3 is written while emulated; then it comes back
# and the start brings it up to date, rebuilding only what was written.
serve /dev/mapper/ftp1 /dev/mapper/ftnq /dev/mapper/ftd1 /dev/mapper/ftn2
head -c 20M /dev/urandom > /mnt/ft2/emulated
sync
(cd /mnt && sha256sum ft2/emulated >> $sums)
stop_server
paritas status $DEVS | grep -q 'ftd3 (back)' && echo "PASS: status says disk 3 is back"
paritas replace disk3 /dev/mapper/ftd3 $DEVS | tee /tmp/ft-back.log
grep -q 'nothing to replace' /tmp/ft-back.log \
  && grep -q 'disk 3 back in use. Only what changed' /tmp/ft-back.log \
  && echo "PASS: disk 3 is brought back, not rebuilt in full"
check $DEVS
serve $DEVS
verify "after re-adding disk 3"
stop_server
errors=$(grep -c ' bytes at ' $log || true)
echo "request errors returned to the filesystems: $errors"
[ "$errors" = 0 ]
