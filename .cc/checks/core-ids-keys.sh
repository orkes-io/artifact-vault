#!/usr/bin/env bash
# core-check-ids-keys: ids, API key shape, key matching, constant-time check timing.
set -eu
cd "$(git rev-parse --show-toplevel)"
ROOT="$(pwd)"

[ -f crates/av-core/Cargo.toml ] || { echo "FAIL: crates/av-core/Cargo.toml does not exist"; exit 1; }

WORK="$(mktemp -d "${TMPDIR:-/tmp}/av-ids-keys.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT
mkdir -p "$WORK/src"

cat > "$WORK/Cargo.toml" <<EOF
[package]
name = "ids-keys-check"
version = "0.0.0"
edition = "2021"

[dependencies]
av-core = { path = "$ROOT/crates/av-core" }

[workspace]

[profile.release]
opt-level = 3
EOF
[ -f "$ROOT/Cargo.lock" ] && cp "$ROOT/Cargo.lock" "$WORK/Cargo.lock"

cat > "$WORK/src/main.rs" <<'EOF'
use av_core::{generate_api_key, hash_key, key_matches, LinkId};
use std::collections::HashSet;
use std::time::Instant;

const B58: &str = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";

fn fail(msg: String) -> ! {
    println!("FAIL: {msg}");
    std::process::exit(1);
}

fn main() {
    // --- ids
    let mut seen = HashSet::new();
    for _ in 0..10_000 {
        let id = LinkId::generate();
        let s = id.as_str().to_string();
        if s.chars().count() != 8 || s.len() != 8 {
            fail(format!("generated id {s:?} is not 8 characters"));
        }
        if let Some(c) = s.chars().find(|c| !B58.contains(*c)) {
            fail(format!("generated id {s:?} has non-base58 char {c:?}"));
        }
        if LinkId::parse(&s).is_none() {
            fail(format!("generated id {s:?} does not parse back"));
        }
        seen.insert(s);
    }
    if seen.len() != 10_000 {
        fail(format!("only {} distinct ids out of 10000", seen.len()));
    }
    for bad in ["abcdefg", "abcdefghi", "", "0bcdefgh", "Obcdefgh", "Ibcdefgh", "lbcdefgh", "abc/efgh", "abcdefg/", "/bcdefgh", "abcd fgh", "abcdefg\n"] {
        if LinkId::parse(bad).is_some() {
            fail(format!("malformed id {bad:?} was accepted"));
        }
    }
    if LinkId::parse("xK3mQ9aB").is_none() {
        fail("valid id xK3mQ9aB was rejected".into());
    }

    // --- key shape
    let k1 = generate_api_key();
    let k2 = generate_api_key();
    if k1.len() != 46 || !k1.starts_with("ak_") {
        fail(format!("key shape wrong: len {}", k1.len()));
    }
    if !k1[3..].chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        fail("key tail is not base64url".into());
    }
    if k1 == k2 {
        fail("two generated keys are equal".into());
    }

    // --- matching
    let h = hash_key(&k1);
    if h.len() != 64 || !h.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')) {
        fail(format!("hash is not 64 lowercase hex: {} chars", h.len()));
    }
    if h.contains(&k1) || h.contains(&k1[3..]) {
        fail("hash contains the key".into());
    }
    if !key_matches(&k1, &h) {
        fail("key does not match its own hash".into());
    }
    let truncated = &k1[..k1.len() - 1];
    if key_matches(truncated, &h) {
        fail("truncated key matched".into());
    }
    if key_matches("", &h) {
        fail("empty key matched".into());
    }
    if key_matches(&k1, &hash_key(&k2)) {
        fail("key matched another key's hash".into());
    }
    if key_matches(&k2, &h) {
        fail("another key matched this hash".into());
    }

    // --- timing: 0 vs 42 matching leading chars (key length 46)
    let key0: String = {
        let mut c: Vec<char> = k1.chars().collect();
        c[0] = if c[0] == 'x' { 'y' } else { 'x' };
        c.into_iter().collect()
    };
    let key42: String = {
        let mut c: Vec<char> = k1.chars().collect();
        let i = 42;
        c[i] = if c[i] == 'x' { 'y' } else { 'x' };
        c.into_iter().collect()
    };
    let runs = 20_000usize;
    let mut t0 = Vec::with_capacity(runs);
    let mut t42 = Vec::with_capacity(runs);
    // interleave to cancel drift
    for _ in 0..runs {
        let s = Instant::now();
        let r = key_matches(std::hint::black_box(&key0), std::hint::black_box(&h));
        t0.push(s.elapsed().as_nanos() as u64);
        std::hint::black_box(r);
        let s = Instant::now();
        let r = key_matches(std::hint::black_box(&key42), std::hint::black_box(&h));
        t42.push(s.elapsed().as_nanos() as u64);
        std::hint::black_box(r);
    }
    t0.sort();
    t42.sort();
    let p = |v: &Vec<u64>| v[(v.len() * 95) / 100];
    let (p0, p42) = (p(&t0), p(&t42));
    let diff = if p0 > p42 { p0 - p42 } else { p42 - p0 };
    if diff >= 5_000_000 {
        fail(format!("p95 timing differs by {diff} ns (0 chars: {p0}, 42 chars: {p42})"));
    }
    println!("OK p95 0-match={p0}ns 42-match={p42}ns");
}
EOF

export CARGO_TARGET_DIR="$ROOT/target"
BUILD_LOG="$WORK/build.log"
if ! cargo build --release --manifest-path "$WORK/Cargo.toml" >"$BUILD_LOG" 2>&1; then
  tail -n 15 "$BUILD_LOG"
  echo "FAIL: throwaway crate using av-core ids/keys did not build"
  exit 1
fi
# the throwaway target dir is shared; its binary is named ids-keys-check
if ! "$CARGO_TARGET_DIR/release/ids-keys-check"; then
  echo "FAIL: ids/keys assertions failed"
  exit 1
fi
rm -f "$CARGO_TARGET_DIR/release/ids-keys-check"
echo "OK core ids and keys"
