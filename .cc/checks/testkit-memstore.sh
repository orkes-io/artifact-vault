#!/bin/bash
# testkit-memstore: MemStore semantics (create/overwrite/write-once/range/abort), faults and counters.
set -eu
cd "$(git rev-parse --show-toplevel)"
f=crates/av-testkit/tests/memstore.rs
[ -f "$f" ] || { echo "FAIL: $f missing (MemStore tests not written)"; exit 1; }
out=$(mktemp "${TMPDIR:-/tmp}/memstore.XXXXXX")
trap 'rm -f "$out"' EXIT
if ! cargo test --release -p av-testkit --test memstore -- --test-threads=1 --nocapture >"$out" 2>&1; then
  tail -n 30 "$out" >&2
  echo "FAIL: cargo test -p av-testkit --test memstore failed"
  exit 1
fi
cat "$out"
grep -Eq 'test result: ok\. [1-9][0-9]* passed' "$out" || { echo "FAIL: memstore test file ran no passing tests"; exit 1; }
echo "OK testkit-memstore"
