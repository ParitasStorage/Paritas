#!/bin/sh
# Removes the throwaway array made by setup-dm-array.sh (unmounting and
# stopping it first if it is being served).
# A suspended disk (hang-test.sh) holds whatever waits on it, the server
# included: let it answer first.
for n in ftp1 ftp2 ftd1 ftd2 ftd3 ftn1 ftn2 ftnq; do dmsetup resume $n 2>/dev/null; done
for i in 0 1 2; do umount -l /mnt/ft$i 2>/dev/null; done
umount -l /mnt/ftnfs 2>/dev/null
# The server's own mounts, only where they hold array devices or shares.
for p in /mnt/user/*; do
  [ "$(findmnt -no FSTYPE "$p" 2>/dev/null)" = fuse.mergerfs ] && umount -l "$p"
done
[ "$(findmnt -no SOURCE /mnt/user 2>/dev/null)" = paritas-user ] && umount -l /mnt/user
# Paritas's share processes, lazily unmounted above.
pkill -f '^mergerfs .*fsname=share:' 
for i in 1 2 3; do
  case "$(findmnt -no SOURCE /mnt/disk$i 2>/dev/null)" in
    /dev/ublkb*) umount -l /mnt/disk$i ;;
  esac
done
# Only the server and web interface of this array: never other paritas
# processes.
pkill -f '^paritas web --listen 127.0.0.1:1808'
if pkill -INT -f '^paritas serve .*/dev/mapper/ftp1'; then
  for i in $(seq 1 20); do
    pgrep -f '^paritas serve .*/dev/mapper/ftp1' > /dev/null || break
    sleep 0.5
  done
fi
for n in ftp1 ftp2 ftd1 ftd2 ftd3 ftn1 ftn2 ftnq; do dmsetup remove $n 2>/dev/null; done
for f in /dev/shm/ft/*; do
  [ -e "$f" ] || continue
  losetup -j "$f" | cut -d: -f1 | xargs -r -n1 losetup -d
done
rm -rf /dev/shm/ft
true
# The control test's user, if it is still there.
grep -q '^ftuser:.*:Paritas user:' /etc/passwd && paritas user remove ftuser > /dev/null
true
