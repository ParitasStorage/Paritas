#!/bin/sh
# A disk that stops answering, under load: data disk 2 is suspended in
# device-mapper, so every request to it waits, as on a hung disk or USB
# bridge. Paritas must give up on it after its deadline (60 s), fail the
# disk and serve its data from parity: the writers finish, every file
# verifies, no request error reaches the filesystems, and the alert says
# why the disk was taken out. The disk is then let go (resumed), and the
# server stops cleanly.
#
# Run as root after setup-dm-array.sh. Takes about two minutes.
set -e
# The arrays of the machine it runs on have numbers of their own.
export PARITAS_TEST_ALONE=1
here=$(dirname "$0")
log=/tmp/ht-serve.log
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
  head -c 40M /dev/urandom > /mnt/disk$d/blob
done
sync
sums=/tmp/ht.sha256
sha256sum /mnt/disk1/blob /mnt/disk2/blob /mnt/disk3/blob > $sums

# Alerts from here on: the list keeps those of earlier runs.
first=$(( $(paritas notify list | awk '$1 ~ /^[0-9]+$/ { print $1; exit }') + 1 ))
alerts() {
  paritas notify list | awk -v first=$first '
    $1 ~ /^[0-9]+$/ { keep = $1 >= first } keep' | tr -s ' \n' '  '
}

# Disk 2 stops answering; then writes to every disk, made durable, and a
# read of disk 2 that the page cache cannot answer.
echo 3 > /proc/sys/vm/drop_caches
started=$(date +%s)
dmsetup suspend --noflush ftd2
(for d in 1 2 3; do head -c 20M /dev/urandom > /mnt/disk$d/during; done; sync
 cat /mnt/disk2/blob > /dev/null) &
writer=$!
what="the writers finish while disk 2 hangs"
check wait $writer
took=$(( $(date +%s) - started ))
echo "writes finished $took s after disk 2 hung"
what="disk 2 is failed after the deadline, not before"
check sh -c "grep -q 'disk 2 failed: /dev/mapper/ftd2 stopped answering' $log && [ $took -ge 55 ] && [ $took -le 150 ]"
what="the status says why disk 2 is missing"
check sh -c "paritas status | grep -E '^ +disk 2 .*missing.*failed: /dev/mapper/ftd2 stopped answering'"
# The alert comes at the server's next look (every 10 s), while the disk
# still hangs. (Joined into one line: long bodies are wrapped.)
alerted() {
  alerts | grep -q 'Disk 2 is missing (unread) It was taken out of the array: /dev/mapper/ftd2 stopped answering'
}
for i in $(seq 1 30); do alerted && break; sleep 2; done
what="the alert says why, while the disk still hangs"
check alerted
what="and does not also call it slow"
slow() { alerts | grep -q 'Disk 2 is answering slowly'; }
check eval '! slow'

sha256sum /mnt/disk1/during /mnt/disk2/during /mnt/disk3/during >> $sums
sync; echo 3 > /proc/sys/vm/drop_caches
what="every file verifies, disk 2's from parity"
check sha256sum --quiet -c $sums
errors=$(grep -c ' bytes at ' $log || true)
what="no request error reached the filesystems ($errors)"
check [ "$errors" = 0 ]

# The disk answers again (its hung requests end); the server stops cleanly.
dmsetup resume ftd2
for d in 1 2 3; do umount /mnt/disk$d; done
paritas stop --exit > /dev/null
for i in $(seq 1 30); do pgrep -f '^paritas serve' > /dev/null || break; sleep 1; done
what="the server stops after the disk comes back"
check sh -c "! pgrep -f '^paritas serve' > /dev/null"
