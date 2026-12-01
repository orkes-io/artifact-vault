#!/usr/bin/env bash
# testkit-localstack: the LocalStack suite is gated by AV_LOCALSTACK.
set -u
cd "$(git rev-parse --show-toplevel)" || { echo "FAIL: not in a git repo"; exit 1; }
ORIG="${AV_LOCALSTACK-}"
OUT="$(mktemp "${TMPDIR:-/tmp}/av-ls.XXXXXX")" || { echo "FAIL: mktemp"; exit 1; }
trap 'rm -f "$OUT"' EXIT

[ -f crates/av-testkit/tests/localstack.rs ] || { echo "FAIL: crates/av-testkit/tests/localstack.rs missing"; exit 1; }

# 1) Without AV_LOCALSTACK: must pass at once and say SKIP localstack.
if ! env -u AV_LOCALSTACK cargo test --release -p av-testkit --test localstack -- --test-threads=1 --nocapture >"$OUT" 2>&1; then
  tail -n 15 "$OUT"; echo "FAIL: localstack suite failed without AV_LOCALSTACK (must skip and pass)"; exit 1
fi
grep -q 'SKIP localstack' "$OUT" || { tail -n 15 "$OUT"; echo "FAIL: no 'SKIP localstack' line without AV_LOCALSTACK"; exit 1; }
grep -Eq 'test result: ok\. [1-9][0-9]* passed' "$OUT" || { tail -n 15 "$OUT"; echo "FAIL: no localstack test ran and passed"; exit 1; }
if grep -Eq 'test result: .* [1-9][0-9]* failed' "$OUT"; then echo "FAIL: a localstack test failed"; exit 1; fi

# 2) If the caller supplied a LocalStack, the suite must really run (not skip) and pass.
if [ -n "$ORIG" ]; then
  if ! AV_LOCALSTACK="$ORIG" cargo test --release -p av-testkit --test localstack -- --test-threads=1 --nocapture >"$OUT" 2>&1; then
    tail -n 25 "$OUT"; echo "FAIL: localstack suite failed with AV_LOCALSTACK set"; exit 1
  fi
  if grep -q 'SKIP localstack' "$OUT"; then echo "FAIL: suite skipped although AV_LOCALSTACK is set"; exit 1; fi
  grep -Eq 'test result: ok\. [1-9][0-9]* passed' "$OUT" || { echo "FAIL: no test ran with AV_LOCALSTACK set"; exit 1; }
fi
echo "OK: localstack suite gated"
