#!/bin/sh
# The diagnostics report and the Hardware pages, on a running server with
# personal details planted: a share and a user with made-up personal
# names, a file named after a family event, and a kernel message and a
# system log warning holding an IP address, an e-mail address, a
# password and a serial number. The report, from the shell and from the
# web interface, must list the array, the hardware and the logs, and hold
# none of them, nor the VM's host name, IP or MAC addresses, or its disks'
# serial numbers. Then the report again with paritas serve stopped.
#
# Run as root after setup-dm-array.sh, with nothing else serving it. Needs
# Samba (for the user) and curl. About a minute.
set -e
# The arrays of the machine it runs on have numbers of their own.
export PARITAS_TEST_ALONE=1
here=$(dirname "$0")
log=/tmp/diag-serve.log
out=/tmp/diag-test.out
report=/tmp/diag-test-report.txt
fails=0
pass() { echo "PASS: $1"; }
fail() { echo "FAIL: $1"; fails=$((fails + 1)); }
expect_ok() {
  what=$1; pattern=$2; shift 2
  if "$@" > $out 2>&1 && grep -q -- "$pattern" $out; then pass "$what"; else fail "$what"; sed 's/^/    /' $out; fi
}
# leaves FILE WHAT: none of the planted or the VM's own details in FILE.
leaves() {
  file=$1 what=$2 found=
  for s in $secrets; do
    grep -qiF -- "$s" "$file" && found="$found $s"
  done
  if [ -z "$found" ]; then pass "$what"; else fail "$what: left in:$found"; grep -niF -e "${found# }" "$file" | head -5 | sed 's/^/    /'; fi
}
DEVS="/dev/mapper/ftp1 /dev/mapper/ftp2 /dev/mapper/ftd1 /dev/mapper/ftd2 /dev/mapper/ftd3"
shares=/tmp/diag-shares.json
pwfile=/tmp/diag-web-password
jar=/tmp/diag-web.jar
rm -rf $shares /tmp/diag-state $pwfile $jar $report
cleanup() {
  [ -n "${webpid:-}" ] && kill $webpid 2> /dev/null || true
  paritas user remove janedoe > /dev/null 2>&1 || true
  userdel janedoe 2> /dev/null || true
  paritas stop --exit > /dev/null 2>&1 || true
}
trap cleanup EXIT

setsid nohup paritas serve --shares-file $shares --smb-conf /tmp/diag-smb.conf \
  --exports /tmp/diag-exports --state-dir /tmp/diag-state $DEVS > $log 2>&1 < /dev/null &
for i in $(seq 1 60); do
  paritas status 2> /dev/null | grep -q 'served by process' && break
  sleep 1
done
udevadm settle
for d in 1 2 3; do paritas format disk$d --filesystem ext4 --yes > /dev/null; done

# Planted: what the report must not show.
paritas share set smithfamily > /dev/null
userdel janedoe 2> /dev/null || true
echo "jane secret 1" | paritas user add janedoe --stdin > /dev/null
for i in $(seq 1 30); do [ -d /mnt/user/smithfamily ] && break; sleep 1; done
echo photo > /mnt/user/smithfamily/grandmas-birthday-party.jpg
echo "<4>paritas-test: usb 9-9: SerialNumber: PLANTSER0042 at 198.51.100.7" > /dev/kmsg
logger -p user.warning -t paritas-test \
  "could not open /mnt/user/smithfamily/grandmas-birthday-party.jpg for janedoe from 192.0.2.44 password=hunter2plant mail jane.doe@example.net"
sleep 1
secrets="smithfamily janedoe grandmas-birthday hunter2plant jane.doe@example.net 192.0.2.44 198.51.100.7 PLANTSER0042"
host=$(hostname)
[ "$host" != paritas ] && secrets="$secrets $host"
for ip in $(hostname -I); do secrets="$secrets $ip"; done
for mac in $(cat /sys/class/net/*/address); do
  [ "$mac" = 00:00:00:00:00:00 ] || secrets="$secrets $mac"
done
for serial in $(lsblk -dno SERIAL | awk 'length($0) >= 6'); do secrets="$secrets $serial"; done

# From the shell.
expect_ok "paritas system diagnostics writes the report" "read it through before posting" \
  paritas system diagnostics --to $report
for section in "## System" "## Array (running)" "## Shares" "## Users" "## PCI devices" \
  "## Kernel warnings and errors" "## Services" "## Paritas's log" "## Warnings and errors in the system log"; do
  grep -qF -- "$section" $report || missing="${missing:-}$section; "
done
[ -z "${missing:-}" ] && pass "it has every section" || fail "sections missing: $missing"
grep -qF '"count": 1' $report && pass "users are counted, not named" || fail "user count"
grep -q 'paritas-test: usb 9-9: SerialNumber: \[serial\] at \[ip-' $report \
  && pass "the kernel's messages are in it, scrubbed" || fail "kernel message"
grep -q 'could not open /mnt/user/\[name-[0-9]*\]/\[path\] for \[user-[0-9]*\] from \[ip-[0-9]*\] password=\[secret\] mail \[email-[0-9]*\]' $report \
  && pass "so is the system log's warning" || { fail "log warning"; grep -n 'could not open' $report | sed 's/^/    /'; }
leaves $report "it holds nothing planted, nor the VM's names, addresses or serial numbers"
paritas system diagnostics | head -1 | grep -qx '# Paritas system diagnostics' \
  && pass "it also goes to standard output" || fail "standard output"

# From the web interface.
echo 'diag test password' | paritas web-password --stdin --password-file $pwfile > /dev/null
setsid nohup paritas web --listen 127.0.0.1:18087 --password-file $pwfile \
  > /tmp/diag-web.log 2>&1 < /dev/null &
webpid=$!
for i in $(seq 1 30); do curl -s -o /dev/null http://127.0.0.1:18087/ && break; sleep 1; done
api() { curl -s -b $jar -c $jar -H 'Host: localhost' "http://127.0.0.1:18087$1"; }
[ "$(curl -s -o /dev/null -w '%{http_code}' -H 'Host: localhost' http://127.0.0.1:18087/api/diagnostics)" = 401 ] \
  && pass "the web report needs a login" || fail "web login"
curl -s -c $jar -H 'Host: localhost' -H 'Content-Type: application/json' \
  -d '{"password":"diag test password"}' http://127.0.0.1:18087/api/login > /dev/null
curl -s -D /tmp/diag-headers -b $jar -H 'Host: localhost' http://127.0.0.1:18087/api/diagnostics > /tmp/diag-web.txt
grep -qi 'content-disposition: attachment; filename="paritas-diagnostics-' /tmp/diag-headers \
  && pass "the web page downloads it as a file" || fail "web download"
grep -qF "## Array (running)" /tmp/diag-web.txt && pass "with the array" || fail "web report"
leaves /tmp/diag-web.txt "and nothing planted in it either"
expect_ok "the Hardware page reads the system" '"kernel":"' api /api/hardware
expect_ok "and the kernel log" "paritas-test: usb 9-9" api /api/hardware/kernel-log

# Without paritas serve.
paritas stop --exit > /dev/null 2>&1 || true
for i in $(seq 1 30); do paritas status 2> /dev/null | grep -q 'served by process' || break; sleep 1; done
expect_ok "without paritas serve, the report is still made" "## Array" paritas system diagnostics
grep -A2 '^## Array' $out | grep -qE "not running|stopped" \
  && pass "saying the array is not served" || { fail "array not served"; grep -A3 '^## Array' $out | sed 's/^/    /'; }
grep -qF "## Kernel warnings and errors" $out && pass "with the hardware and logs" || fail "local sections"

echo
if [ $fails -eq 0 ]; then echo "all passed"; else echo "$fails failed"; exit 1; fi
