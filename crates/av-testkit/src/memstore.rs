//! MemStore: LinkStore + ObjectStore with file-backed objects, virtual pattern blobs,
//! write-once facts / download records, fault injection and call counters.
use async_trait::async_trait;
use av_core::{
    ByteRange, DownloadEvent, Facts, LinkId, LinkRecord, LinkStore, ObjectBody, ObjectMeta, ObjectStore, StoreError,
    UploadSink,
};
use bytes::Bytes;
use futures::stream::{BoxStream, StreamExt};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

const CHUNK: u64 = 64 * 1024;

pub fn splitmix64(x: u64) -> u64 {
    let mut z = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Byte `i` of the pattern is byte `i%8` (little endian) of `splitmix64(seed ^ (i/8))`.
pub fn pattern_fill(seed: u64, offset: u64, out: &mut [u8]) {
    let mut pos = 0usize;
    while pos < out.len() {
        let i = offset + pos as u64;
        let word = splitmix64(seed ^ (i / 8)).to_le_bytes();
        let skip = (i % 8) as usize;
        let n = (8 - skip).min(out.len() - pos);
        out[pos..pos + n].copy_from_slice(&word[skip..skip + n]);
        pos += n;
    }
}

pub fn pattern_stream(seed: u64, start: u64, len: u64) -> BoxStream<'static, Result<Bytes, std::io::Error>> {
    futures::stream::unfold((start, len), move |(pos, rem)| async move {
        if rem == 0 {
            return None;
        }
        let n = rem.min(CHUNK) as usize;
        let mut v = vec![0u8; n];
        pattern_fill(seed, pos, &mut v);
        Some((Ok(Bytes::from(v)), (pos + n as u64, rem - n as u64)))
    })
    .boxed()
}

/// Lowercase hex SHA-256 of the first `len` pattern bytes.
pub fn pattern_sha256(seed: u64, len: u64) -> String {
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut pos = 0u64;
    while pos < len {
        let n = (len - pos).min(buf.len() as u64) as usize;
        pattern_fill(seed, pos, &mut buf[..n]);
        h.update(&buf[..n]);
        pos += n as u64;
    }
    hex::encode(h.finalize())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Links,
    Objects,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    Get,
    Create,
    Put,
    BeginUpload,
    Write,
    Finish,
    PutFacts,
    GetObject,
    RecordDownload,
}

impl Method {
    pub fn parse(s: &str) -> Option<Method> {
        Some(match s {
            "get" => Method::Get,
            "create" => Method::Create,
            "put" => Method::Put,
            "begin_upload" => Method::BeginUpload,
            "write" => Method::Write,
            "finish" => Method::Finish,
            "put_facts" => Method::PutFacts,
            "get_object" => Method::GetObject,
            "record_download" => Method::RecordDownload,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug)]
pub enum FaultKind {
    Throttle { retry_after_secs: u32 },
    Unavailable,
    Slow(Duration),
}

#[derive(Clone, Debug)]
pub struct FaultSpec {
    pub target: Target,
    pub method: Option<Method>,
    pub kind: FaultKind,
    /// `Some(n)`: applies to the next n matching calls; `None`: until cleared.
    pub remaining: Option<u32>,
}

#[derive(Clone)]
enum Blob {
    File { path: PathBuf, len: u64 },
    Pattern { seed: u64, len: u64 },
}

struct Obj {
    blob: Blob,
    name: String,
    uploaded_at: String,
    id: String,
}

#[derive(Default)]
struct Inner {
    links: HashMap<String, LinkRecord>,
    objects: HashMap<String, Obj>,
    facts: HashMap<String, Value>,
    events: Vec<(String, String, Value)>, // (key, id, json)
    faults: Vec<FaultSpec>,
}

struct Shared {
    inner: Mutex<Inner>,
    counters: Mutex<BTreeMap<&'static str, u64>>,
    dir: tempfile::TempDir,
}

#[derive(Clone)]
pub struct MemStore {
    s: Arc<Shared>,
}

impl Default for MemStore {
    fn default() -> Self {
        Self::new()
    }
}

fn rand_tag() -> String {
    format!("{:016x}", rand::random::<u64>())
}

fn pct(s: &str) -> String {
    let mut o = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            o.push(b as char);
        } else {
            o.push_str(&format!("%{:02X}", b));
        }
    }
    o
}

impl Shared {
    fn count(&self, name: &'static str) {
        *self.counters.lock().unwrap().entry(name).or_insert(0) += 1;
    }

    /// Counts the call and applies the first matching fault.
    async fn gate(&self, name: &'static str, target: Target, method: Method) -> Result<(), StoreError> {
        self.count(name);
        self.count(if target == Target::Links { "link_calls" } else { "object_calls" });
        let hit = {
            let mut g = self.inner.lock().unwrap();
            let idx = g
                .faults
                .iter()
                .position(|f| f.target == target && f.method.map_or(true, |m| m == method));
            idx.map(|i| {
                let kind = g.faults[i].kind.clone();
                if let Some(n) = g.faults[i].remaining {
                    if n <= 1 {
                        g.faults.remove(i);
                    } else {
                        g.faults[i].remaining = Some(n - 1);
                    }
                }
                kind
            })
        };
        match hit {
            None => Ok(()),
            Some(FaultKind::Throttle { retry_after_secs }) => Err(StoreError::Throttled { retry_after_secs }),
            Some(FaultKind::Unavailable) => {
                Err(StoreError::Unavailable { aws_code: "ServiceUnavailable".into(), retry_after_secs: 1 })
            }
            Some(FaultKind::Slow(d)) => {
                tokio::time::sleep(d).await;
                Ok(())
            }
        }
    }
}

impl MemStore {
    pub fn new() -> MemStore {
        // Keep every method visible in `/__test/stats`, including methods which
        // have not yet been called.  The test server uses this as an exact
        // before/after snapshot when proving that health checks are store-free.
        let mut counters = BTreeMap::new();
        for name in [
            "links.get",
            "links.create",
            "links.put",
            "links.probe",
            "objects.begin_upload",
            "objects.write",
            "objects.finish",
            "objects.put_facts",
            "objects.get",
            "objects.record_download",
            "objects.probe",
            "link_calls",
            "object_calls",
            "uploads_begun",
            "uploads_finished",
            "uploads_aborted",
        ] {
            counters.insert(name, 0);
        }
        MemStore {
            s: Arc::new(Shared {
                inner: Mutex::new(Inner::default()),
                counters: Mutex::new(counters),
                dir: tempfile::Builder::new().prefix("av-memstore-").tempdir().expect("temp dir"),
            }),
        }
    }

    pub fn set_fault(&self, f: FaultSpec) {
        self.s.inner.lock().unwrap().faults.push(f);
    }
    pub fn clear_faults(&self) {
        self.s.inner.lock().unwrap().faults.clear();
    }

    // ---- seed / inspection helpers: bypass counters and faults ----
    pub fn seed_link(&self, rec: LinkRecord) {
        self.s.inner.lock().unwrap().links.insert(rec.id.clone(), rec);
    }
    pub fn seed_pattern_object(&self, id: &str, name: &str, uploaded_at: &str, seed: u64, len: u64) {
        let key = format!("objects/{id}");
        self.s.inner.lock().unwrap().objects.insert(
            key,
            Obj { blob: Blob::Pattern { seed, len }, name: name.into(), uploaded_at: uploaded_at.into(), id: id.into() },
        );
    }
    pub fn seed_facts(&self, facts: &Facts) {
        self.s.inner.lock().unwrap().facts.insert(facts.id.clone(), serde_json::to_value(facts).unwrap());
    }
    pub fn seed_event(&self, ev: &DownloadEvent) {
        let key = format!("downloads/{}/{}-{}.json", ev.id, ev.completed_at.format("%Y%m%dT%H%M%SZ"), rand_tag());
        self.s.inner.lock().unwrap().events.push((key, ev.id.clone(), serde_json::to_value(ev).unwrap()));
    }
    pub fn link(&self, id: &str) -> Option<LinkRecord> {
        self.s.inner.lock().unwrap().links.get(id).cloned()
    }
    pub fn links_snapshot(&self) -> Vec<LinkRecord> {
        self.s.inner.lock().unwrap().links.values().cloned().collect()
    }
    pub fn download_count(&self, id: &str) -> usize {
        self.s.inner.lock().unwrap().events.iter().filter(|e| e.1 == id).count()
    }

    pub fn stats(&self) -> Value {
        let c = self.s.counters.lock().unwrap().clone();
        let g = self.s.inner.lock().unwrap();
        let mut per: BTreeMap<String, u64> = BTreeMap::new();
        for e in &g.events {
            *per.entry(e.1.clone()).or_insert(0) += 1;
        }
        let get = |k: &str| c.get(k).copied().unwrap_or(0);
        let calls: BTreeMap<&str, u64> = c.iter().map(|(k, v)| (*k, *v)).collect();
        json!({
            "calls": calls,
            "link_calls": get("link_calls"),
            "object_calls": get("object_calls"),
            "uploads_begun": get("uploads_begun"),
            "uploads_finished": get("uploads_finished"),
            "uploads_aborted": get("uploads_aborted"),
            "links": g.links.len(),
            "objects": g.objects.len(),
            "facts": g.facts.len(),
            "download_records": g.events.len(),
            "downloads": per,
        })
    }

    /// Every stored byte of metadata (never object bodies).
    pub fn dump(&self) -> Value {
        let g = self.s.inner.lock().unwrap();
        let links: Vec<Value> = g.links.values().map(|l| serde_json::to_value(l).unwrap()).collect();
        let objects: BTreeMap<&String, Value> = g
            .objects
            .iter()
            .map(|(k, o)| (k, json!({"av-id": o.id, "av-name": pct(&o.name), "av-uploaded-at": o.uploaded_at})))
            .collect();
        let events: Vec<Value> = g.events.iter().map(|e| json!({"key": e.0, "event": e.2})).collect();
        json!({"links": links, "facts": g.facts, "objects": objects, "download_events": events})
    }
}

#[async_trait]
impl LinkStore for MemStore {
    async fn get(&self, id: &LinkId) -> Result<Option<LinkRecord>, StoreError> {
        self.s.gate("links.get", Target::Links, Method::Get).await?;
        Ok(self.s.inner.lock().unwrap().links.get(id.as_str()).cloned())
    }
    async fn create(&self, rec: &LinkRecord) -> Result<(), StoreError> {
        self.s.gate("links.create", Target::Links, Method::Create).await?;
        let mut g = self.s.inner.lock().unwrap();
        if g.links.contains_key(&rec.id) {
            return Err(StoreError::AlreadyExists);
        }
        g.links.insert(rec.id.clone(), rec.clone());
        Ok(())
    }
    async fn put(&self, rec: &LinkRecord) -> Result<(), StoreError> {
        self.s.gate("links.put", Target::Links, Method::Put).await?;
        self.s.inner.lock().unwrap().links.insert(rec.id.clone(), rec.clone());
        Ok(())
    }
    async fn probe(&self) -> Result<(), StoreError> {
        self.s.count("links.probe");
        self.s.count("link_calls");
        Ok(())
    }
}

struct MemSink {
    s: Arc<Shared>,
    tmp: PathBuf,
    file: tokio::fs::File,
    len: u64,
    key: String,
    id: String,
    name: String,
    uploaded_at: String,
    done: bool,
}

/// A sink dropped without `finish`/`abort` (the request future was cancelled) still leaves no object behind.
impl Drop for MemSink {
    fn drop(&mut self) {
        if !self.done {
            let _ = std::fs::remove_file(&self.tmp);
            self.s.count("uploads_aborted");
        }
    }
}

#[async_trait]
impl UploadSink for MemSink {
    async fn write(&mut self, chunk: Bytes) -> Result<(), StoreError> {
        self.s.gate("objects.write", Target::Objects, Method::Write).await?;
        self.file.write_all(&chunk).await.map_err(|_| StoreError::Other { aws_code: "IoError".into() })?;
        self.len += chunk.len() as u64;
        Ok(())
    }
    async fn finish(mut self: Box<Self>) -> Result<(), StoreError> {
        self.done = true;
        if let Err(e) = self.s.gate("objects.finish", Target::Objects, Method::Finish).await {
            let _ = tokio::fs::remove_file(&self.tmp).await;
            self.s.count("uploads_aborted");
            return Err(e);
        }
        let _ = self.file.flush().await;
        let dest = self.s.dir.path().join(self.key.replace('/', "_"));
        if tokio::fs::rename(&self.tmp, &dest).await.is_err() {
            self.s.count("uploads_aborted");
            return Err(StoreError::Other { aws_code: "IoError".into() });
        }
        self.s.inner.lock().unwrap().objects.insert(
            self.key.clone(),
            Obj {
                blob: Blob::File { path: dest, len: self.len },
                name: self.name.clone(),
                uploaded_at: self.uploaded_at.clone(),
                id: self.id.clone(),
            },
        );
        self.s.count("uploads_finished");
        Ok(())
    }
    async fn abort(mut self: Box<Self>) {
        self.done = true;
        let _ = tokio::fs::remove_file(&self.tmp).await;
        self.s.count("uploads_aborted");
    }
}

#[async_trait]
impl ObjectStore for MemStore {
    async fn begin_upload(&self, meta: &ObjectMeta) -> Result<Box<dyn UploadSink>, StoreError> {
        self.s.gate("objects.begin_upload", Target::Objects, Method::BeginUpload).await?;
        let tmp = self.s.dir.path().join(format!("tmp-{}-{}", meta.id.as_str(), rand_tag()));
        let file = tokio::fs::File::create(&tmp).await.map_err(|_| StoreError::Other { aws_code: "IoError".into() })?;
        self.s.count("uploads_begun");
        Ok(Box::new(MemSink {
            s: self.s.clone(),
            tmp,
            file,
            len: 0,
            key: format!("objects/{}", meta.id.as_str()),
            id: meta.id.as_str().to_string(),
            name: meta.name.clone(),
            uploaded_at: meta.uploaded_at.format("%Y-%m-%dT%H:%M:%SZ").to_string(),
            done: false,
        }))
    }

    async fn put_facts(&self, facts: &Facts) -> Result<(), StoreError> {
        self.s.gate("objects.put_facts", Target::Objects, Method::PutFacts).await?;
        let mut g = self.s.inner.lock().unwrap();
        if g.facts.contains_key(&facts.id) {
            return Err(StoreError::AlreadyExists);
        }
        g.facts.insert(facts.id.clone(), serde_json::to_value(facts).unwrap());
        Ok(())
    }

    async fn get(&self, key: &str, range: Option<ByteRange>) -> Result<ObjectBody, StoreError> {
        self.s.gate("objects.get", Target::Objects, Method::GetObject).await?;
        let blob = {
            let g = self.s.inner.lock().unwrap();
            g.objects.get(key).map(|o| o.blob.clone()).ok_or(StoreError::NotFound)?
        };
        let len = match &blob {
            Blob::File { len, .. } | Blob::Pattern { len, .. } => *len,
        };
        let (start, count) = match range {
            Some(r) => (r.start, r.end_inclusive.saturating_sub(r.start) + 1),
            None => (0, len),
        };
        let count = count.min(len.saturating_sub(start));
        let stream: BoxStream<'static, Result<Bytes, std::io::Error>> = match blob {
            Blob::Pattern { seed, .. } => pattern_stream(seed, start, count),
            Blob::File { path, .. } => {
                let mut f = tokio::fs::File::open(&path).await.map_err(|_| StoreError::NotFound)?;
                f.seek(std::io::SeekFrom::Start(start)).await.map_err(|_| StoreError::Other { aws_code: "IoError".into() })?;
                futures::stream::unfold((f, count), |(mut f, rem)| async move {
                    if rem == 0 {
                        return None;
                    }
                    let mut buf = vec![0u8; rem.min(CHUNK) as usize];
                    match f.read(&mut buf).await {
                        Ok(0) => Some((Err(std::io::ErrorKind::UnexpectedEof.into()), (f, 0))),
                        Ok(k) => {
                            buf.truncate(k);
                            Some((Ok(Bytes::from(buf)), (f, rem - k as u64)))
                        }
                        Err(e) => Some((Err(e), (f, 0))),
                    }
                })
                .boxed()
            }
        };
        Ok(ObjectBody { content_length: count, stream })
    }

    async fn record_download(&self, ev: &DownloadEvent) -> Result<(), StoreError> {
        self.s.gate("objects.record_download", Target::Objects, Method::RecordDownload).await?;
        let key = format!("downloads/{}/{}-{}.json", ev.id, ev.completed_at.format("%Y%m%dT%H%M%SZ"), rand_tag());
        self.s.inner.lock().unwrap().events.push((key, ev.id.clone(), serde_json::to_value(ev).unwrap()));
        Ok(())
    }

    async fn probe(&self) -> Result<(), StoreError> {
        self.s.count("objects.probe");
        self.s.count("object_calls");
        Ok(())
    }
}
