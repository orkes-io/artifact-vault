#!/usr/bin/env bash
# J3: a 70% drop resumes with 206 and is counted once; an abandoned attempt counts 0;
# ranges past the end give 416. Runs crates/av-testkit/tests/j3_resume.rs against a real
# av-testserver child process (release build, serial).
set -eu
cd "$(git rev-parse --show-toplevel)"

if [ ! -f crates/av-testkit/tests/j3_resume.rs ]; then
  echo "FAIL: crates/av-testkit/tests/j3_resume.rs does not exist" >&2
  exit 1
fi

out="$(mktemp "${TMPDIR:-/tmp}/testkit-j3.XXXXXX")"
trap 'rm -f "$out"' EXIT

if ! cargo test --release -p av-testkit --test j3_resume -- --test-threads=1 --nocapture >"$out" 2>&1; then
  tail -n 40 "$out" >&2
  echo "FAIL: j3_resume tests failed or did not build" >&2
  exit 1
fi

# A test file with zero tests must not count as a pass.
passed="$(sed -n 's/^test result: ok\. \([0-9][0-9]*\) passed.*/\1/p' "$out" | tail -n 1)"
if [ -z "$passed" ] || [ "$passed" -lt 1 ]; then
  tail -n 20 "$out" >&2
  echo "FAIL: j3_resume ran no passing tests" >&2
  exit 1
fi

# The scenario's three parts must each be covered by a test (resume, abandoned, 416).
for pat in 206 416; do
  if ! grep -q "$pat" crates/av-testkit/tests/j3_resume.rs; then
    echo "FAIL: j3_resume.rs never asserts $pat" >&2
    exit 1
  fi
done
if ! grep -qi 'abandon' crates/av-testkit/tests/j3_resume.rs; then
  echo "FAIL: j3_resume.rs has no abandoned-attempt case" >&2
  exit 1
fi

echo "OK: testkit-j3 ($passed tests passed)"
