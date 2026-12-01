#!/bin/sh
# testkit-seed: seed counts after the shift (806/315/427/64/3735), every stored
# object re-hashes to its LinkRecord.sha256, seeded links download over HTTP
# with their seed keys and verify. Exactly one test file: crates/av-testkit/tests/seed.rs
set -eu
cd "$(git rev-parse --show-toplevel)"

if [ ! -f crates/av-testkit/tests/seed.rs ]; then
  echo "FAIL: crates/av-testkit/tests/seed.rs does not exist" >&2
  exit 1
fi

if ! cargo test --release -p av-testkit --test seed -- --test-threads=1 --nocapture; then
  echo "FAIL: av-testkit seed test failed (counts, hashes or seeded downloads)" >&2
  exit 1
fi
