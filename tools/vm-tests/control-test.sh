#!/bin/sh
# Drives a running `paritas serve` through its control socket: live status,
# refusing a second start, refusing to stop while a filesystem is mounted,
# replacing a disk that failed under it (rebuilt in the background), and
# stopping, with the web interface's status API followed throughout. Then
# runs the same array and web interface under their systemd units, installed
# in /run only (gone at reboot) and removed at the end.
# Run as root after setup-dm-array.sh.
set -e
here=$(dirname "$0")
DEVS="/dev/mapper/ftp1 /dev/mapper/ftp2 /dev/mapper/ftd1 /dev/mapper/ftd2 /dev/mapper/ftd3"
NEW="/dev/mapper/ftp1 /dev/mapper/ftp2 /dev/mapper/ftd1 /dev/mapper/ftn2 /dev/mapper/ftd3"
log=/tmp/ft-serve.log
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
wait_devices() {
  for i in $(seq 1 60); do
    [ -b /dev/ublkb0 ] && [ -b /dev/ublkb1 ] && [ -b /dev/ublkb2 ] && break
    sleep 1
  done
  udevadm settle
}

setsid nohup paritas serve --wait 5 $DEVS > $log 2>&1 < /dev/null &
wait_devices
expect_ok "status is live" "served by process" paritas status
setsid nohup paritas web --listen 127.0.0.1:18080 > /tmp/ft-web.log 2>&1 < /dev/null &
webpid=$!
sleep 1
expect_ok "the web interface shows the array" '"running":true' web 18080
expect_ok "the web interface serves the page" "app.js" curl -sf -H 'Host: localhost' http://127.0.0.1:18080/
expect_refused "the web interface refuses other host names" "403" \
  curl -sf -o /dev/null -w '%{http_code}' -H 'Host: evil.example' http://127.0.0.1:18080/api/status
expect_refused "starting the array again is refused" "stop it first" paritas run $DEVS
expect_refused "a second server is refused" "stop it first" paritas serve $DEVS

mkfs.ext4 -q -F /dev/ublkb0
mkdir -p /mnt/ft0
mount /dev/ublkb0 /mnt/ft0
head -c 50M /dev/urandom > /mnt/ft0/blob
sync
sum=$(sha256sum < /mnt/ft0/blob)
expect_refused "stop is refused while mounted" "mounted on /mnt/ft0" paritas stop

# Disk 2 fails under the server; replace it while serving.
sh "$here/fail-disk.sh" ftd2 > /dev/null
dd if=/dev/ublkb1 of=/dev/null bs=1M count=8 iflag=direct 2> /dev/null
expect_ok "disk 2 is emulated after failing" "emulated from parity" paritas status
dmsetup remove ftn2 2> /dev/null || true
truncate -s 450M /dev/shm/ft/ftn2
loop=$(losetup -f --show /dev/shm/ft/ftn2)
echo "0 $(blockdev --getsz "$loop") linear $loop 0" | dmsetup create ftn2
expect_refused "a disk with data is refused" "pass --force" paritas replace disk2 /dev/mapper/ftd1
expect_ok "replace while serving" "rebuilding in the background" paritas replace disk2 /dev/mapper/ftn2
expect_ok "the web interface shows the rebuild" '"state":"rebuilding"' web 18080
for i in $(seq 1 120); do
  paritas status > $out
  grep -q rebuilding $out || break
  sleep 1
done
grep -q "can survive 2 more" $out && pass "the rebuild finished in the background" || fail "rebuild"
echo 3 > /proc/sys/vm/drop_caches
[ "$(sha256sum < /mnt/ft0/blob)" = "$sum" ] && pass "the file verifies" || fail "file"
umount /mnt/ft0
expect_ok "stop" "^stopped$" paritas stop
expect_ok "the web interface shows the array stopped" '"running":false' web 18080
kill $webpid
pgrep -f '^paritas serve' > /dev/null && fail "the server is still running"
expect_ok "stopped cleanly" "stopped    cleanly" paritas status $NEW
expect_ok "parity is consistent" " 0 mismatched" paritas check $NEW

# The systemd unit, for this array only.
mkdir -p /run/systemd/system/paritas.service.d
cp "$here/../../contrib/systemd/paritas.service" "$here/../../contrib/systemd/paritas-web.service" \
  /run/systemd/system/
mkdir -p /run/systemd/system/paritas-web.service.d
printf '[Service]\nExecStart=\nExecStart=%s web --listen 127.0.0.1:18081\n' "$(command -v paritas)" \
  > /run/systemd/system/paritas-web.service.d/test.conf
printf '[Service]\nExecStart=\nExecStart=%s serve --wait 5 %s\n' "$(command -v paritas)" "$NEW" \
  > /run/systemd/system/paritas.service.d/test.conf
systemctl daemon-reload
systemctl start paritas
wait_devices
expect_ok "status from the service" "served by process" paritas status
systemctl start paritas-web
sleep 1
expect_ok "the sandboxed web service shows the array" '"running":true' web 18081
systemctl stop paritas-web
systemctl stop paritas
[ "$(systemctl is-active paritas)" = inactive ] && pass "the service stopped" || fail "service"
expect_ok "the service stopped the array cleanly" "stopped    cleanly" paritas status $NEW
rm -rf /run/systemd/system/paritas.service /run/systemd/system/paritas.service.d \
  /run/systemd/system/paritas-web.service /run/systemd/system/paritas-web.service.d
systemctl daemon-reload
