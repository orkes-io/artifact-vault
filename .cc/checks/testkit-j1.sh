#!/bin/sh
# testkit-j1: J1 upload bar, driven by crates/av-testkit/tests/j1_upload.rs against a real av-testserver child process.
set -eu
cd "$(git rev-parse --show-toplevel)"
T=crates/av-testkit/tests/j1_upload.rs
[ -f "$T" ] || { echo "FAIL: $T missing (J1 upload test not written)"; exit 1; }
for s in "201" "sha256" "handoff" "401" "366" "abc" "uploads_begun" "128"; do
  grep -q "$s" "$T" || { echo "FAIL: $T does not exercise '$s'"; exit 1; }
done
out=$(mktemp "${TMPDIR:-/tmp}/j1.XXXXXX")
trap 'rm -f "$out"' EXIT
if ! cargo test --release -p av-testkit --test j1_upload -- --test-threads=1 --nocapture >"$out" 2>&1; then
  tail -n 30 "$out"
  echo "FAIL: j1_upload tests failed"
  exit 1
fi
grep -Eq 'test result: ok\. [1-9][0-9]* passed' "$out" || { tail -n 20 "$out"; echo "FAIL: no j1 test passed"; exit 1; }
echo "OK testkit-j1"
