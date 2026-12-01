#!/usr/bin/env bash
# J5: expired/revoked links answer 410, revoke is immediate + idempotent, wrong key on a dead link is 401.
# Drives the av-testserver child process over HTTP with curl (test clock advanced via /__test/advance).
set -u
cd "$(git rev-parse --show-toplevel)" || { echo "FAIL: not in a git repo"; exit 1; }
ROOT=$(pwd)
fail() { echo "FAIL: $*"; exit 1; }
command -v curl >/dev/null || fail "curl missing"
command -v cargo >/dev/null || fail "cargo missing"
[ -f Cargo.toml ] || fail "no Cargo.toml: workspace not built yet"

cargo build --release -p av-testkit --bin av-testserver >/dev/null 2>"${TMPDIR:-/tmp}/j5-build.$$" \
  || { tail -3 "${TMPDIR:-/tmp}/j5-build.$$"; fail "cargo build of av-testserver failed"; }
BIN="$ROOT/target/release/av-testserver"
[ -x "$BIN" ] || fail "av-testserver binary not found"

W=$(mktemp -d "${TMPDIR:-/tmp}/j5.XXXXXX") || fail "mktemp"
PID=""
cleanup() { [ -n "$PID" ] && kill "$PID" 2>/dev/null; wait 2>/dev/null; rm -rf "$W" "${TMPDIR:-/tmp}/j5-build.$$"; }
trap cleanup EXIT

ADMIN="adm_$(od -An -N16 -tx1 /dev/urandom | tr -d ' \n')"
ADMIN_KEY="$ADMIN" AV_SEED=named "$BIN" >"$W/out" 2>"$W/err" &
PID=$!
BASE=""
i=0
while [ $i -lt 150 ]; do
  BASE=$(sed -n 's/^LISTENING \(http:[^ ]*\).*/\1/p' "$W/out" | head -1)
  [ -n "$BASE" ] && break
  kill -0 "$PID" 2>/dev/null || fail "testserver exited early: $(tail -2 "$W/err")"
  sleep 0.1; i=$((i+1))
done
[ -n "$BASE" ] || fail "testserver never printed LISTENING within 15s"

C="curl -s -m 20"
# status+headers in $W/h, body in $W/b; echoes status code
req() { $C -D "$W/h" -o "$W/b" -w '%{http_code}' "$@"; }
jget() { sed -n 's/.*"'"$1"'" *: *"\([^"]*\)".*/\1/p' | head -1; }
check410() { # label expect-word
  [ "$CODE" = 410 ] || fail "$1: expected 410, got $CODE"
  grep -qi '^content-type: *text/plain' "$W/h" || fail "$1: 410 not text/plain"
  n=$(wc -c <"$W/b" | tr -d ' ')
  [ "$n" -gt 0 ] && [ "$n" -le 201 ] || fail "$1: 410 body length $n not 1..200"
  [ "$(grep -c . "$W/b")" -eq 1 ] || fail "$1: 410 body not one line"
}

head -c 4096 /dev/urandom >"$W/f.bin"

upload() { # ttl -> sets ID KEY EXP
  $C -o "$W/u" -w '%{http_code}' -H "X-Admin-Key: $ADMIN" -F "file=@$W/f.bin;filename=rel.zip" "$BASE/files?ttl=$1&note=j5" >"$W/uc"
  [ "$(cat "$W/uc")" = 201 ] || fail "upload ttl=$1 not 201: $(cat "$W/uc") $(head -c 200 "$W/u")"
  ID=$(jget id <"$W/u"); KEY=$(jget api_key <"$W/u"); EXP=$(jget expires_at <"$W/u")
  [ -n "$ID" ] && [ -n "$KEY" ] || fail "upload response lacks id/api_key"
}

# --- seeded links (before moving time)
seedkey() { sed -n "/\"id\": *\"$1\"/,/\"api_key\":/p" "$ROOT/product/ux/data/links.json" | jget api_key; }
for pair in "EdgEexp1:expired" "EdgErev1:revoked"; do
  sid=${pair%%:*}; word=${pair##*:}
  sk=$(seedkey "$sid"); [ -n "$sk" ] || fail "seed key for $sid not found"
  CODE=$(req -H "X-Api-Key: $sk" "$BASE/f/$sid"); check410 "seeded $sid"
  if [ "$word" = revoked ]; then grep -qi 'revoked' "$W/b" || fail "seeded $sid body does not say revoked"
  else grep -Eq '[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}Z' "$W/b" || fail "seeded $sid body lacks ISO-8601 expiry"; fi
  grep -qi 'ask\|new link' "$W/b" || fail "seeded $sid body does not say to ask the sender for a new link"
  CODE=$(req -H "X-Api-Key: ${sk}x" "$BASE/f/$sid"); [ "$CODE" = 401 ] || fail "seeded $sid wrong key: expected 401, got $CODE"
done

# --- expiry via test clock
upload 60s
CODE=$(req -H "X-Api-Key: $KEY" "$BASE/f/$ID/rel.zip"); [ "$CODE" = 200 ] || fail "live link not 200 before expiry: $CODE"
CODE=$($C -o /dev/null -w '%{http_code}' -X POST "$BASE/__test/advance?secs=61"); case "$CODE" in 2*) ;; *) fail "advance returned $CODE";; esac
CODE=$(req -H "X-Api-Key: $KEY" "$BASE/f/$ID/rel.zip"); check410 "expired"
[ -n "$EXP" ] && { grep -qF "$EXP" "$W/b" || fail "expired body does not state expires_at $EXP: $(cat "$W/b")"; }
grep -Eq '[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}Z' "$W/b" || fail "expired body lacks ISO-8601 time"
grep -qi 'ask\|new link' "$W/b" || fail "expired body does not tell to ask the sender for a new link"
CODE=$(req -H "X-Api-Key: ${KEY}x" "$BASE/f/$ID"); [ "$CODE" = 401 ] || fail "wrong key on expired link: expected 401, got $CODE"
CODE=$(req "$BASE/f/$ID"); [ "$CODE" = 401 ] || fail "no key on expired link: expected 401, got $CODE"

# --- revoke: immediate, idempotent
upload 30d
CODE=$(req -H "X-Api-Key: $KEY" "$BASE/f/$ID/rel.zip"); [ "$CODE" = 200 ] || fail "live link not 200: $CODE"
CODE=$(req -X DELETE "$BASE/files/$ID"); [ "$CODE" = 401 ] || fail "DELETE without admin key: expected 401, got $CODE"
CODE=$(req -X DELETE -H "X-Admin-Key: $ADMIN" "$BASE/files/$ID"); C1=$CODE
case "$C1" in 2*) ;; *) fail "DELETE not 2xx: $C1";; esac
CODE=$(req -H "X-Api-Key: $KEY" "$BASE/f/$ID/rel.zip"); check410 "revoked (next request)"
grep -qi 'revoked' "$W/b" || fail "revoked body does not say revoked: $(cat "$W/b")"
grep -qi 'ask\|new link' "$W/b" || fail "revoked body does not tell to ask for a new link"
CODE=$(req -H "X-Api-Key: ${KEY}x" "$BASE/f/$ID"); [ "$CODE" = 401 ] || fail "wrong key on revoked link: expected 401, got $CODE"
CODE=$(req -X DELETE -H "X-Admin-Key: $ADMIN" "$BASE/files/$ID"); [ "$CODE" = "$C1" ] || fail "second DELETE gave $CODE, first gave $C1"
CODE=$(req -X DELETE -H "X-Admin-Key: $ADMIN" "$BASE/files/zzzzzzzz"); [ "$CODE" = 404 ] || fail "DELETE unknown id: expected 404, got $CODE"

echo "PASS testkit-j5"
