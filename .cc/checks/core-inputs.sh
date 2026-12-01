#!/usr/bin/env bash
# core-check-inputs: parse_ttl, validate_name, validate_note, LinkRecord::state and record JSON/Debug.
set -eu
ROOT="$(git rev-parse --show-toplevel)"
cd "$ROOT"
[ -f crates/av-core/Cargo.toml ] || { echo "FAIL: crates/av-core/Cargo.toml does not exist"; exit 1; }
W="$(mktemp -d "${TMPDIR:-/tmp}/core-inputs.XXXXXX")"
trap 'rm -rf "$W"' EXIT
mkdir -p "$W/src"
cat > "$W/Cargo.toml" <<TOML
[package]
name = "core_inputs_check"
version = "0.0.0"
edition = "2021"
[workspace]
[dependencies]
av-core = { path = "$ROOT/crates/av-core" }
chrono = { version = "0.4", features = ["serde"] }
serde_json = "1"
TOML
[ -f Cargo.lock ] && cp Cargo.lock "$W/Cargo.lock" || true
cat > "$W/src/main.rs" <<'RS'
use av_core::*;
use chrono::{Duration, TimeZone, Utc};

fn fail(m: String) -> ! { println!("FAIL: {m}"); std::process::exit(1) }
macro_rules! ck { ($c:expr, $($a:tt)*) => { if !($c) { fail(format!($($a)*)) } } }

fn rec() -> LinkRecord {
    let up = Utc.with_ymd_and_hms(2026, 12, 1, 10, 0, 0).unwrap() + Duration::nanoseconds(123_456_789);
    let ex = Utc.with_ymd_and_hms(2026, 12, 31, 14, 3, 27).unwrap() + Duration::nanoseconds(987_654_321);
    LinkRecord {
        v: 1, id: "AbCdEfGh".into(), name: "a.zip".into(), size: 5,
        sha256: "0".repeat(64), uploaded_at: up, expires_at: ex,
        key_sha256: "deadbeefcafe".repeat(5) + "abcd",
        note: Some("SECRETNOTE-Helios; x".into()), revoked_at: None,
        object: "objects/AbCdEfGh".into(),
    }
}

fn main() {
    // ttl
    let d = |s: Duration| s;
    for (inp, want) in [
        (None, d(Duration::days(30))), (Some(""), d(Duration::days(30))),
        (Some("30"), Duration::days(30)), (Some("1"), Duration::days(1)), (Some("365"), Duration::days(365)),
        (Some("30d"), Duration::days(30)), (Some("12h"), Duration::hours(12)),
        (Some("90m"), Duration::minutes(90)), (Some("60s"), Duration::seconds(60)),
        (Some("365d"), Duration::days(365)),
    ] {
        match parse_ttl(inp) {
            Ok(g) => ck!(g == want, "parse_ttl({inp:?}) = {g:?}, want {want:?}"),
            Err(e) => fail(format!("parse_ttl({inp:?}) refused: {}", e.code)),
        }
    }
    for inp in ["0", "59s", "366", "366d", "99999999999999999999"] {
        match parse_ttl(Some(inp)) {
            Ok(g) => fail(format!("parse_ttl({inp:?}) accepted as {g:?}")),
            Err(e) => {
                ck!(e.status.as_u16() == 400 && e.code == "ttl_out_of_range", "{inp:?}: {} {}", e.status, e.code);
                ck!(e.sentence.contains("60s") && e.sentence.contains("365d"), "{inp:?}: sentence lacks range: {}", e.sentence);
                ck!(e.sentence.chars().count() <= 200, "{inp:?}: sentence too long");
            }
        }
    }
    for inp in ["abc", "-3", "1.5", "30 d", "2w", "30D"] {
        match parse_ttl(Some(inp)) {
            Ok(g) => fail(format!("parse_ttl({inp:?}) accepted as {g:?}")),
            Err(e) => {
                ck!(e.status.as_u16() == 400 && e.code == "ttl_invalid", "{inp:?}: {} {}", e.status, e.code);
                let s = e.sentence.to_lowercase();
                ck!(s.contains("days") && s.contains("duration"), "{inp:?}: sentence lacks days/duration hint: {}", e.sentence);
            }
        }
    }
    // names
    for n in ["orkes-conductor-5.6.3.zip", "résumé 日本語.zip", "a\"b;c.zip", &"x".repeat(200)] {
        match validate_name(n) {
            Ok(g) => ck!(g == n, "validate_name changed {n:?} to {g:?}"),
            Err(e) => fail(format!("validate_name({n:?}) refused: {}", e.code)),
        }
    }
    let long = "x".repeat(201);
    for n in ["", ".", "..", "a/b.zip", "a\\b.zip", "a\nb.zip", "a\u{7f}b", long.as_str()] {
        match validate_name(n) {
            Ok(g) => fail(format!("validate_name({n:?}) accepted as {g:?}")),
            Err(e) => ck!(e.status.as_u16() == 400 && e.code == "name_invalid", "{n:?}: {} {}", e.status, e.code),
        }
    }
    // notes
    let ok = "Helios Bank prod; ticket SUP-4812";
    match validate_note(ok) { Ok(g) => ck!(g == ok, "note changed: {g:?}"), Err(e) => fail(format!("note refused: {}", e.code)) }
    let ch200 = "é".repeat(200);
    match validate_note(&ch200) { Ok(g) => ck!(g == ch200, "200-char note changed"), Err(e) => fail(format!("200-char note refused: {}", e.code)) }
    for n in ["x".repeat(201), "é".repeat(201), "a\nb".to_string()] {
        match validate_note(&n) {
            Ok(_) => fail(format!("note of {} chars accepted", n.chars().count())),
            Err(e) => ck!(e.status.as_u16() == 400 && e.code == "note_invalid", "{} {}", e.status, e.code),
        }
    }
    // state
    let mut r = rec();
    let t = |h, m, s| Utc.with_ymd_and_hms(2026, 12, 31, h, m, s).unwrap();
    r.expires_at = t(14, 3, 27);
    ck!(matches!(r.state(t(14, 3, 26)), LinkState::Active), "not active at 14:03:26");
    ck!(matches!(r.state(t(14, 3, 27)), LinkState::Expired), "not expired at 14:03:27");
    r.revoked_at = Some(t(10, 0, 0));
    ck!(matches!(r.state(t(14, 3, 20)), LinkState::Revoked), "revoked not revoked before expiry");
    ck!(matches!(r.state(t(15, 0, 0)), LinkState::Revoked), "revoked does not win over expired");
    // json
    let mut r = rec();
    r.revoked_at = Some(Utc.with_ymd_and_hms(2026, 12, 2, 1, 2, 3).unwrap() + Duration::nanoseconds(555_000_000));
    let js = serde_json::to_string(&r).unwrap_or_else(|e| fail(format!("serialize: {e}")));
    let v: serde_json::Value = serde_json::from_str(&js).unwrap();
    for k in ["uploaded_at", "expires_at", "revoked_at"] {
        let s = v[k].as_str().unwrap_or_else(|| fail(format!("{k} not a string in {js}")));
        ck!(s.ends_with('Z') && !s.contains('.') && s.len() == 20, "{k} = {s:?}, want second precision UTC Z");
    }
    ck!(v["expires_at"] == "2026-12-31T14:03:27Z", "expires_at truncated wrongly: {}", v["expires_at"]);
    let back: LinkRecord = serde_json::from_str(&js).unwrap_or_else(|e| fail(format!("deserialize: {e}")));
    ck!(back.expires_at == Utc.with_ymd_and_hms(2026, 12, 31, 14, 3, 27).unwrap(), "round-trip expires_at {:?}", back.expires_at);
    ck!(back.key_sha256 == r.key_sha256 && back.note == r.note && back.name == r.name, "round-trip lost fields");
    let mut n = rec(); n.note = None;
    let v: serde_json::Value = serde_json::from_str(&serde_json::to_string(&n).unwrap()).unwrap();
    ck!(v.get("note").is_none() && v.get("revoked_at").is_none(), "None note/revoked_at should be omitted");
    let dbg = format!("{:?}", r);
    ck!(!dbg.contains(&r.key_sha256) && !dbg.contains("deadbeefcafe"), "Debug shows key_sha256");
    ck!(!dbg.contains("SECRETNOTE"), "Debug shows note");
    println!("OK");
}
RS
export CARGO_TARGET_DIR="$W/target"
cargo build --quiet --manifest-path "$W/Cargo.toml" 2>"$W/build.log" || { echo "FAIL: throwaway crate does not build against av-core: $(grep -m1 -E '^error' "$W/build.log")"; exit 1; }
out="$("$W/target/debug/core_inputs_check" 2>&1)" || { echo "$out" | head -1; exit 1; }
echo "$out" | tail -1
