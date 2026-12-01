//! J4: wrong/missing key -> 401, unknown id -> 404, throttled store -> 503 with Retry-After (never 401),
//! constant-time key check, isolation from unknown-id floods.
mod common;
use common::*;
use std::time::{Duration, Instant};

const UNKNOWN: &str = "ZZZZZZZZ";

fn one_sentence(r: &RawResp) {
    let t = r.text();
    assert!(t.len() <= 201 && t.ends_with('\n'), "body not one short line: {t:?}");
    assert_eq!(t.trim_end().lines().count(), 1, "body not one line: {t:?}");
    assert!(r.header("content-type").unwrap_or("").starts_with("text/plain"), "content-type");
    assert!(!r.reason.is_empty(), "empty reason phrase");
}

#[tokio::test]
async fn wrong_missing_unknown_and_foreign_keys() {
    let s = Server::start(Opts::default());
    let a = s.upload(UploadReq::new("a.bin", mib(1)).seed(1)).await;
    let b = s.upload(UploadReq::new("b.bin", mib(1)).seed(2)).await;
    assert_eq!(a.status, 201);
    let (path, key) = (a.path(), a.api_key());
    let trunc = &key[..key.len() - 1];

    let wrong = raw_get(s.port, &path, &[("X-Api-Key", trunc)]);
    assert_eq!(wrong.status, 401, "wrong key must be 401");
    let none = raw_get(s.port, &path, &[]);
    assert_eq!(none.status, 401, "missing key must be 401");
    for r in [&wrong, &none] {
        one_sentence(r);
        assert!(r.header("www-authenticate").unwrap_or("").contains("Basic"), "WWW-Authenticate challenge");
        assert!(!r.text().contains(trunc) && !r.text().contains(&key[..12]));
    }
    assert_ne!(wrong.text(), none.text(), "wrong and missing bodies must differ");
    assert_ne!(wrong.reason, "", "reason phrase");

    let unk = raw_get(s.port, &format!("/f/{UNKNOWN}/x.bin"), &[("X-Api-Key", &key)]);
    assert_eq!(unk.status, 404);
    one_sentence(&unk);

    let foreign = raw_get(s.port, &path, &[("X-Api-Key", &b.api_key())]);
    assert_eq!(foreign.status, 401, "another link's key must not open this link");
    assert!(foreign.body.len() < 300, "no file bytes");

    let ok = s.get(&path, KeyForm::Header(&key)).await;
    assert_eq!(ok.status().as_u16(), 200);
    println!("j4 keys ok");
}

#[tokio::test]
async fn throttled_store_is_503_with_retry_after() {
    let s = Server::start(Opts::default());
    let a = s.upload(UploadReq::new("a.bin", mib(1))).await;
    let (path, key) = (a.path(), a.api_key());
    s.fault("target=links&kind=throttle&count=3").await;
    for _ in 0..2 {
        let r = raw_get(s.port, &path, &[("X-Api-Key", &key)]);
        assert_eq!(r.status, 503, "throttled key store must be 503, never 401");
        assert!(r.header("retry-after").is_some(), "Retry-After missing");
        one_sentence(&r);
    }
    s.fault("target=links&kind=unavailable&count=1").await;
    let r = raw_get(s.port, &path, &[("X-Api-Key", &key)]);
    assert_eq!(r.status, 503);
    assert!(r.header("retry-after").is_some());
    s.clear_faults().await;
    assert_eq!(s.get(&path, KeyForm::Header(&key)).await.status().as_u16(), 200);
    println!("j4 503 ok");
}

#[tokio::test]
async fn key_check_timing_and_flood_isolation() {
    let s = Server::start(Opts::default());
    let a = s.upload(UploadReq::new("a.bin", mib(8))).await;
    let (path, key) = (a.path(), a.api_key());
    let mut early = key.clone();
    early.replace_range(0..1, if key.starts_with('a') { "b" } else { "a" });
    let mut late = key.clone();
    let last = if key.ends_with('a') { "b" } else { "a" };
    late.replace_range(key.len() - 1.., last);
    let (mut e, mut l) = (vec![], vec![]);
    for i in 0..400 {
        let (k, v) = if i % 2 == 0 { (&early, &mut e) } else { (&late, &mut l) };
        let t = Instant::now();
        let r = s.get(&path, KeyForm::Header(k)).await;
        v.push(t.elapsed());
        assert_eq!(r.status().as_u16(), 401);
    }
    let (pe, pl) = (percentile(e, 95.0), percentile(l, 95.0));
    let diff = if pe > pl { pe - pl } else { pl - pe };
    assert!(diff <= Duration::from_millis(5), "key-check p95 differs by {diff:?}");
    assert!(pe <= Duration::from_millis(300) && pl <= Duration::from_millis(300), "401 p95 too slow");

    // 200 unknown-id requests in 10 s beside one concurrent valid download: 0 errors.
    let (base, key2, path2) = (s.base.clone(), key.clone(), path.clone());
    let client = s.client.clone();
    let dl = tokio::spawn(async move {
        let mut n = 0;
        let end = Instant::now() + Duration::from_secs(8);
        while Instant::now() < end {
            let r = client.get(format!("{base}{path2}")).header("X-Api-Key", &key2).send().await.unwrap();
            assert_eq!(r.status().as_u16(), 200);
            n += r.bytes().await.unwrap().len();
        }
        n
    });
    let start = Instant::now();
    for i in 0..200 {
        let id = format!("Zz{}", 100000 + i).replace('0', "A").replace('l', "k");
        let id: String = id.chars().take(8).collect::<String>();
        let id = if id.len() < 8 { format!("{id:Z<8}") } else { id };
        let r = s.get(&format!("/f/{id}/x.bin"), KeyForm::Header(&key)).await;
        assert_eq!(r.status().as_u16(), 404, "unknown id {id}");
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    assert!(start.elapsed() < Duration::from_secs(10), "flood took too long");
    assert!(dl.await.unwrap() >= mib(8) as usize, "concurrent download failed");
    println!("j4 timing/flood ok");
}
