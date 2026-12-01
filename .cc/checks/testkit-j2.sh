#!/bin/sh
# J2: pasted handoff commands save the exact file under its real name and verify;
# headers and awkward names; the count rises by exactly 1; 20 concurrent downloads stay <= 128 MiB.
# The scenarios live in crates/av-testkit/tests/j2_download.rs (a real child server process).
set -eu
cd "$(git rev-parse --show-toplevel)"

TESTFILE=crates/av-testkit/tests/j2_download.rs
[ -f "$TESTFILE" ] || { echo "FAIL: $TESTFILE does not exist"; exit 1; }

OUT="${TMPDIR:-/tmp}/testkit-j2.$$.log"
trap 'rm -f "$OUT"' EXIT

if ! cargo test --release -p av-testkit --test j2_download -- --test-threads=1 --nocapture >"$OUT" 2>&1; then
  tail -n 40 "$OUT"
  echo "FAIL: j2_download tests failed"
  exit 1
fi
tail -n 15 "$OUT"

grep -Eq 'test result: ok\. [1-9][0-9]* passed' "$OUT" || { echo "FAIL: j2_download ran no passing tests"; exit 1; }
grep -Eq '[1-9][0-9]* failed' "$OUT" && { echo "FAIL: some j2_download tests failed"; exit 1; }
echo "OK: testkit-j2"
