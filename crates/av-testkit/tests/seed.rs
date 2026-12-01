//! Seed set: counts after the shift, every stored object re-hashes to its record,
//! and live seeded links download over HTTP with their seed keys.
use av_core::{LinkState, ObjectStore};
use av_testkit::seed::{self, SeedOpts};
use av_testkit::{MemStore, TestClock};
use futures::StreamExt;
use sha2::{Digest, Sha256};
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};

#[tokio::test]
async fn seed_counts_and_hashes() {
    let store = MemStore::new();
    let clock = TestClock::new();
    let sum = seed::load(&store, &clock, SeedOpts::default());
    assert_eq!((sum.links, sum.active, sum.expired, sum.revoked, sum.downloads), (806, 315, 427, 64, 3735));
    assert_eq!(sum.plaintext_keys.len(), 806);
    let mut n = 0;
    for rec in store.links_snapshot() {
        let mut body = ObjectStore::get(&store, &rec.object, None).await.unwrap();
        assert_eq!(body.content_length, rec.size, "{}", rec.id);
        let mut h = Sha256::new();
        while let Some(c) = body.stream.next().await {
            h.update(&c.unwrap());
        }
        assert_eq!(hex::encode(h.finalize()), rec.sha256, "hash of {}", rec.id);
        n += 1;
    }
    assert_eq!(n, 806);
    // the seed's keys hash to the stored key hashes
    for rec in store.links_snapshot() {
        let k = &sum.plaintext_keys[&rec.id];
        assert_eq!(hex::encode(Sha256::digest(k.as_bytes())), rec.key_sha256, "key of {}", rec.id);
    }
    println!("seed counts and hashes ok");
}

#[tokio::test]
async fn seeded_links_download_over_http() {
    // parent-side copy only to know ids, states and keys
    let store = MemStore::new();
    let clock = TestClock::new();
    let sum = seed::load(&store, &clock, SeedOpts::default());
    let mut active: Vec<_> = store
        .links_snapshot()
        .into_iter()
        .filter(|r| matches!(r.state(av_core::Clock::now(&clock)), LinkState::Active))
        .collect();
    active.sort_by(|a, b| a.id.cmp(&b.id));
    let mut picks: Vec<_> = active.iter().filter(|r| r.id.starts_with("Edg") && r.id != "EdgE1GiB").cloned().collect();
    picks.extend(active.iter().filter(|r| !r.id.starts_with("Edg")).take(20).cloned());

    let exe = env!("CARGO_BIN_EXE_av-testserver");
    let mut child = Command::new(exe)
        .env("AV_SEED", "full")
        .env("ADMIN_KEY", "test-admin-key-0123456789abcdef")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn av-testserver");
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut base = String::new();
    for l in lines.by_ref() {
        let l = l.unwrap();
        if let Some(b) = l.strip_prefix("LISTENING ") {
            base = b.trim().to_string();
            break;
        }
    }
    assert!(!base.is_empty(), "server never announced LISTENING");

    let client = reqwest::Client::new();
    let mut ok = 0;
    for r in &picks {
        let key = &sum.plaintext_keys[&r.id];
        let mut url = reqwest::Url::parse(&base).unwrap();
        url.path_segments_mut().unwrap().extend(["f", r.id.as_str(), r.name.as_str()]);
        let resp = client.get(url).header("X-Api-Key", key).send().await.unwrap();
        assert_eq!(resp.status().as_u16(), 200, "{}", r.id);
        assert_eq!(resp.headers()["x-checksum-sha256"].to_str().unwrap(), r.sha256, "{}", r.id);
        let bytes = resp.bytes().await.unwrap();
        assert_eq!(bytes.len() as u64, r.size, "{}", r.id);
        assert_eq!(hex::encode(Sha256::digest(&bytes)), r.sha256, "{}", r.id);
        ok += 1;
    }
    let _ = child.kill();
    let _ = child.wait();
    assert!(ok > 0);
    println!("downloaded {ok} seeded links");
}
