#!/bin/bash
# What Mirror Backup gives restic and its server, tried with the real ones: the
# certificate made here, the logins, the key, and a list of logins that changes
# while the server runs. No root, no array; needs restic and
# restic-rest-server in PATH (or their folder in $1), and a name for
# 127.0.0.1 that is in the certificate, which is given in a mount namespace.
#
#   tools/vm-tests/mirror-test.sh [FOLDER_OF_THE_PROGRAMS]
set -euo pipefail
cd "$(dirname "$0")/../.."
[ -z "${1:-}" ] || export PATH="$1:$PATH"
work=$(mktemp -d)
export MIRROR_TEST_DIR=$work
cargo test -q -p paritasd --lib -- --ignored files_for_the_real_programs > /dev/null
{ cat /etc/hosts; echo "127.0.0.1 mirror.paritas.internal"; } > "$work/hosts"
port=$((30000 + RANDOM % 9000))
export work port
exec unshare --user --map-root-user --mount bash -euo pipefail -c '
mount --bind "$work/hosts" /etc/hosts
failed=0
check() { local what=$1; shift; if "$@"; then echo "PASS: $what"; else echo "FAIL: $what"; failed=1; fi; }
mkdir "$work/copies" "$work/share"
head -c 3M /dev/urandom > "$work/share/film"; echo hello > "$work/share/note"
restic-rest-server --append-only --private-repos --tls --listen=127.0.0.1:$port --tls-cert="$work/certificate.pem" \
  --tls-key="$work/key.pem" --htpasswd-file="$work/logins" --path="$work/copies" > "$work/log" 2>&1 &
server=$!
trap "kill $server 2> /dev/null; rm -rf \"$work\"" EXIT
sleep 1
kill -0 $server 2> /dev/null || { cat "$work/log"; exit 1; }
export RESTIC_PASSWORD_FILE=$work/secret RESTIC_CACHE_DIR=$work/cache
# to WHO ARGS…: restic, logged in as WHO.
to() { local who=$1 name; name=$(cut -d: -f1 "$work/$1"); shift
  RESTIC_REST_USERNAME=$name RESTIC_REST_PASSWORD=$(cut -d: -f2 "$work/$who") timeout 60 restic --cacert "$work/certificate.pem" \
    -r "rest:https://mirror.paritas.internal:$port/${folder:-$name}/" "$@" > "$work/out" 2>&1; }
no() { ! "$@"; }
# Nothing that follows says anything without this.
to one init || { cat "$work/out" "$work/log"; exit 1; }
echo "PASS: a repository is made, with the certificate, the login and the key"
check "a copy is sent" to one backup --json "$work/share"
check "what it says is JSON with a summary" grep -q "\"message_type\":\"summary\"" "$work/out"
check "the receiver cannot read it" no grep -rq hello "$work/copies"
check "who is not in the list cannot log in" no to two init
cat "$work/logins-of-two" > "$work/logins"
invited() { for i in $(seq 1 40); do to two init && return; sleep 1; done; cat "$work/out" "$work/log"; return 1; }
check "one added to the list can, without a restart" invited
other() { folder=$(cut -d: -f1 "$work/one") to two snapshots; }
check "but not in the folder of another" no other
# restic ends well although it was refused: what is there afterwards counts.
stays() { local before; before=$(cd "$work/copies" && find . -type f ! -path "*/locks/*" | sort); [ -n "$before" ] || return 1
  to one forget latest --prune || true; grep -q 403 "$work/out" && [ "$before" = "$(cd "$work/copies" && find . -type f ! -path "*/locks/*" | sort)" ]; }
check "nothing sent can be removed" stays
# (Its folders belong to users that this namespace does not have.)
to one restore latest --target "$work/back" || true
check "it reads back the same, every byte" diff -r "$work/share" "$work/back$work/share"
exit $failed'
