//! MemStore semantics: create/overwrite, write-once facts, upload sink, ranges, faults, counters.
use av_core::{ByteRange, DownloadEvent, Facts, LinkId, LinkRecord, LinkStore, ObjectMeta, ObjectStore, StoreError};
use av_testkit::{pattern_sha256, FaultKind, FaultSpec, MemStore, Method, Target};
use chrono::{TimeZone, Utc};
use futures::StreamExt;

fn rec(id: &str) -> LinkRecord {
    let t = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
    LinkRecord {
        v: 1,
        id: id.into(),
        name: "a.bin".into(),
        size: 3,
        sha256: "0".repeat(64),
        uploaded_at: t,
        expires_at: t + chrono::Duration::days(30),
        key_sha256: "1".repeat(64),
        note: None,
        revoked_at: None,
        object: format!("objects/{id}"),
    }
}

fn meta(id: &LinkId) -> ObjectMeta {
    ObjectMeta { id: id.clone(), name: "a b.bin".into(), uploaded_at: Utc::now() }
}

async fn collect(mut b: av_core::ObjectBody) -> Vec<u8> {
    let mut v = Vec::new();
    while let Some(c) = b.stream.next().await {
        v.extend_from_slice(&c.unwrap());
    }
    v
}

fn stat(s: &MemStore, k: &str) -> u64 {
    s.stats()["calls"][k].as_u64().unwrap_or(0)
}

#[tokio::test]
async fn links_create_put_get() {
    let s = MemStore::new();
    let id = LinkId::generate();
    assert!(LinkStore::get(&s, &id).await.unwrap().is_none());
    let r = rec(id.as_str());
    s.create(&r).await.unwrap();
    assert!(matches!(s.create(&r).await, Err(StoreError::AlreadyExists)));
    let mut r2 = r.clone();
    r2.revoked_at = Some(Utc::now());
    s.put(&r2).await.unwrap();
    assert!(LinkStore::get(&s, &id).await.unwrap().unwrap().revoked_at.is_some());
    println!("links ok");
}

#[tokio::test]
async fn upload_range_abort_and_facts() {
    let s = MemStore::new();
    let id = LinkId::generate();
    let mut sink = s.begin_upload(&meta(&id)).await.unwrap();
    sink.write(bytes::Bytes::from_static(b"hello ")).await.unwrap();
    sink.write(bytes::Bytes::from_static(b"world")).await.unwrap();
    let key = format!("objects/{}", id.as_str());
    // invisible before finish
    assert!(matches!(ObjectStore::get(&s, &key, None).await, Err(StoreError::NotFound)));
    sink.finish().await.unwrap();
    let body = ObjectStore::get(&s, &key, None).await.unwrap();
    assert_eq!(body.content_length, 11);
    assert_eq!(collect(body).await, b"hello world");
    let part = ObjectStore::get(&s, &key, Some(ByteRange { start: 6, end_inclusive: 8 })).await.unwrap();
    assert_eq!(part.content_length, 3);
    assert_eq!(collect(part).await, b"wor");

    // abort leaves nothing
    let id2 = LinkId::generate();
    let mut sink = s.begin_upload(&meta(&id2)).await.unwrap();
    sink.write(bytes::Bytes::from_static(b"x")).await.unwrap();
    sink.abort().await;
    assert!(matches!(ObjectStore::get(&s, &format!("objects/{}", id2.as_str()), None).await, Err(StoreError::NotFound)));
    let st = s.stats();
    assert_eq!(st["uploads_begun"], 2);
    assert_eq!(st["uploads_finished"], 1);
    assert_eq!(st["uploads_aborted"], 1);

    // write-once facts
    let f = Facts {
        id: id.as_str().into(),
        name: "a".into(),
        size: 11,
        sha256: "0".repeat(64),
        uploaded_at: Utc::now(),
    };
    s.put_facts(&f).await.unwrap();
    assert!(matches!(s.put_facts(&f).await, Err(StoreError::AlreadyExists)));
    println!("objects ok");
}

#[tokio::test]
async fn download_records_are_counted() {
    let s = MemStore::new();
    for _ in 0..3 {
        s.record_download(&DownloadEvent {
            id: "abc".into(),
            completed_at: Utc::now(),
            bytes_sent: 1,
            range_start: 0,
            user_agent: None,
        })
        .await
        .unwrap();
    }
    assert_eq!(s.download_count("abc"), 3);
    assert_eq!(s.stats()["download_records"], 3);
    assert_eq!(s.stats()["downloads"]["abc"], 3);
}

#[tokio::test]
async fn faults_one_shot_and_method_scoped() {
    let s = MemStore::new();
    let id = LinkId::generate();
    s.set_fault(FaultSpec {
        target: Target::Links,
        method: Some(Method::Get),
        kind: FaultKind::Throttle { retry_after_secs: 7 },
        remaining: Some(1),
    });
    // create is not narrowed in: passes
    s.create(&rec(id.as_str())).await.unwrap();
    assert!(matches!(LinkStore::get(&s, &id).await, Err(StoreError::Throttled { retry_after_secs: 7 })));
    assert!(LinkStore::get(&s, &id).await.unwrap().is_some()); // one-shot spent

    s.set_fault(FaultSpec { target: Target::Objects, method: None, kind: FaultKind::Unavailable, remaining: None });
    assert!(matches!(s.begin_upload(&meta(&id)).await, Err(StoreError::Unavailable { .. })));
    assert!(s.probe_ok().await); // probe never faulted
    s.clear_faults();
    assert!(s.begin_upload(&meta(&id)).await.is_ok());
}

trait ProbeOk {
    async fn probe_ok(&self) -> bool;
}
impl ProbeOk for MemStore {
    async fn probe_ok(&self) -> bool {
        ObjectStore::probe(self).await.is_ok() && LinkStore::probe(self).await.is_ok()
    }
}

#[tokio::test]
async fn counters_and_pattern_objects() {
    let s = MemStore::new();
    let before = stat(&s, "links.get");
    let _ = LinkStore::get(&s, &LinkId::generate()).await;
    assert_eq!(stat(&s, "links.get"), before + 1);
    assert_eq!(s.stats()["link_calls"], 1);

    s.seed_pattern_object("PatternA", "p.bin", "2026-01-01T00:00:00Z", 42, 1000);
    let body = ObjectStore::get(&s, "objects/PatternA", Some(ByteRange { start: 990, end_inclusive: 5000 })).await.unwrap();
    assert_eq!(body.content_length, 10); // clamped to the object
    let full = collect(ObjectStore::get(&s, "objects/PatternA", None).await.unwrap()).await;
    assert_eq!(full.len(), 1000);
    use sha2::{Digest, Sha256};
    assert_eq!(hex::encode(Sha256::digest(&full)), pattern_sha256(42, 1000));
}
