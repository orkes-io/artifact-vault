#!/bin/bash
# testkit-secrets: no key or 12-char key prefix in captured output or stored records
# after a full sweep; /health needs no key, makes no store call, answers within 5 s.
set -eu
cd "$(git rev-parse --show-toplevel)"
out="$(mktemp "${TMPDIR:-/tmp}/testkit-secrets.XXXXXX")"
trap 'rm -f "$out"' EXIT
if ! cargo test --release -p av-testkit --test secrets -- --test-threads=1 --nocapture >"$out" 2>&1; then
  tail -n 40 "$out" >&2
  echo "FAIL: cargo test -p av-testkit --test secrets failed" >&2
  exit 1
fi
cat "$out"
if ! grep -Eq 'test result: ok\. [1-9][0-9]* passed' "$out"; then
  echo "FAIL: secrets test target ran no passing tests" >&2
  exit 1
fi
if grep -Eq 'test result: .* [1-9][0-9]* failed' "$out"; then
  echo "FAIL: secrets tests reported failures" >&2
  exit 1
fi
