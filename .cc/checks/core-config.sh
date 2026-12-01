#!/usr/bin/env bash
# core-check-config: drives av_core::Config::from_env with injected maps from a throwaway crate.
set -eu
cd "$(git rev-parse --show-toplevel)"
ROOT="$(pwd)"
[ -d "$ROOT/crates/av-core" ] || { echo "FAIL: crates/av-core does not exist"; exit 1; }
T="$(mktemp -d "${TMPDIR:-/tmp}/core-config.XXXXXX")"
trap 'rm -rf "$T"' EXIT
mkdir -p "$T/src"
cat > "$T/Cargo.toml" <<TOML
[package]
name = "core-config-check"
version = "0.0.0"
edition = "2021"
[workspace]
[dependencies]
av-core = { path = "$ROOT/crates/av-core" }
TOML
cat > "$T/src/main.rs" <<'RS'
use av_core::{Config, ConfigError};
use std::collections::HashMap;

fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
    let m: HashMap<String, String> = pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    move |k: &str| m.get(k).cloned()
}
fn errs(pairs: &[(&str, &str)]) -> Vec<ConfigError> {
    match Config::from_env(env(pairs)) {
        Ok(_) => Vec::new(),
        Err(e) => e,
    }
}
fn texts(v: &[ConfigError]) -> Vec<String> { v.iter().map(|e| format!("{}", e)).collect() }
fn pos(s: &str, needle: &str) -> usize { s.find(needle).unwrap_or(usize::MAX) }
fn check(c: bool, msg: &str) { if !c { eprintln!("CHECKFAIL: {}", msg); std::process::exit(1); } }

const KEY: &str = "0123456789abcdefghij";
const FULL: [(&str, &str); 4] = [("AWS_REGION", "us-east-1"), ("S3_BUCKET", "b"), ("SSM_PREFIX", "/av/p"), ("ADMIN_KEY", KEY)];

fn with(extra: &[(&'static str, &'static str)]) -> Vec<(&'static str, &'static str)> {
    let mut v: Vec<(&str, &str)> = FULL.to_vec();
    for (k, val) in extra { v.retain(|(a, _)| a != k); v.push((k, val)); }
    v
}

fn main() {
    // 1. every missing variable named in one pass, in order
    let e = errs(&[("S3_BUCKET", "b"), ("ADMIN_KEY", KEY)]);
    check(e.len() == 2, &format!("two missing vars must give exactly 2 errors, got {}: {:?}", e.len(), texts(&e)));
    let t = texts(&e);
    check(t[0].contains("AWS_REGION") && t[1].contains("SSM_PREFIX"), &format!("missing errors must be AWS_REGION then SSM_PREFIX, got {:?}", t));
    let e = errs(&[]);
    let t = texts(&e).join("\n");
    check(e.len() == 4, &format!("empty env must give 4 errors, got {}", e.len()));
    let (a, b, c, d) = (pos(&t, "AWS_REGION"), pos(&t, "S3_BUCKET"), pos(&t, "SSM_PREFIX"), pos(&t, "ADMIN_KEY"));
    check(a < b && b < c && c < d && d != usize::MAX, "all four vars named in order AWS_REGION, S3_BUCKET, SSM_PREFIX, ADMIN_KEY");
    let e = errs(&with(&[("S3_BUCKET", "   ")]));
    check(e.len() == 1 && texts(&e)[0].contains("S3_BUCKET"), "whitespace-only value must count as missing");
    let e = errs(&with(&[("AWS_REGION", "")]));
    check(e.len() == 1 && texts(&e)[0].contains("AWS_REGION"), "empty value must count as missing");

    // 2. short admin key
    let e = errs(&with(&[("ADMIN_KEY", "Zq7!xK2m")]));
    check(e.len() == 1, "8-char ADMIN_KEY must give exactly one error");
    let t = texts(&e)[0].clone();
    check(t.contains("ADMIN_KEY") && t.contains("16") && t.contains("openssl rand"), &format!("short key message needs name, 16 and how to generate: {}", t));
    check(!t.contains("Zq7!xK2m"), "short key message leaks the key");
    check(!format!("{:?}", e).contains("Zq7!xK2m"), "short key error Debug leaks the key");
    check(errs(&with(&[("ADMIN_KEY", "0123456789abcdef")])).is_empty(), "16-char ADMIN_KEY must be accepted");
    check(!errs(&with(&[("ADMIN_KEY", "0123456789abcde")])).is_empty(), "15-char ADMIN_KEY must be refused");

    // 3. defaults
    let c = Config::from_env(env(&FULL)).unwrap_or_else(|e| { eprintln!("CHECKFAIL: valid env refused: {:?}", texts(&e)); std::process::exit(1) });
    check(c.port == 8080, "default port must be 8080");
    check(c.base_url == "http://localhost:8080", &format!("default base_url wrong: {}", c.base_url));
    check(c.region == "us-east-1" && c.bucket == "b", "region/bucket not carried");
    let c = Config::from_env(env(&with(&[("BASE_URL", "https://artifacts.orkes.io/")]))).ok().expect("base url");
    check(c.base_url == "https://artifacts.orkes.io", &format!("trailing slash not stripped: {}", c.base_url));
    let c = Config::from_env(env(&with(&[("PORT", "9191")]))).ok().expect("port");
    check(c.port == 9191 && c.base_url == "http://localhost:9191", "PORT=9191 must set port and default base url");

    // 4. bad optional with a missing required, one pass
    let e = errs(&[("AWS_REGION", "r"), ("SSM_PREFIX", "/p"), ("ADMIN_KEY", KEY), ("PORT", "abc")]);
    let t = texts(&e).join("\n");
    check(e.len() == 2 && t.contains("S3_BUCKET") && t.contains("PORT"), &format!("must name S3_BUCKET and PORT together: {:?}", t));
    check(pos(&t, "S3_BUCKET") < pos(&t, "PORT"), "required errors come before PORT");
    check(!errs(&with(&[("PORT", "0")])).is_empty(), "PORT 0 must be refused");
    check(!errs(&with(&[("PORT", "70000")])).is_empty(), "PORT 70000 must be refused");

    // 5. ssm prefix
    for p in ["artifact-vault/prod/", "/artifact-vault/prod"] {
        let c = Config::from_env(env(&with(&[("SSM_PREFIX", p)]))).ok().expect("prefix accepted");
        check(c.ssm_prefix == "/artifact-vault/prod", &format!("prefix {:?} -> {:?}", p, c.ssm_prefix));
    }
    for p in ["/", "bad prefix", "/a b/c"] {
        let e = errs(&with(&[("SSM_PREFIX", p)]));
        check(e.len() == 1 && texts(&e)[0].contains("SSM_PREFIX"), &format!("prefix {:?} must be refused naming SSM_PREFIX", p));
    }

    // 6. debug redaction
    let c = Config::from_env(env(&FULL)).ok().expect("cfg");
    let dbg = format!("{:?}", c);
    check(!dbg.contains(KEY) && !dbg.contains(&KEY[..12]), "Debug of Config leaks admin key");
    check(dbg.to_lowercase().contains("redacted"), &format!("Debug must show a redacted placeholder: {}", dbg));
    check(c.admin_key.verify(KEY) && !c.admin_key.verify("0123456789abcdefghi"), "admin key verify wrong");
    println!("OK");
}
RS
OUT="$(cd "$T" && cargo run --quiet 2>&1)" || { echo "FAIL: $(printf '%s' "$OUT" | grep -m1 -E 'CHECKFAIL|error' | head -c 300)"; exit 1; }
printf '%s' "$OUT" | grep -q '^OK$' || { echo "FAIL: no OK from config check"; exit 1; }
echo "core-config OK"
