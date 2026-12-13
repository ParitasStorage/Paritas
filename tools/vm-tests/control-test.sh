#!/bin/sh
# Drives a running `paritas serve` through its control socket and the web
# interface: live status, refusing a second start, formatting disks from the
# shell and the web (mounted at /mnt/disk<N>), refusing to stop while a
# filesystem is mounted elsewhere or in use, sharing over SMB and NFS (with
# a test user, if Samba and the NFS server are installed), logging in to the web
# interface, listing disks and replacing a disk that failed under the server
# from it (rebuilt in the background, its files intact), and stopping (which
# unmounts the disks). Then runs the same array and web interface under
# their systemd units (mounting the disks at start), installed in /run only
# (gone at reboot) and removed at the end.
# Run as root after setup-dm-array.sh.
set -e
here=$(dirname "$0")
DEVS="/dev/mapper/ftp1 /dev/mapper/ftp2 /dev/mapper/ftd1 /dev/mapper/ftd2 /dev/mapper/ftd3"
NEW="/dev/mapper/ftp1 /dev/mapper/ftp2 /dev/mapper/ftd1 /dev/mapper/ftn2 /dev/mapper/ftd3"
log=/tmp/ft-serve.log
shares=/tmp/ft-shares.json
rm -f $shares
out=/tmp/ft-out.txt

pass() { echo "PASS: $1"; }
fail() { echo "FAIL: $1"; cat $out; exit 1; }
# expect_ok WHAT PATTERN CMD...: the command succeeds and prints PATTERN.
expect_ok() {
  what=$1; pattern=$2; shift 2
  "$@" > $out 2>&1 || fail "$what (exit $?)"
  grep -q "$pattern" $out && pass "$what" || fail "$what"
}
# expect_refused WHAT PATTERN CMD...: the command fails and prints PATTERN.
expect_refused() {
  what=$1; pattern=$2; shift 2
  if "$@" > $out 2>&1; then fail "$what (it succeeded)"; fi
  grep -q "$pattern" $out && pass "$what" || fail "$what"
}
# web PORT: the web interface's status API (with a local Host header).
web() { curl -sf -H 'Host: localhost' "http://127.0.0.1:$1/api/status"; }
# api PATH [JSON]: GET from the web interface, or POST JSON with the session
# cookie and CSRF token.
jar=/tmp/ft-web.jar
api() {
  if [ $# -eq 1 ]; then
    curl -s -b $jar -c $jar -H 'Host: localhost' "http://127.0.0.1:18080$1"
  else
    curl -s -b $jar -c $jar -H 'Host: localhost' -H 'Origin: http://localhost' \
      -H 'Content-Type: application/json' -H "X-Paritas-CSRF: ${csrf:-}" \
      -d "$2" "http://127.0.0.1:18080$1"
  fi
}
wait_devices() {
  for i in $(seq 1 60); do
    [ -b /dev/ublkb0 ] && [ -b /dev/ublkb1 ] && [ -b /dev/ublkb2 ] && break
    sleep 1
  done
  udevadm settle
}

setsid nohup paritas serve --wait 5 --shares-file $shares $DEVS > $log 2>&1 < /dev/null &
wait_devices
expect_ok "status is live" "served by process" paritas status
# Disk health: these device-mapper disks have no SMART, which is no fault.
if command -v smartctl > /dev/null; then
  sleep 2
  expect_ok "health is read at start" "health unavailable" paritas status
  expect_ok "paritas health reads it now" "disk 1 (/dev/mapper/ftd1): unavailable" paritas health
  expect_ok "and says why" "Unable to detect device type" paritas health
  expect_ok "a disk given by name is read directly" "unavailable" paritas health /dev/mapper/ftd2
fi
pwfile=/tmp/ft-web-password
rm -f $pwfile $jar
expect_refused "a short web password is refused" "at least 8" \
  sh -c "echo short | paritas web-password --stdin --password-file $pwfile"
expect_ok "set the web password" "password set" \
  sh -c "echo 'vm test password' | paritas web-password --stdin --password-file $pwfile"
[ "$(stat -c %a $pwfile)" = 600 ] && pass "the password file is private" || fail "password file mode"
setsid nohup paritas web --listen 127.0.0.1:18080 --password-file $pwfile \
  > /tmp/ft-web.log 2>&1 < /dev/null &
webpid=$!
sleep 1
expect_ok "the web interface shows the array" '"running":true' web 18080
expect_ok "the web interface shows disk health" '"health":{"' web 18080
expect_ok "the web interface serves the page" "app.js" curl -sf -H 'Host: localhost' http://127.0.0.1:18080/
expect_refused "the web interface refuses other host names" "403" \
  curl -sf -o /dev/null -w '%{http_code}' -H 'Host: evil.example' http://127.0.0.1:18080/api/status
expect_ok "a wrong web password is refused" "wrong password" api /api/login '{"password":"nope"}'
expect_ok "actions need a login" "log in first" api /api/stop '{}'
csrf=$(api /api/login '{"password":"vm test password"}' | sed -n 's/.*"csrf":"\([0-9a-f]*\)".*/\1/p')
[ -n "$csrf" ] && pass "log in to the web interface" || fail "web login"
expect_ok "the session is live" '"logged_in":true' api /api/session
expect_refused "starting the array again is refused" "stop it first" paritas run $DEVS
expect_refused "a second server is refused" "stop it first" paritas serve $DEVS

# Filesystems: disk 1 formatted from the shell, disk 2 from the web.
expect_refused "formatting needs --yes without a terminal" "pass --yes" \
  paritas format disk1 < /dev/null
expect_ok "format disk 1 (ext4) from the shell" "mounted on /mnt/disk1" \
  paritas format disk1 --filesystem ext4 --yes
expect_ok "format disk 2 (xfs) from the web" "mounted on /mnt/disk2" \
  api /api/format '{"member":"disk2","filesystem":"xfs"}'
expect_ok "a disk with a filesystem is not formatted again" "already holds\|is mounted" \
  api /api/format '{"member":"disk2","filesystem":"xfs"}'
expect_ok "status shows the filesystems" "xfs on /mnt/disk2" paritas status
expect_ok "the web shows the space" '"mount_point":"/mnt/disk2","name":"disk 2","path":"/dev/ublkb1","space":{"bytes"' web 18080
[ "$(findmnt -no FSTYPE /mnt/disk2)" = xfs ] && pass "disk 2 is mounted for everyone" || fail "mount"
head -c 50M /dev/urandom > /mnt/disk2/blob
sync
sum2=$(sha256sum < /mnt/disk2/blob)
# Shares: one from the web over every disk, one from the shell on disk 1.
expect_ok "create a share from the web" "created: /mnt/user/media" \
  api /api/share '{"name":"media","allocation":"most-free","min_free":0}'
expect_ok "create a share from the shell" "created: /mnt/user/backup" \
  paritas share set backup --allocation fill-up --disks 1
expect_refused "a bad share name is refused" "cannot be a share name" paritas share set "a/b"
[ "$(findmnt -no FSTYPE /mnt/user/media)" = fuse.mergerfs ] && pass "the share is mounted" \
  || fail "share not mounted"
for i in 1 2 3 4; do head -c 30M /dev/urandom > "/mnt/user/media/file $i"; done
echo hello > /mnt/user/backup/note
sync
(cd /mnt/user && sha256sum media/* backup/note) > /tmp/ft-share.sha256
[ -n "$(ls /mnt/disk1/media /mnt/disk2/media)" ] && [ -f /mnt/disk1/backup/note ] \
  && pass "share files land on the disks" || fail "share files"
ls /mnt/disk2/media | grep -q . && pass "most-free spread files to the larger disk" \
  || fail "nothing on disk 2"
expect_ok "the web lists the shares" '"name":"media"' curl -s -H 'Host: localhost' \
  http://127.0.0.1:18080/api/shares
expect_ok "share list" "may use disks 1" paritas share list
expect_ok "a share with files is not removed" "not empty" \
  api /api/share/remove '{"name":"media"}'
# A file put by hand in a disk the share may not use is still seen.
mkdir -p /mnt/disk2/backup && echo by-hand > /mnt/disk2/backup/by-hand
paritas share set backup --disks 1 > /dev/null
[ "$(cat /mnt/user/backup/by-hand)" = by-hand ] && pass "files on other disks are seen" \
  || fail "file on disk 2 not seen"
echo new > /mnt/user/backup/new
[ -f /mnt/disk1/backup/new ] && pass "but new files go to the disks it may use" || fail "placement"
paritas share set empty > /dev/null
expect_ok "an empty share is removed" "share empty removed" paritas share remove empty
[ ! -e /mnt/disk1/empty ] && pass "its folders are gone" || fail "folder left"
# System settings: shown, but never changed off the Paritas OS (this VM is
# set up with its own tools).
expect_ok "the system's settings are shown" "not the Paritas OS" paritas system show
expect_ok "the web shows them too" '"managed":false' api /api/system
expect_refused "they are not changed here" "not running the Paritas OS" \
  paritas system set --hostname changed-by-test
expect_refused "nor root's password" "not running the Paritas OS" \
  sh -c 'echo "long password" | paritas system root-password --stdin'
[ "$(hostname)" != changed-by-test ] && pass "the host name is unchanged" || fail "host name changed"
# Network sharing, if Samba and the NFS server are installed (and smb.conf
# includes the share definitions Paritas writes).
smbconf=/etc/samba/paritas-shares.conf
if command -v smbd > /dev/null && command -v exportfs > /dev/null \
    && grep -q "include = $smbconf" /etc/samba/smb.conf; then
  userdel ftuser 2> /dev/null || true
  expect_refused "a bad user name is refused" "cannot be a user name" \
    sh -c 'echo pw | paritas user add Bad --stdin'
  expect_ok "add a user" "user ftuser added" sh -c 'echo "ft pass 1" | paritas user add ftuser --stdin'
  expect_ok "the web lists the users" '"users":\["ftuser"\]' api /api/users
  expect_refused "an unknown user is refused" "no Paritas user nobody2" \
    paritas share set backup --smb private --smb-write nobody2
  paritas share set media --smb public > /dev/null
  expect_ok "share over SMB, public" "file 1" smbclient -N //127.0.0.1/media -c ls
  expect_ok "set a private share from the web" "share backup" api /api/share \
    '{"name":"backup","allocation":"fill-up","disks":[1],"smb":{"security":"private","write":["ftuser"]}}'
  expect_refused "a private share refuses guests" "ACCESS_DENIED\|LOGON_FAILURE" \
    smbclient -N //127.0.0.1/backup -c ls
  echo over-smb > /tmp/ft-smb.txt
  expect_ok "a listed user writes to it" "putting file" smbclient -U 'ftuser%ft pass 1' \
    //127.0.0.1/backup -c 'put /tmp/ft-smb.txt smb.txt'
  [ "$(cat /mnt/disk1/backup/smb.txt)" = over-smb ] && [ "$(stat -c %G /mnt/disk1/backup/smb.txt)" = users ] \
    && pass "it lands on the disk, in the users group" || fail "SMB file"
  expect_ok "change the password" "password of ftuser changed" \
    sh -c 'echo "ft pass 2" | paritas user password ftuser --stdin'
  expect_refused "the old password is refused" "LOGON_FAILURE" \
    smbclient -U 'ftuser%ft pass 1' //127.0.0.1/backup -c ls
  expect_ok "share over NFS" "/mnt/user/media" sh -c \
    'paritas share set media --nfs 127.0.0.1 --nfs-read-only yes > /dev/null && exportfs -v'
  mkdir -p /mnt/ftnfs
  mount -t nfs -o vers=4.2 127.0.0.1:/mnt/user/media /mnt/ftnfs \
    && (cd /mnt/ftnfs && sha256sum "file 1") | sed 's|  |  media/|' > /tmp/ft-nfs.sha256 \
    && (cd /mnt/user && sha256sum --quiet -c /tmp/ft-nfs.sha256) && pass "an NFS client reads it" \
    || fail "NFS read"
  if touch /mnt/ftnfs/x 2> /dev/null; then fail "an NFS read-only share took a write"; fi
  pass "a read-only NFS share refuses writes"
  umount /mnt/ftnfs
  expect_ok "share list shows network sharing" "SMB private, write: ftuser" paritas share list
  rm /mnt/user/backup/smb.txt
  expect_ok "remove the user" "user ftuser removed" paritas user remove ftuser
  grep -q ftuser $shares && fail "user left in the share lists" || pass "they are taken off the shares"
  expect_refused "and can no longer sign in" "LOGON_FAILURE\|ACCESS_DENIED" \
    smbclient -U 'ftuser%ft pass 2' //127.0.0.1/backup -c ls
fi
# A mount Paritas did not make blocks stopping.
mkdir -p /mnt/ft0
mount /dev/ublkb0 /mnt/ft0
head -c 50M /dev/urandom > /mnt/ft0/blob
sync
sum=$(sha256sum < /mnt/ft0/blob)
expect_refused "stop is refused while mounted" "mounted on /mnt/ft0" paritas stop
expect_ok "stop from the web is refused while mounted" "mounted on /mnt/ft0" api /api/stop '{}'
[ "$(findmnt -no FSTYPE /mnt/disk1)" = ext4 ] && pass "a refused stop leaves the disks mounted" \
  || fail "disk 1 unmounted"

# Disk 2 fails under the server; replace it while serving.
sh "$here/fail-disk.sh" ftd2 > /dev/null
dd if=/dev/ublkb1 of=/dev/null bs=1M count=8 iflag=direct 2> /dev/null
expect_ok "disk 2 is emulated after failing" "emulated from parity" paritas status
dmsetup remove ftn2 2> /dev/null || true
rm -f /dev/shm/ft/ftn2
truncate -s 450M /dev/shm/ft/ftn2
loop=$(losetup -f --show /dev/shm/ft/ftn2)
echo "0 $(blockdev --getsz "$loop") linear $loop 0" | dmsetup create ftn2
expect_refused "a disk with data is refused" "pass --force" paritas replace disk2 /dev/mapper/ftd1
# disk FIELD NAME: FIELD of the listed disks whose model or path is NAME.
disk() {
  python3 -c 'import json, sys
for d in json.load(open(sys.argv[1]))["disks"]:
    if sys.argv[3] in (d["model"], d["path"]):
        print(d["contents"]["kind"] if sys.argv[2] == "kind" else d[sys.argv[2]])' \
    $out "$1" "$2"
}
api /api/disks > $out
[ "$(disk kind ftn2)" = blank ] && pass "the web lists the new disk as blank" || fail "disk list"
[ -z "$(disk kind ftd1)" ] && pass "the array's own disks are not listed" || fail "array disk listed"
[ "$(disk kind /dev/loop2)" = in_use ] && pass "a disk under an array disk is in use" || fail "loop2 not in use"
root=$(lsblk -no PKNAME "$(findmnt -no SOURCE /)" | head -1)
[ "$(disk kind "/dev/$root")" = in_use ] && pass "the system disk is in use" || fail "system disk not in use"
new=$(disk path ftn2)
# Hot-swap requests that must be refused before anything is sent to a disk.
expect_ok "detaching an array disk is refused" "of the running array" \
  api /api/detach '{"disk":"/dev/mapper/ftd1"}'
expect_ok "detaching a device that is not SCSI or SATA is refused" "only SCSI and SATA" \
  api /api/detach "{\"disk\":\"$new\"}"
expect_ok "rescan for new disks" "disk controller" api /api/rescan '{}'
# Detach the dev VM's spare test disk through the web and find it again.
# Only that disk, only if it exists, and never the disk holding /.
spare=$(readlink -f /dev/testdisk/spare1 2> /dev/null || true)
rootdisk=/dev/$(lsblk -no PKNAME "$(findmnt -no SOURCE /)" | head -1)
if [ -b "$spare" ] && [ "$spare" != "$rootdisk" ]; then
  expect_ok "spin down and detach the spare disk from the web" "spun down and detached" \
    api /api/detach "{\"disk\":\"$spare\"}"
  [ ! -e "/sys/block/${spare##*/}" ] && pass "the spare disk is gone" || fail "spare still attached"
  api /api/rescan '{}' > $out
  sleep 2
  [ -b /dev/testdisk/spare1 ] && pass "a rescan finds the spare disk again" || fail "spare not found"
else
  echo "SKIP: no /dev/testdisk/spare1 to detach"
fi
expect_ok "a disk with data is refused from the web too" "not blank\|of array" \
  api /api/replace "{\"member\":\"disk2\",\"disk\":\"/dev/mapper/ftd3\"}"
expect_ok "replace from the web while serving" "rebuilding in the background" \
  api /api/replace "{\"member\":\"disk2\",\"disk\":\"$new\"}"
expect_ok "the web interface shows the rebuild" '"state":"rebuilding"' web 18080
for i in $(seq 1 120); do
  paritas status > $out
  grep -q rebuilding $out || break
  sleep 1
done
grep -q "can survive 2 more" $out && pass "the rebuild finished in the background" || fail "rebuild"
echo 3 > /proc/sys/vm/drop_caches
[ "$(sha256sum < /mnt/ft0/blob)" = "$sum" ] && pass "the file verifies" || fail "file"
[ "$(sha256sum < /mnt/disk2/blob)" = "$sum2" ] && pass "the file on the rebuilt disk verifies" \
  || fail "file on disk 2"
(cd /mnt/user && sha256sum --quiet -c /tmp/ft-share.sha256) && pass "the share files verify" \
  || fail "share files"
umount /mnt/ft0
(cd /mnt/user/media && exec sleep 60) &
busy=$!
sleep 1
expect_refused "stop is refused while a share is in use" "/mnt/user/media is in use by sleep" \
  paritas stop
kill $busy
wait $busy 2> /dev/null || true
sleep 1
(cd /mnt/disk2 && exec sleep 60) &
busy=$!
sleep 1
expect_refused "stop is refused while a filesystem is in use" "in use by sleep" paritas stop
kill $busy
wait $busy 2> /dev/null || true
sleep 1
[ "$(findmnt -no FSTYPE /mnt/disk1)" = ext4 ] && pass "disk 1 is mounted again" || fail "remount"
[ "$(findmnt -no FSTYPE /mnt/user/media)" = fuse.mergerfs ] && pass "the shares are mounted again" \
  || fail "share remount"
expect_ok "stop" "^stopped$" paritas stop
findmnt /mnt/disk1 > /dev/null || findmnt /mnt/disk2 > /dev/null || findmnt /mnt/user > /dev/null \
  && fail "still mounted after stopping" || pass "stopping unmounted the disks and shares"
pgrep -x mergerfs > /dev/null && fail "mergerfs left running" || pass "no mergerfs left running"
if [ -n "$smbconf" ] && command -v smbd > /dev/null; then
  grep -q '^\[' $smbconf && fail "SMB shares left after stopping" || pass "stopping ends SMB sharing"
  exportfs | grep -q /mnt/user && fail "NFS exports left after stopping" || pass "stopping ends NFS sharing"
fi
# The server keeps running with the array stopped, and starts it again.
expect_ok "the server waits with the array stopped" "paritas start. starts it" paritas status $NEW
expect_ok "stopped cleanly" "stopped    cleanly" paritas status $NEW
expect_ok "the web interface shows the array stopped" '"running":false,"stopped":{' web 18080
expect_ok "and that it finds every disk, the new disk 2 too" '"not_found":\[\],' web 18080
expect_refused "stopping again says so" "already stopped" paritas stop
expect_refused "commands that start the array refuse meanwhile" "paritas stop --exit" \
  paritas check $NEW
expect_ok "shares are refused while stopped" "start it first" api /api/share '{"name":"x"}'
expect_ok "start from the web" "starting the array" api /api/start '{}'
for i in $(seq 1 60); do web 18080 | grep -q '"running":true' && break; sleep 1; done
wait_devices
sleep 1
[ "$(sha256sum < /mnt/disk2/blob)" = "$sum2" ] && pass "starting mounted the disks again" \
  || fail "not mounted after starting"
(cd /mnt/user && sha256sum --quiet -c /tmp/ft-share.sha256) \
  && pass "and the shares" || fail "shares not mounted after starting"
if [ -n "$smbconf" ] && command -v smbd > /dev/null; then
  expect_ok "and shared them over SMB again" "file 1" smbclient -N //127.0.0.1/media -c ls
fi
expect_refused "starting a running array is refused" "already running" paritas start
expect_ok "stop from the shell" "^stopped$" paritas stop
# Disk 3 vanishes while stopped: a start is refused until it is back.
table3=$(dmsetup table ftd3)
dmsetup remove ftd3
expect_refused "a start with a disk not found is refused" "disk 3 not found" paritas start
expect_ok "the web shows it not found" '"not_found":\["disk 3"\]' web 18080
echo "$table3" | dmsetup create ftd3
udevadm settle
expect_ok "start from the shell once it is back" "started array" paritas start
expect_ok "stop and end the server" "^stopped$" paritas stop --exit
pgrep -f '^paritas serve' > /dev/null && fail "the server is still running" \
  || pass "the server ended"
kill $webpid
expect_ok "parity is consistent" " 0 mismatched" paritas check $NEW

# The systemd unit, for this array only.
mkdir -p /run/systemd/system/paritas.service.d
cp "$here/../../contrib/systemd/paritas.service" "$here/../../contrib/systemd/paritas-web.service" \
  /run/systemd/system/
mkdir -p /run/systemd/system/paritas-web.service.d
printf '[Service]\nExecStart=\nExecStart=%s web --listen 127.0.0.1:18081\n' "$(command -v paritas)" \
  > /run/systemd/system/paritas-web.service.d/test.conf
printf '[Service]\nExecStart=\nExecStart=%s serve --wait 5 --shares-file %s %s\n' \
  "$(command -v paritas)" "$shares" "$NEW" \
  > /run/systemd/system/paritas.service.d/test.conf
systemctl daemon-reload
systemctl start paritas
wait_devices
expect_ok "status from the service" "served by process" paritas status
sleep 1
[ "$(sha256sum < /mnt/disk2/blob)" = "$sum2" ] && pass "the service mounted the disks at start" \
  || fail "not mounted by the service"
(cd /mnt/user && sha256sum --quiet -c /tmp/ft-share.sha256) \
  && pass "the service mounted the shares at start" || fail "shares not mounted by the service"
systemctl start paritas-web
sleep 1
expect_ok "the sandboxed web service shows the array" '"running":true' web 18081
# Over HTTPS from the network, with the certificate it made for itself.
cert=/var/lib/paritas/web-cert.pem
rm -f $cert /var/lib/paritas/web-key.pem
printf '[Service]\nExecStart=\nExecStart=%s web --listen 0.0.0.0:18443\n' "$(command -v paritas)" \
  > /run/systemd/system/paritas-web.service.d/test.conf
systemctl daemon-reload
systemctl restart paritas-web
sleep 2
expect_ok "the web service made a certificate" "BEGIN CERTIFICATE" cat $cert
fp=$(journalctl -u paritas-web -n 20 --no-pager | sed -n 's/.*fingerprint (SHA-256): //p' | tail -1)
real=$(openssl x509 -in $cert -noout -fingerprint -sha256 | cut -d= -f2)
[ -n "$fp" ] && [ "$fp" = "$real" ] && pass "it logs the certificate's fingerprint" \
  || fail "fingerprint '$fp' is not '$real'"
expect_ok "HTTPS shows the array, the certificate checking out" '"login_allowed":true' \
  curl -sS --cacert $cert --resolve "$(hostname):18443:127.0.0.1" \
  "https://$(hostname):18443/api/session"
expect_ok "plain HTTP is sent to HTTPS" "308" \
  curl -sS -o /dev/null -w '%{http_code}' http://127.0.0.1:18443/
systemctl stop paritas-web
systemctl stop paritas
[ "$(systemctl is-active paritas)" = inactive ] && pass "the service stopped" || fail "service"
findmnt /mnt/disk2 > /dev/null || findmnt /mnt/user > /dev/null \
  && fail "the service left disks or shares mounted" || pass "the service unmounted the disks and shares"
expect_ok "the service stopped the array cleanly" "stopped    cleanly" paritas status $NEW
rm -rf /run/systemd/system/paritas.service /run/systemd/system/paritas.service.d \
  /run/systemd/system/paritas-web.service /run/systemd/system/paritas-web.service.d
rm -f $cert /var/lib/paritas/web-key.pem
systemctl daemon-reload
