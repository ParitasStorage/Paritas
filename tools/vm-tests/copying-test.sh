#!/bin/bash
# What the File Explorer has the server do: copies, moves, deletions, undoing
# them, zips and downloads, each by a process of its own. Everything comes out
# whole; a server that is killed meanwhile is gone at once, and the next one
# goes on.
#
# As root, with `paritas` in the PATH and nothing else served:
#   COPYING_DIR=/somewhere bash tools/vm-tests/copying-test.sh [TIMES]
set -euo pipefail
dir=${COPYING_DIR:-/var/tmp}/paritas-copying-test; mnt=${COPYING_MNT:-/mnt/paritas-copying-test}; times=${1:-10}
fail() { echo "FAIL: $*"; tail -20 "$dir/log" || true; exit 1; }
pass() { echo "PASS: $*"; }
ours() { paritas --socket "$dir/run/control.sock" "$@"; }
# One request to the server, in JSON; what it opens is written to a file.
ask() { python3 - "$dir/run/control.sock" "$1" "${2:-}" <<'END'
import json, os, socket, sys
s = socket.socket(socket.AF_UNIX); s.connect(sys.argv[1]); s.sendall(sys.argv[2].encode() + b"\n")
data, fds, _, _ = socket.recv_fds(s, 1 << 20, 1)
while not data.endswith(b"\n"):
    more = s.recv(1 << 20)
    if not more: break
    data += more
print(data.decode().strip())
if sys.argv[3] and fds:
    with os.fdopen(fds[0], "rb") as f, open(sys.argv[3], "wb") as out:
        while chunk := f.read(1 << 20): out.write(chunk)
END
}
op() { ask "{\"request\":\"file_op\",\"op\":{\"kind\":\"$1\",\"place\":\"$2\",\"items\":[\"$3\"],\"to_place\":\"$4\",\"to_path\":\"$5\"}}"; }
# The latest job, once it has ended: its number, how, and what is said of it.
ended() { for i in $(seq 1 600); do ask '{"request":"file_jobs"}' > "$dir/jobs"; python3 -c 'import json, sys
j = json.load(open(sys.argv[1])); j = (j.get("file_jobs") or list(j.values())[0])[0]
print(j["id"], j["state"], j.get("message"), j["items_done"], j["bytes_done"]); sys.exit(j["state"] == "running")' "$dir/jobs" > "$dir/last" && break; sleep 0.1; done; cat "$dir/last"; }
undo() { ask "{\"request\":\"undo_file_job\",\"id\":$1}" > /dev/null; }
server=; web=
cleanup() {
  [ -z "$web" ] || kill "$web" 2> /dev/null || true
  ours stop --exit > /dev/null 2>&1 || true
  for i in $(seq 1 50); do [ -n "$server" ] && kill -0 "$server" 2> /dev/null || break; sleep 0.2; done
  for f in "$dir"/*.img; do losetup -j "$f" | cut -d: -f1 | xargs -r -n1 losetup -d; done
  rm -rf "$dir"
}
trap cleanup EXIT
umask 022; rm -rf "$dir"; mkdir -p "$dir/run"
disk() { truncate -s "$2M" "$dir/$1.img"; losetup -f --show "$dir/$1.img"; }
p=$(disk p 820); d1=$(disk d1 800); d2=$(disk d2 800)
paritas create --parity "$p" --data "$d1" --data "$d2" --region-size 8M > /dev/null
serve() {
  paritas --socket "$dir/run/control.sock" serve --health-interval 0 --mount-root "$mnt" --shares-file "$dir/shares.json" --smb-conf "$dir/smb.conf" \
    --exports "$dir/exports" --notify-file "$dir/notify.json" --state-dir "$dir/state" "$p" "$d1" "$d2" >> "$dir/log" 2>&1 &
  server=$!; disown
  for i in $(seq 1 ${2:-300}); do timeout 5 paritas --socket "$dir/run/control.sock" status 2> /dev/null | grep -q "on $mnt/disk${b:-0}," && return; sleep 0.2; done
  [ -n "${1:-}" ] || fail "it does not start"
}
a= b=
serve fresh 1
for i in $(seq 1 300); do [ "$(grep -c "^disk [0-9]*: /dev/ublkb" "$dir/log")" = 2 ] && break; sleep 0.2; done
read -r a b < <(sed -n 's/^disk \([0-9]*\): .*/\1/p' "$dir/log" | xargs)
ours format "disk$a" --yes > /dev/null || fail "disk $a is not formatted"; ours format "disk$b" --yes > /dev/null
ours share set films > /dev/null; ours share set other > /dev/null
films=$mnt/user/films; other=$mnt/user/other
for i in $(seq 1 100); do mountpoint -q "$films" && mountpoint -q "$other" && break; sleep 0.2; done

mkdir -p "$films/some/deep folder"
for i in $(seq 1 40); do head -c $((RANDOM * 20 + 1)) /dev/urandom > "$films/some/deep folder/ä file \"$i\""; done
head -c 60M /dev/urandom > "$films/some/large"; ln -s large "$films/some/link"
(cd "$films" && find some -type f -print0 | sort -z | xargs -0 sha256sum) > "$dir/sums"
whole() { (cd "$1" && sha256sum --quiet -c "$dir/sums") && [ "$(find "$1/some" | wc -l)" = 44 ] || fail "$2"; }

op copy share/films some share/other "" | grep -q job || fail "no copy is started"
ended | grep -q " done 1 item copied 44 " || fail "it is not copied: $(cat "$dir/last")"
whole "$other" "the copy is not whole"; [ "$(readlink "$other/some/link")" = large ] || fail "the link is not copied"
undo "$(cut -d' ' -f1 "$dir/last")"; ended | grep -q " done undone" || fail "the copy is not undone"
[ ! -e "$other/some" ] || fail "the copy is still there"
pass "a copy, and undoing it"

op move share/films some share/other "" > /dev/null; ended | grep -q " done 1 item moved" || fail "it is not moved: $(cat "$dir/last")"
whole "$other" "it is not whole after the move"; [ ! -e "$films/some" ] || fail "it is still where it was"
undo "$(cut -d' ' -f1 "$dir/last")"; ended | grep -q " done undone" || fail "the move is not undone: $(cat "$dir/last")"
whole "$films" "it is not whole after it was moved back"
pass "a move, and undoing it"

op delete share/films some "" "" > /dev/null; ended | grep -q " done 1 item deleted" || fail "it is not deleted: $(cat "$dir/last")"
[ ! -e "$films/some" ] || fail "it is still there after it was deleted"
undo "$(cut -d' ' -f1 "$dir/last")"; ended | grep -q " done undone" || fail "the deletion is not undone: $(cat "$dir/last")"
whole "$films" "it is not whole after the deletion was undone"
pass "a deletion, and undoing it"

ask '{"request":"open_zip","place":"share/films","items":["some"]}' "$dir/some.zip" | grep -q some.zip || fail "no zip is made"
mkdir "$dir/unzipped"; python3 -c 'import sys, zipfile; z = zipfile.ZipFile(sys.argv[1]); assert z.testzip() is None; z.extractall(sys.argv[2])' "$dir/some.zip" "$dir/unzipped" || fail "the zip cannot be read"
(cd "$dir/unzipped" && sha256sum --quiet -c "$dir/sums") || fail "the zip is not whole"
pass "a zip"

(cd "$films/some" && exec python3 -m http.server --bind 127.0.0.1 18765) > /dev/null 2>&1 & web=$!; sleep 1
ask '{"request":"fetch_url","place":"share/other","path":"","url":"http://127.0.0.1:18765/large"}' | grep -q job || fail "no download is started"
ended | grep -q " done large downloaded" || fail "it is not downloaded: $(cat "$dir/last")"
cmp "$films/some/large" "$other/large" || fail "the download is not whole"; rm "$other/large"
kill "$web"; web=
pass "a download from an address"

op copy share/films some share/other "" > /dev/null; sleep 0.1; ask '{"request":"cancel_file_job","id":'"$(ask '{"request":"file_jobs"}' | grep -o '"id":[0-9]*' | head -1 | cut -d: -f2)"'}' > /dev/null
ended | grep -Eq " (cancelled|done) " || fail "it is not cancelled: $(cat "$dir/last")"
rm -rf "$other/some"
pass "cancelling"
for i in $(seq 1 50); do pgrep -f "paritas errand" > /dev/null || break; sleep 0.1; done
! pgrep -f "paritas errand" > /dev/null || fail "a process stays"

for n in $(seq 1 "$times"); do
  op copy share/films some share/other "" > /dev/null; sleep "0.$((RANDOM % 7 + 1))"; kill -9 "$server"; at=$SECONDS
  for i in $(seq 1 600); do kill -0 "$server" 2> /dev/null || break; sleep 0.1; done
  ! kill -0 "$server" 2> /dev/null || fail "killed $((SECONDS - at)) s ago, and still there: $(cat /proc/$server/task/*/wchan)"
  took=$((SECONDS - at)); [ "$took" -lt 15 ] || fail "it took $took s to end"
  serve
  how=$(ended); echo "$n: ended after $took s; its copy: $how"
  # What it copied before is known, and is undone.
  for i in $(seq 1 100); do mountpoint -q "$films" && mountpoint -q "$other" && break; sleep 0.2; done
  whole "$films" "the original is not whole after $n"
  undo "$(cut -d' ' -f1 <<< "$how")"; ended > /dev/null; rm -rf "$other/some"
done
pass "a server that is killed while it copies ends, and the next one goes on"
ours stop --exit > /dev/null; sleep 2
paritas check "$p" "$d1" "$d2" > "$dir/check" 2>&1 || { cat "$dir/check"; fail "parity is not checked"; }
grep -Eq '(^|[^0-9])0 mismatch' "$dir/check" || { cat "$dir/check"; fail "parity is not right"; }
! pgrep -f "paritas errand" > /dev/null || fail "a process stays after the server"
echo "copying test passed"
