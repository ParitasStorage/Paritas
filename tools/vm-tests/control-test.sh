#!/bin/sh
# Drives a running `paritas serve` through its control socket and the web
# interface: live status, refusing a second start, formatting disks from the
# shell and the web (mounted at /mnt/disk<N>), refusing to stop while a
# filesystem is mounted elsewhere or in use, sharing over SMB and NFS (with
# a test user, if Samba and the NFS server are installed), logging in to the web
# interface, listing disks and replacing a disk that failed under the server
# from it (rebuilt in the background, its files intact), and stopping (which
# unmounts the disks). Notifications are checked throughout: kept, and sent
# by email and to push services and webhooks caught by notify-sink.py, as
# are a disk's details and self-tests (refused: these disks have no SMART).
# Then runs the same array and web interface under
# their systemd units (mounting the disks at start), installed in /run only
# (gone at reboot) and removed at the end.
# Run as root after setup-dm-array.sh.
set -e
# The arrays of the machine it runs on have numbers of their own.
export PARITAS_TEST_ALONE=1
here=$(dirname "$0")
DEVS="/dev/mapper/ftp1 /dev/mapper/ftp2 /dev/mapper/ftd1 /dev/mapper/ftd2 /dev/mapper/ftd3"
NEW="/dev/mapper/ftp1 /dev/mapper/ftp2 /dev/mapper/ftd1 /dev/mapper/ftn2 /dev/mapper/ftd3"
log=/tmp/ft-serve.log
shares=/tmp/ft-shares.json
rm -f $shares
out=/tmp/ft-out.txt
notify=/tmp/ft-notify.json
state=/tmp/ft-state
sink=/tmp/ft-sink.log
rm -rf $notify $state $sink
pkill -f notify-sink.py 2> /dev/null || true
python3 "$here/notify-sink.py" 18099 18025 $sink > /dev/null 2>&1 < /dev/null &
sinkpid=$!
trap 'kill $sinkpid 2> /dev/null || true' EXIT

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
# web PORT: the array's state from the web interface on PORT, logging in
# first if needed (nothing is shown without a login).
web() {
  wj=/tmp/ft-web-$1.jar
  curl -sf -b $wj -H 'Host: localhost' "http://127.0.0.1:$1/api/status" && return
  curl -sf -c $wj -H 'Host: localhost' -H 'Content-Type: application/json' \
    -d '{"password":"vm test password"}' "http://127.0.0.1:$1/api/login" > /dev/null \
    && curl -sf -b $wj -H 'Host: localhost' "http://127.0.0.1:$1/api/status"
}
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

setsid nohup paritas serve --wait 5 --shares-file $shares --notify-file $notify --state-dir $state \
  $DEVS > $log 2>&1 < /dev/null &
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
rm -f $pwfile $jar /tmp/ft-web-*.jar
expect_refused "a short web password is refused" "at least 8" \
  sh -c "echo short | paritas web-password --stdin --password-file $pwfile"
expect_ok "set the web password" "password set" \
  sh -c "echo 'vm test password' | paritas web-password --stdin --password-file $pwfile"
[ "$(stat -c %a $pwfile)" = 600 ] && pass "the password file is private" || fail "password file mode"
setsid nohup paritas web --listen 127.0.0.1:18080 --password-file $pwfile \
  > /tmp/ft-web.log 2>&1 < /dev/null &
webpid=$!
sleep 1
expect_ok "without a login the web interface shows nothing" "401" \
  curl -s -o /dev/null -w '%{http_code}' -H 'Host: localhost' http://127.0.0.1:18080/api/status
expect_ok "not even the shares" "401" \
  curl -s -o /dev/null -w '%{http_code}' -H 'Host: localhost' http://127.0.0.1:18080/api/shares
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

# Notifications: kept by the server, and sent to notify-sink.py.
# told PATTERN: waits up to 30 s for a notification matching PATTERN.
told() {
  for i in $(seq 1 30); do
    paritas notify list > $out
    grep -q "$1" $out && return 0
    sleep 1
  done
  return 1
}
# sent N PATTERN: waits up to 10 s for N deliveries matching PATTERN.
sent() {
  for i in $(seq 1 10); do
    [ "$(grep -c "$2" $sink)" -ge "$1" ] && return 0
    sleep 1
  done
  return 1
}
told "The array started" && pass "the start is told" || fail "no start notification"
expect_ok "send to a webhook" "settings saved" \
  paritas notify push add webhook --url http://127.0.0.1:18099/hook --level info
expect_ok "and to ntfy" "settings saved" \
  paritas notify push add ntfy --url http://127.0.0.1:18099/ntfy/alerts --level warning
expect_ok "and to Gotify, its token read from standard input" "settings saved" \
  sh -c "echo gotify-secret-1 | paritas notify push add gotify --url http://127.0.0.1:18099/gotify --token - --level alert"
expect_ok "and by email" "settings saved" \
  paritas notify email --server 127.0.0.1 --port 18025 --security none \
  --from 'Paritas <nas@example.com>' --to admin@example.com,ops@example.com --level info
expect_refused "an ntfy address without a topic is refused" "end with the topic" \
  paritas notify push add ntfy --url https://ntfy.sh/
expect_ok "the settings are shown" "push 3: Gotify (127.0.0.1:18099), alert and up" paritas notify show
paritas notify show > $out
grep -q gotify-secret-1 $out && fail "the token is shown" || pass "the token is not shown"
grep -q gotify-secret-1 $notify && [ "$(stat -c %a $notify)" = 600 ] \
  && pass "it is kept, readable by root only" || fail "the settings file"
api /api/notify > $out
grep -q gotify-secret-1 $out && fail "the web shows the token" || pass "the web does not show it"
grep -q '"token":"\*\*\*\*\*\*\*\*"' $out && pass "the web shows that it is set" || fail "token not shown as set"
expect_ok "a test goes to every destination" \
  "test sent to email, webhook (127.0.0.1:18099), ntfy (127.0.0.1:18099/ntfy/alerts), Gotify (127.0.0.1:18099)" \
  paritas notify test
sent 4 "Test notification" && pass "all four received it" || fail "test deliveries: $(cat $sink)"
grep -q '"topic":"alerts"' $sink && pass "ntfy got its topic" || fail "ntfy topic"
grep -qi "X-Gotify-Key: gotify-secret-1" $sink && pass "Gotify got its token" || fail "gotify token"
grep -q "^Subject: \[$(hostname)\] Test notification" $sink && pass "the email names the server" \
  || fail "email subject"
grep -q "RCPT TO:<ops@example.com>" $sink && pass "and goes to each recipient" || fail "recipients"
expect_ok "the last sending is shown" "last sent" paritas notify show
expect_ok "a script makes a notification" "notification made" \
  paritas notify send --level warning "Backup finished" "All 3 jobs done"
sent 3 "Backup finished" && pass "sent to those taking warnings" || fail "script notification"
sleep 1
[ "$(grep -c "Backup finished" $sink)" = 3 ] && pass "but not to Gotify (alerts only)" \
  || fail "Gotify got a warning"
expect_ok "it is listed, unread" "Backup finished  (unread)" paritas notify list
expect_ok "the web lists it" '"subject":"Backup finished"' api /api/notifications
expect_ok "mark them read" "marked read" paritas notify read
expect_ok "none unread" "no notifications unread" paritas notify list --unread
# A disk's details and self-tests: these disks have no SMART.
if command -v smartctl > /dev/null; then
  expect_ok "smart show reads a disk" "self-tests: " paritas smart show disk1
  expect_refused "a self-test on a disk without SMART is refused" "disk 1: " paritas smart test disk1
  expect_ok "the web shows a disk's page" '"name":"disk 1"' api /api/disk/disk1
  expect_ok "a member the array lacks is refused" "bad member" api /api/disk/disk0
fi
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
expect_ok "the web lists the shares" '"name":"media"' api /api/shares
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
# A share with files is removed with them only when asked; a file outside
# it (on the same disks) is untouched.
paritas share set scratch > /dev/null
echo gone > /mnt/user/scratch/a && mkdir -p /mnt/disk2/scratch && echo gone > /mnt/disk2/scratch/b
echo kept > /mnt/disk1/outside-scratch
expect_refused "a share with files needs --delete-files" "not empty" paritas share remove scratch
expect_ok "a share is removed with its files" "with its files on 2 disks" \
  paritas share remove scratch --delete-files
[ ! -e /mnt/disk1/scratch ] && [ ! -e /mnt/disk2/scratch ] && [ ! -e /mnt/user/scratch ] \
  && [ "$(cat /mnt/disk1/outside-scratch)" = kept ] \
  && pass "its files are gone from every disk, and nothing else" || fail "share files left, or too much removed"
rm -f /mnt/disk1/outside-scratch
expect_ok "a share name cannot reach outside the disks" "cannot be a share name" \
  api /api/share/remove '{"name":"../disk2","delete_files":true}'

# The file browser, through the web interface: every path stays inside its
# place, nothing is overwritten, uploads and downloads stream whole, and a
# move between disks copies, checks and only then deletes.
# jobs_done: waits up to 30 s for the file jobs to end.
jobs_done() {
  for i in $(seq 1 30); do
    api /api/files/jobs | grep -q '"state":"running"' || return 0
    sleep 1
  done
  return 1
}
expect_ok "the places to browse are listed" '"place":"share/media"' api /api/files/roots
expect_ok "with the array's disks" '"place":"disk/2"' api /api/files/roots
expect_ok "a share's folder is listed" '"name":"file 1"' api '/api/files/list?place=share%2Fmedia&path='
expect_ok "a disk's folder too" '"name":"media"' api '/api/files/list?place=disk/1&path='
expect_ok "a path out of the place is refused" '"error"' \
  api '/api/files/list?place=share/media&path=../../etc'
ln -s /etc /mnt/disk1/backup/escape
expect_ok "a link out of the place is not followed" '"error"' \
  api '/api/files/list?place=share/backup&path=escape'
expect_ok "nor read through" '"error"' \
  api '/api/files/download?place=share/backup&path=escape/passwd'
rm /mnt/disk1/backup/escape
expect_ok "make a folder" "made" api /api/files/folder '{"place":"share/media","path":"","name":"fb"}'
expect_ok "a folder's name taken is refused" "error" \
  api /api/files/folder '{"place":"share/media","path":"","name":"fb"}'
owner=$(stat -c %U:%G /mnt/user/media)
[ "$(stat -c %U:%G /mnt/user/media/fb)" = "$owner" ] && pass "it gets the share's owner" \
  || fail "folder owner $(stat -c %U:%G /mnt/user/media/fb), not $owner"
expect_ok "a disk's share folder is not renamed" "error" \
  api /api/files/rename '{"place":"disk/1","path":"media","name":"other"}'
head -c 20M /dev/urandom > /tmp/ft-up.bin
upsum=$(sha256sum < /tmp/ft-up.bin)
up() {
  curl -s -b $jar -H 'Host: localhost' -H 'Origin: http://localhost' -H "X-Paritas-CSRF: $csrf" \
    -H 'Content-Type: application/octet-stream' --data-binary @/tmp/ft-up.bin \
    "http://127.0.0.1:18080/api/files/upload?place=share%2Fmedia&path=fb&name=$1&conflict=${2:-refuse}"
}
# up_to PLACE PATH NAME: uploads /tmp/ft-up.bin there.
up_to() {
  curl -s -b $jar -H 'Host: localhost' -H 'Origin: http://localhost' -H "X-Paritas-CSRF: $csrf" \
    -H 'Content-Type: application/octet-stream' --data-binary @/tmp/ft-up.bin \
    "http://127.0.0.1:18080/api/files/upload?place=$1&path=$2&name=$3"
}
expect_ok "upload a file into a new folder" '"name":"up.bin"' up 'in%2Fup.bin'
[ "$(sha256sum < /mnt/user/media/fb/in/up.bin)" = "$upsum" ] && pass "it arrives whole" \
  || fail "uploaded file differs"
[ "$(stat -c %U:%G /mnt/user/media/fb/in/up.bin)" = "$owner" ] && pass "owned as its folder" \
  || fail "upload owner"
expect_ok "an upload never overwrites" "error" up 'in%2Fup.bin'
expect_ok "but is kept beside when asked" '"name":"up (1).bin"' up 'in%2Fup.bin' keep-both
ls -a /mnt/user/media/fb/in | grep -q paritas-upload && fail "an upload's temporary file is left" \
  || pass "no temporary files are left"
# An upload goes in parts: an empty first one names it; one cut off is
# kept, and goes on from where the server's copy ends.
head -c 10M /dev/urandom > /tmp/ft-cut.bin
cutsum=$(sha256sum < /tmp/ft-cut.bin)
part() { # part OFFSET LENGTH [ID]
  tail -c +$(($1 + 1)) /tmp/ft-cut.bin | head -c $2 > /tmp/ft-part.bin
  curl -s -b $jar -H 'Host: localhost' -H 'Origin: http://localhost' -H "X-Paritas-CSRF: $csrf" \
    -H 'Content-Type: application/octet-stream' --data-binary @/tmp/ft-part.bin \
    "http://127.0.0.1:18080/api/files/upload?place=share%2Fmedia&path=fb&name=cut.bin&size=10485760&offset=$1${3:+&id=$3}"
}
upid=$(part 0 0 | python3 -c 'import json,sys; print(json.load(sys.stdin)["id"])')
[ -n "$upid" ] && pass "an upload is named by an empty first part" || fail "no upload id"
python3 - "$csrf" "$upid" << 'EOF2'
import socket, sys, time
s = socket.create_connection(("127.0.0.1", 18080))
cookie = [l.split("\t") for l in open("/tmp/ft-web.jar") if "paritas_session" in l][0]
s.sendall(("POST /api/files/upload?place=share%2Fmedia&path=fb&name=cut.bin&size=10485760&offset=0&id="
           + sys.argv[2] + " HTTP/1.1\r\n"
           "Host: localhost\r\nOrigin: http://localhost\r\nX-Paritas-CSRF: " + sys.argv[1] + "\r\n"
           "Cookie: paritas_session=" + cookie[6].strip() + "\r\n"
           "Content-Length: 10485760\r\n\r\n").encode() + open("/tmp/ft-cut.bin", "rb").read(300000))
time.sleep(1)
s.close()
EOF2
sleep 2
got=$(api "/api/files/upload?place=share%2Fmedia&id=$upid" | python3 -c 'import json,sys; print(json.load(sys.stdin)["received"])')
[ "$got" -gt 0 ] && [ "$got" -le 300000 ] && [ ! -e /mnt/user/media/fb/cut.bin ] \
  && pass "an upload cut off is kept, unnamed ($got bytes)" || fail "cut-off upload: $got"
expect_ok "a part not where the upload ends is refused, saying where it does" "\"received\":$got" \
  part 0 1000 "$upid"
expect_ok "the rest finishes it" '"name":"cut.bin"' part "$got" $((10485760 - got)) "$upid"
[ "$(sha256sum < /mnt/user/media/fb/cut.bin)" = "$cutsum" ] && pass "resumed whole" \
  || fail "resumed upload differs"
upid=$(part 0 0 | python3 -c 'import json,sys; print(json.load(sys.stdin)["id"])')
expect_ok "an upload not finished can be removed" "removed" \
  api /api/files/upload/abort "{\"place\":\"share/media\",\"id\":\"$upid\"}"
ls -a /mnt/user/media/fb | grep -q paritas-upload && fail "an upload's file is left" \
  || pass "and leaves nothing"
rm -f /tmp/ft-cut.bin /tmp/ft-part.bin
curl -s -b $jar -H 'Host: localhost' -D /tmp/ft-head.txt -o /tmp/ft-down.bin \
  'http://127.0.0.1:18080/api/files/download?place=share%2Fmedia&path=fb%2Fin%2Fup%20(1).bin'
[ "$(sha256sum < /tmp/ft-down.bin)" = "$upsum" ] && pass "download it whole" || fail "download differs"
grep -qi "^content-disposition: attachment; filename=\"up (1).bin\"" /tmp/ft-head.txt \
  && pass "saved under its name" || fail "download headers: $(cat /tmp/ft-head.txt)"
expect_ok "a folder is not downloaded" "error" api '/api/files/download?place=share/media&path=fb'
expect_ok "copy into another share" "job" api /api/files/op \
  '{"op":{"kind":"copy","place":"share/media","items":["fb/in"],"to_place":"share/backup","to_path":""}}'
jobs_done && pass "the copy ends" || fail "copy still running"
[ "$(sha256sum < /mnt/user/backup/in/up.bin)" = "$upsum" ] && [ -f /mnt/user/media/fb/in/up.bin ] \
  && pass "copied whole, the original kept" || fail "copy"
expect_ok "a copy onto a name taken is refused, naming it" "taken where they go: in" api /api/files/op \
  '{"op":{"kind":"copy","place":"share/media","items":["fb/in"],"to_place":"share/backup","to_path":""}}'
expect_ok "a folder is not copied into itself" "inside itself" api /api/files/op \
  '{"op":{"kind":"copy","place":"share/media","items":["fb"],"to_path":"fb/in"}}'
# A move between two disks (two filesystems) copies, then deletes.
mkdir -p /mnt/disk2/media/fbmove/deep && cp /tmp/ft-up.bin /mnt/disk2/media/fbmove/deep/a.bin
ln -s a.bin /mnt/disk2/media/fbmove/deep/link
expect_ok "move a folder to another disk" "job" api /api/files/op \
  '{"op":{"kind":"move","place":"disk/2","items":["media/fbmove"],"to_place":"disk/1","to_path":"media"}}'
jobs_done && pass "the move ends" || fail "move still running"
[ "$(sha256sum < /mnt/disk1/media/fbmove/deep/a.bin)" = "$upsum" ] \
  && [ "$(readlink /mnt/disk1/media/fbmove/deep/link)" = a.bin ] && [ ! -e /mnt/disk2/media/fbmove ] \
  && pass "moved whole, links kept, the original gone" || fail "move between disks"
expect_ok "the job says so" '"state":"done"' api /api/files/jobs
expect_ok "delete them" "job" api /api/files/op \
  '{"op":{"kind":"delete","place":"share/media","items":["fb","fbmove"]}}'
jobs_done && [ ! -e /mnt/user/media/fb ] && [ ! -e /mnt/disk1/media/fbmove ] \
  && pass "deleted" || fail "delete"
expect_ok "delete the copy" "job" api /api/files/op \
  '{"op":{"kind":"delete","place":"share/backup","items":["in"]}}'
jobs_done && [ ! -e /mnt/user/backup/in ] && pass "and the copy" || fail "delete the copy"
expect_ok "a share itself is not deleted" "error" api /api/files/op \
  '{"op":{"kind":"delete","place":"share/backup","items":[""]}}'
# Undo: a deletion goes to a trash on the disk, put back by undoing it; a
# rename, a move between disks and a copy are undone too.
lastjob() { # lastjob PREFIX: the newest job whose description starts so
  api /api/files/jobs | python3 -c 'import json,sys; print(next(j["id"] for j in json.load(sys.stdin)["jobs"] if j["what"].startswith(sys.argv[1])))' "$1"
}
mkdir -p /mnt/user/media/fbundo && echo one > /mnt/user/media/fbundo/one.txt
expect_ok "delete, to undo" "kept\|job" api /api/files/op \
  '{"op":{"kind":"delete","place":"share/media","items":["fbundo"]}}'
jobs_done && [ ! -e /mnt/user/media/fbundo ] && ls -d /mnt/disk*/.paritas-trash/*/0/fbundo > /dev/null 2>&1 \
  && pass "gone from the share, kept in its disk's trash" || fail "delete to the trash"
api '/api/files/list?place=disk/1&path=' | grep -q paritas-trash && fail "the trash is listed" \
  || pass "the trash is not listed"
expect_ok "nor opened" '"error"' api '/api/files/list?place=disk/1&path=.paritas-trash'
grep -q '"undo"' $state/file-browser.json && pass "the jobs are kept in the state folder" \
  || fail "no file-browser.json"
id=$(lastjob "Deleting fbundo")
expect_ok "undo it" "job" api /api/files/undo "{\"id\":$id}"
jobs_done && [ "$(cat /mnt/user/media/fbundo/one.txt)" = one ] && pass "it is back" || fail "undo a deletion"
expect_ok "a job is undone once only" "cannot be undone" api /api/files/undo "{\"id\":$id}"
expect_ok "rename" "renamed" api /api/files/rename \
  '{"place":"share/media","path":"fbundo/one.txt","name":"two.txt"}'
expect_ok "undo the rename" "job" api /api/files/undo "{\"id\":$(lastjob 'Renaming one.txt')}"
jobs_done && [ -f /mnt/user/media/fbundo/one.txt ] && [ ! -e /mnt/user/media/fbundo/two.txt ] \
  && pass "the old name is back" || fail "undo a rename"
from=$(ls -d /mnt/disk*/media/fbundo | head -1 | sed 's|/mnt/disk\([0-9]*\)/.*|\1|')
to=$((3 - from))
expect_ok "a share's file says which disk holds it" "\"place\":\"disk/$from\"" \
  api '/api/files/where?place=share/media&path=fbundo/one.txt'
expect_ok "move it to the other disk" "job" api /api/files/op \
  "{\"op\":{\"kind\":\"move\",\"place\":\"disk/$from\",\"items\":[\"media/fbundo\"],\"to_place\":\"disk/$to\",\"to_path\":\"media\"}}"
jobs_done && [ -f /mnt/disk$to/media/fbundo/one.txt ] && pass "moved" || fail "move"
expect_ok "undo the move" "job" api /api/files/undo "{\"id\":$(lastjob 'Moving 1 item')}"
jobs_done && [ -f /mnt/disk$from/media/fbundo/one.txt ] && [ ! -e /mnt/disk$to/media/fbundo ] \
  && pass "back on its disk" || fail "undo a move between disks"
expect_ok "copy it" "job" api /api/files/op \
  '{"op":{"kind":"copy","place":"share/media","items":["fbundo"],"to_place":"share/backup","to_path":""}}'
jobs_done
expect_ok "undo the copy" "job" api /api/files/undo "{\"id\":$(lastjob 'Copying 1 item to backup')}"
jobs_done && [ ! -e /mnt/user/backup/fbundo ] && [ -f /mnt/user/media/fbundo/one.txt ] \
  && pass "the copy is gone, the original kept" || fail "undo a copy"
# On an array disk: nothing at its top, and no name another disk has in the
# same folder of the share (the share would show only one).
echo on-1 > /mnt/disk1/media/fbdup.txt
expect_ok "a folder at a disk's top is refused" "holds the shares' folders" \
  api /api/files/folder '{"place":"disk/2","path":"","name":"newshare"}'
expect_ok "a name another disk has is refused" "Disk 1 has" \
  api /api/files/folder '{"place":"disk/2","path":"media","name":"fbdup.txt"}'
echo x > /tmp/ft-up.bin
expect_ok "an upload of it too" "Disk 1 has that name" up_to disk%2F2 media fbdup.txt
expect_ok "and an upload to a disk's top" "holds the shares' folders" up_to disk%2F2 "" x.txt
mkdir -p /mnt/disk2/media/fbcp && echo x > /mnt/disk2/media/fbcp/fbdup.txt
expect_ok "a copy onto a name on another disk is refused" "fbdup.txt (on Disk 1)" api /api/files/op \
  '{"op":{"kind":"copy","place":"disk/2","items":["media/fbcp/fbdup.txt"],"to_place":"disk/2","to_path":"media"}}'
expect_ok "kept beside when asked" "job" api /api/files/op \
  '{"op":{"kind":"copy","place":"disk/2","items":["media/fbcp/fbdup.txt"],"to_place":"disk/2","to_path":"media","conflict":"keep-both"}}'
jobs_done && [ -f "/mnt/disk2/media/fbdup (1).txt" ] && [ ! -e /mnt/disk2/media/fbdup.txt ] \
  && pass "under a name no disk has" || fail "keep both across disks"
rm -rf /mnt/disk1/media/fbdup.txt /mnt/disk2/media/fbcp "/mnt/disk2/media/fbdup (1).txt"
# A folder downloads as a zip, made as it is sent.
head -c 5M /dev/urandom > /mnt/user/media/fbundo/big.bin
bigsum=$(sha256sum < /mnt/user/media/fbundo/big.bin)
curl -s -b $jar -H 'Host: localhost' -D /tmp/ft-head.txt -o /tmp/ft.zip \
  'http://127.0.0.1:18080/api/files/zip?place=share%2Fmedia&item=fbundo'
python3 - "$bigsum" << 'EOF2' && pass "a folder downloads as a zip, whole" || fail "zip download"
import hashlib, sys, zipfile
z = zipfile.ZipFile("/tmp/ft.zip")
assert z.testzip() is None
assert sorted(z.namelist()) == ["fbundo/", "fbundo/big.bin", "fbundo/one.txt"], z.namelist()
assert hashlib.sha256(z.read("fbundo/big.bin")).hexdigest() + "  -" == sys.argv[1]
assert z.read("fbundo/one.txt") == b"one\n"
EOF2
grep -qi '^content-disposition: attachment; filename="fbundo.zip"' /tmp/ft-head.txt \
  && pass "named after the folder" || fail "zip headers: $(cat /tmp/ft-head.txt)"
# A download from a URL, by the server, as a job.
mkdir -p /tmp/ft-srv && cp /mnt/user/media/fbundo/big.bin "/tmp/ft-srv/got it.bin"
(cd /tmp/ft-srv && exec python3 -m http.server 18097 --bind 127.0.0.1) > /dev/null 2>&1 &
srvpid=$!
sleep 1
expect_ok "download from a URL" "Downloading got it.bin" api /api/files/fetch \
  '{"place":"share/media","path":"fbundo","url":"http://127.0.0.1:18097/got%20it.bin"}'
jobs_done && [ "$(sha256sum < "/mnt/user/media/fbundo/got it.bin")" = "$bigsum" ] \
  && pass "it arrives whole, named from the URL" || { api /api/files/jobs; fail "download from a URL"; }
expect_ok "only http and https" "http:// or https://" api /api/files/fetch \
  '{"place":"share/media","path":"fbundo","url":"file:///etc/passwd"}'
expect_ok "a URL that fails ends the job, keeping nothing" "job" api /api/files/fetch \
  '{"place":"share/media","path":"fbundo","url":"http://127.0.0.1:18097/missing.bin"}'
jobs_done && api /api/files/jobs | grep -q '"state":"failed"' && ! ls -a /mnt/user/media/fbundo | grep -q paritas-upload \
  && pass "it fails cleanly" || fail "a failed download"
kill $srvpid; rm -rf /tmp/ft-srv
expect_ok "delete at once" "job" api /api/files/op \
  '{"op":{"kind":"delete","place":"share/media","items":["fbundo"],"permanent":true}}'
jobs_done && [ ! -e /mnt/user/media/fbundo ] && pass "deleted" || fail "permanent delete"
expect_ok "with nothing to undo" "cannot be undone" api /api/files/undo "{\"id\":$(lastjob 'Deleting fbundo')}"
# The trash is emptied once nothing can be undone with it.
mkdir -p /mnt/disk1/.paritas-trash/1-old/0 && touch -d '1 hour ago' /mnt/disk1/.paritas-trash/1-old
for i in $(seq 1 45); do [ -e /mnt/disk1/.paritas-trash/1-old ] || break; sleep 1; done
[ ! -e /mnt/disk1/.paritas-trash/1-old ] && pass "an old trash is emptied" || fail "trash kept"
# A disk image is written to the dev VM's spare test disk (only that disk,
# only if it exists, never the disk holding /), then mounted to browse.
spare=$(readlink -f /dev/testdisk/spare1 2> /dev/null || true)
rootdisk=/dev/$(lsblk -no PKNAME "$(findmnt -no SOURCE /)" | head -1)
if [ -b "$spare" ] && [ "$spare" != "$rootdisk" ]; then
  truncate -s 64M /tmp/ft.img && mkfs.ext4 -q -L FTIMG /tmp/ft.img \
    && echo inside > /tmp/ft-hello.txt && debugfs -w -R "write /tmp/ft-hello.txt hello.txt" /tmp/ft.img > /dev/null 2>&1
  mkdir -p /mnt/user/media/fbimg && cp /tmp/ft.img /mnt/user/media/fbimg/ft.img
  img='"place":"share/media","path":"fbimg/ft.img"'
  expect_ok "an image is not written without the disk's name typed" "type the disk's name" \
    api /api/files/write "{$img,\"disk\":\"$spare\",\"confirm\":\"\"}"
  expect_ok "nor to an array's disk" "not an unassigned disk" \
    api /api/files/write "{$img,\"disk\":\"/dev/mapper/ftd1\",\"confirm\":\"/dev/mapper/ftd1\"}"
  expect_ok "write an image to the spare disk" "Writing ft.img" \
    api /api/files/write "{$img,\"disk\":\"$spare\",\"confirm\":\"$spare\"}"
  jobs_done && cmp -s -n 67108864 "$spare" /tmp/ft.img && pass "it is on the disk, byte for byte" \
    || fail "image write"
  udevadm settle
  expect_ok "mount it to browse" "mounted at /mnt/disks/FTIMG" api /api/disk/mount "{\"disk\":\"$spare\"}"
  expect_ok "an image is not written to a disk in use" "in use" \
    api /api/files/write "{$img,\"disk\":\"$spare\",\"confirm\":\"$spare\"}"
  expect_ok "its files are listed" '"name":"hello.txt"' api '/api/files/list?place=unassigned/FTIMG&path='
  rm -rf /tmp/ft.img /tmp/ft-hello.txt /mnt/user/media/fbimg
fi
rm -f /tmp/ft-up.bin /tmp/ft-down.bin /tmp/ft-head.txt /tmp/ft.zip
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
# Parity checks while serving: start, refuse a second, pause, resume from
# the web, and finish, told; then one finds parity corrupted behind the
# array's back, and one rewriting parity fixes it.
check_done() {
  for i in $(seq 1 120); do
    paritas status > $out 2>&1
    grep -q "^check      last finished" $out && return 0
    sleep 1
  done
  return 1
}
expect_ok "a parity check starts while serving" "parity check started" paritas check
expect_refused "a second check is refused" "already in progress" paritas check
expect_ok "the check pauses" "parity check paused" paritas check --pause
expect_ok "status shows it paused" "check .*(paused" paritas status
expect_ok "and resumes from the web" "parity check resumed" api /api/check '{"action":"resume"}'
check_done && pass "the check finishes with the shares up" || fail "the check did not finish"
grep -q "0 mismatched" $out && pass "and finds nothing wrong" || fail "mismatches on a sound array"
told "Parity check finished: no errors" && pass "a finished check is told" || fail "no check notification"
dd if=/dev/urandom of=/dev/mapper/ftp1 bs=4096 count=1 seek=$((17 * 256 + 100)) \
  oflag=direct conv=notrunc status=none
expect_ok "a reporting check starts" "parity check started" paritas check
check_done && grep -q " [1-9][0-9]* mismatched" $out && pass "it finds the corrupted parity" \
  || fail "the corruption was not found"
told "Parity check found" && pass "and it is an alert" || fail "no mismatch alert"
expect_ok "a check rewriting parity starts from the web" "rewriting parity" \
  api /api/check '{"action":"start","policy":"rewrite"}'
check_done || fail "the rewriting check did not finish"
expect_ok "a third check" "parity check started" paritas check
check_done && grep -q " 0 mismatched" $out && pass "parity is right again" || fail "parity still wrong"
expect_ok "checks are scheduled" "every 7 days" paritas check --every 7
expect_ok "and status says when" "next in 7 day" paritas status
expect_ok "the web lists the checks" '"outcome":"finished"' api /api/status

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
expect_ok "a check can be started meanwhile" "parity check started" paritas check
sleep 3
expect_ok "but it waits for disk 2, skipping nothing" "check      0.0% .*(waiting: disk 2 is not in use)" \
  paritas status
told "Disk 2 is missing" && pass "a missing disk is told" || fail "no missing-disk notification"
grep -q "The array is degraded: it can survive 1 more disk failure" $out \
  && pass "and the protection lost" || fail "no degraded notification"
sent 4 "Disk 2 is missing" && pass "an alert goes to every destination" || fail "alert deliveries"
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
  # Unplugged while mounted to browse (as the kernel sees a USB disk pulled
  # out): noticed, unmounted, and told.
  if findmnt /mnt/disks/FTIMG > /dev/null; then
    echo 1 > "/sys/block/${spare##*/}/device/delete"
    for i in $(seq 1 45); do findmnt /mnt/disks/FTIMG > /dev/null || break; sleep 1; done
    findmnt /mnt/disks/FTIMG > /dev/null && fail "a dead mount is left" \
      || pass "a disk unplugged while mounted to browse is unmounted"
    told "unplugged while mounted" && pass "and told" || fail "no notice of the unplugged disk"
    api /api/rescan '{}' > $out
    for i in $(seq 1 10); do [ -b /dev/testdisk/spare1 ] && break; sleep 1; done
    udevadm settle
    spare=$(readlink -f /dev/testdisk/spare1)
  fi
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
told "The array is fully protected again" && pass "the protection regained is told" \
  || fail "no protected-again notification"
# Its start may come and go between two looks: this rebuild takes a second.
grep -q "Disk 2 is rebuilt" $out && pass "and the rebuild's end" || fail "rebuild notification"
check_done && grep -q " 0 mismatched" $out && pass "the waiting check then goes on and finishes" \
  || fail "the waiting check"
api /api/status > $out
python3 -c 'import json, sys
print(json.load(open(sys.argv[1]))["status"]["parity_check"]["history"][0]["found"]["skipped"])' $out \
  | grep -qx 0 && pass "having skipped nothing" || fail "the check skipped regions"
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
# A stopped array's disk may be detached (only SCSI and SATA disks can be,
# so a device-mapper member gets that far and no further).
expect_refused "a stopped array's disk is not refused as a member" "only SCSI and SATA" \
  paritas detach /dev/mapper/ftd1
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
told "The array stopped" && pass "the stop is told" || fail "no stop notification"
expect_ok "notifications are kept while stopped" "Backup finished" paritas notify list
# Disk 1 written to while stopped, as if mounted in another computer
# (through a loop device at its data partition, parity not following):
# noticed at the next start, which rewrites parity from the data.
start1=$(sfdisk -J /dev/mapper/ftd1 | python3 -c 'import json, sys
t = json.load(sys.stdin)["partitiontable"]
print(t["partitions"][1]["start"] * t.get("sectorsize", 512))')
blockdev --setrw /dev/mapper/ftd1
loop=$(losetup -f --show -o "$start1" /dev/mapper/ftd1)
mkdir -p /mnt/ftelse
mount "$loop" /mnt/ftelse && head -c 3M /dev/urandom > /mnt/ftelse/elsewhere.bin \
  && sha256sum < /mnt/ftelse/elsewhere.bin > /tmp/ft-else.sum && umount /mnt/ftelse \
  && pass "disk 1 written to elsewhere while stopped" || fail "writing disk 1 elsewhere"
losetup -d "$loop"
expect_ok "start again" "started array" paritas start
told "Disk 1 was written to while the array was stopped" \
  && pass "the start notices it" || fail "a disk written to elsewhere went unnoticed"
for i in $(seq 1 120); do
  web 18080 | python3 -c 'import json, sys
c = json.load(sys.stdin)["status"]["parity_check"]
h = c.get("history") or [{}]
sys.exit(0 if c.get("running") is None and h[0].get("policy") == "rewrite" else 1)' && break
  sleep 1
done
web 18080 | python3 -c 'import json, sys
last = json.load(sys.stdin)["status"]["parity_check"]["history"][0]
assert last["policy"] == "rewrite", last
assert last["found"]["mismatched"] > 0, last' \
  && pass "and rewrites parity where it was written" || fail "no parity rewrite: $(web 18080)"
[ "$(sha256sum < /mnt/disk1/elsewhere.bin)" = "$(cat /tmp/ft-else.sum)" ] \
  && pass "what was written there is kept" || fail "the file written elsewhere"
rm -f /mnt/disk1/elsewhere.bin /tmp/ft-else.sum
expect_ok "stop again" "^stopped$" paritas stop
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
# Its own copy of the password, where its sandbox can read it.
install -m 600 $pwfile /var/lib/paritas/ft-web-password
printf '[Service]\nExecStart=\nExecStart=%s web --listen 127.0.0.1:18081 --password-file /var/lib/paritas/ft-web-password\n' "$(command -v paritas)" \
  > /run/systemd/system/paritas-web.service.d/test.conf
printf '[Service]\nExecStart=\nExecStart=%s serve --wait 5 --shares-file %s --notify-file %s --state-dir %s %s\n' \
  "$(command -v paritas)" "$shares" "$notify" "$state" "$NEW" \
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
# The disk mounted to browse before is mounted again at the start.
if [ -b /dev/testdisk/spare1 ] && [ "$(blkid -s LABEL -o value /dev/testdisk/spare1)" = FTIMG ]; then
  findmnt /mnt/disks/FTIMG > /dev/null && pass "a disk mounted to browse is mounted again at the start" \
    || fail "not mounted again"
  umount /mnt/disks/FTIMG && rmdir /mnt/disks/FTIMG
  wipefs -qa /dev/testdisk/spare1
fi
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
rm -f $cert /var/lib/paritas/web-key.pem /var/lib/paritas/ft-web-password
systemctl daemon-reload
rm -rf $notify $state $sink
