#!/bin/sh
# J4: wrong/missing key -> 401, unknown id -> 404, throttled store -> 503 (never 401),
# constant-time key check, isolation from unknown-id floods. One test file: crates/av-testkit/tests/j4_errors.rs
set -eu
cd "$(git rev-parse --show-toplevel)"

f=crates/av-testkit/tests/j4_errors.rs
if [ ! -f "$f" ]; then
  echo "FAIL testkit-j4: $f does not exist" >&2
  exit 1
fi
# The test must actually cover the scenario's four parts, not be an empty shell.
for needle in 401 404 503 Retry-After WWW-Authenticate; do
  if ! grep -q -- "$needle" "$f"; then
    echo "FAIL testkit-j4: $f never mentions $needle" >&2
    exit 1
  fi
done

out="${TMPDIR:-/tmp}/testkit-j4.$$.log"
trap 'rm -f "$out"' EXIT
if ! cargo test --release -p av-testkit --test j4_errors -- --test-threads=1 --nocapture >"$out" 2>&1; then
  tail -n 40 "$out" >&2
  echo "FAIL testkit-j4: cargo test j4_errors failed" >&2
  exit 1
fi
if ! grep -Eq 'test result: ok\. [1-9][0-9]* passed' "$out"; then
  tail -n 20 "$out" >&2
  echo "FAIL testkit-j4: j4_errors ran no passing tests" >&2
  exit 1
fi
echo "OK testkit-j4"
