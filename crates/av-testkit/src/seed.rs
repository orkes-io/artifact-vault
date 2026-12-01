//! Seed loader: product/ux/data/{links.json,downloads.csv} shifted to now, with real capped bytes and hashes.
use crate::memstore::{pattern_sha256, MemStore};
use av_core::{Clock, DownloadEvent, Facts, LinkRecord, LinkState};
use chrono::{DateTime, Duration, Utc};
use serde_json::Value;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

const GEN_VERSION: u32 = 1;

#[derive(Clone, Debug)]
pub struct SeedOpts {
    pub cap: u64,
    pub big_cap: u64,
    /// Only the `Edg*` named edge cases (counts are not asserted).
    pub named_only: bool,
}

impl Default for SeedOpts {
    fn default() -> Self {
        SeedOpts { cap: 1 << 20, big_cap: 64 << 20, named_only: false }
    }
}

#[derive(Debug, Default)]
pub struct SeedSummary {
    pub links: usize,
    pub active: usize,
    pub expired: usize,
    pub revoked: usize,
    pub downloads: usize,
    pub plaintext_keys: HashMap<String, String>,
    pub stated_size: HashMap<String, u64>,
}

pub fn data_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../product/ux/data")
}

pub fn fnv64(s: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn ts(v: &Value, delta: Duration) -> Option<DateTime<Utc>> {
    let s = v.as_str()?;
    Some(DateTime::parse_from_rfc3339(s).ok()?.with_timezone(&Utc) + delta)
}

fn hash_all(items: &[(String, u64)]) -> HashMap<String, String> {
    let out = Mutex::new(HashMap::new());
    let next = AtomicUsize::new(0);
    let workers = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2);
    std::thread::scope(|sc| {
        for _ in 0..workers {
            sc.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::SeqCst);
                let Some((id, len)) = items.get(i) else { break };
                let h = pattern_sha256(fnv64(id), *len);
                out.lock().unwrap().insert(id.clone(), h);
            });
        }
    });
    out.into_inner().unwrap()
}

/// Real SHA-256 of every object's capped pattern bytes, cached in the temp dir.
fn hashes(items: &[(String, u64)], opts: &SeedOpts) -> HashMap<String, String> {
    let path = std::env::temp_dir().join(format!("av-seed-sha256-v{GEN_VERSION}-{}-{}.json", opts.cap, opts.big_cap));
    if let Some(cached) = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice::<HashMap<String, (u64, String)>>(&b).ok()) {
        let ok = items.iter().all(|(id, len)| cached.get(id).map_or(false, |(l, _)| l == len));
        if ok && !items.is_empty() {
            let picks: Vec<(String, u64)> =
                (0..3).map(|_| items[rand::random::<usize>() % items.len()].clone()).collect();
            let fresh = hash_all(&picks);
            if picks.iter().all(|(id, _)| fresh.get(id) == cached.get(id).map(|c| &c.1)) {
                return items.iter().map(|(id, _)| (id.clone(), cached[id].1.clone())).collect();
            }
        }
    }
    let h = hash_all(items);
    let store: HashMap<String, (u64, String)> =
        items.iter().map(|(id, len)| (id.clone(), (*len, h[id].clone()))).collect();
    // Write then rename, so a parallel test process never reads a half-written cache.
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    if std::fs::write(&tmp, serde_json::to_vec(&store).unwrap()).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
    h
}

pub fn load(store: &MemStore, clock: &dyn Clock, opts: SeedOpts) -> SeedSummary {
    let dir = data_dir();
    let doc: Value = serde_json::from_slice(&std::fs::read(dir.join("links.json")).expect("links.json")).expect("links.json parse");
    let now = clock.now();
    let anchor = DateTime::parse_from_rfc3339(doc["anchor"].as_str().expect("anchor")).unwrap().with_timezone(&Utc);
    // Whole seconds, so every shifted time keeps the second precision the stores use.
    let delta = Duration::seconds((now - anchor).num_seconds());
    let links: Vec<&Value> = doc["links"]
        .as_array()
        .expect("links array")
        .iter()
        .filter(|l| !opts.named_only || l["id"].as_str().map_or(false, |i| i.starts_with("Edg")))
        .collect();

    let items: Vec<(String, u64)> = links
        .iter()
        .map(|l| {
            let id = l["id"].as_str().unwrap().to_string();
            let stated = l["size"].as_u64().unwrap_or(0);
            let cap = if id == "EdgE1GiB" { opts.big_cap } else { opts.cap };
            (id, stated.min(cap))
        })
        .collect();
    let hs = hashes(&items, &opts);

    let mut sum = SeedSummary::default();
    for (l, (id, len)) in links.iter().zip(items.iter()) {
        let uploaded = ts(&l["uploaded"], delta).expect("uploaded");
        let rec = LinkRecord {
            v: 1,
            id: id.clone(),
            name: l["name"].as_str().unwrap().to_string(),
            size: *len,
            sha256: hs[id].clone(),
            uploaded_at: uploaded,
            expires_at: ts(&l["expires"], delta).expect("expires"),
            key_sha256: l["api_key_sha256"].as_str().unwrap().to_string(),
            note: l["note"].as_str().map(|s| s.to_string()),
            revoked_at: ts(&l["revoked"], delta),
            object: format!("objects/{id}"),
        };
        store.seed_pattern_object(id, &rec.name, &uploaded.format("%Y-%m-%dT%H:%M:%SZ").to_string(), fnv64(id), *len);
        store.seed_facts(&Facts { id: id.clone(), name: rec.name.clone(), size: rec.size, sha256: rec.sha256.clone(), uploaded_at: uploaded });
        match rec.state(now) {
            LinkState::Active => sum.active += 1,
            LinkState::Expired => sum.expired += 1,
            LinkState::Revoked => sum.revoked += 1,
        }
        sum.stated_size.insert(id.clone(), l["size"].as_u64().unwrap_or(0));
        sum.plaintext_keys.insert(id.clone(), l["api_key"].as_str().unwrap_or("").to_string());
        store.seed_link(rec);
        sum.links += 1;
    }

    let csv = std::fs::read_to_string(dir.join("downloads.csv")).expect("downloads.csv");
    let known: std::collections::HashSet<&str> = items.iter().map(|(i, _)| i.as_str()).collect();
    for line in csv.lines().skip(1).filter(|l| !l.is_empty()) {
        // id,completed_at,client_ip,user_agent,bytes: split the first three and the last comma only.
        let mut head = line.splitn(4, ',');
        let (Some(id), Some(at), Some(_ip), Some(rest)) = (head.next(), head.next(), head.next(), head.next()) else {
            continue;
        };
        let Some((ua, bytes)) = rest.rsplit_once(',') else { continue };
        if !known.contains(id) {
            continue;
        }
        let at = DateTime::parse_from_rfc3339(at).unwrap().with_timezone(&Utc) + delta;
        store.seed_event(&DownloadEvent {
            id: id.to_string(),
            completed_at: at,
            bytes_sent: bytes.trim().parse().unwrap_or(0),
            range_start: 0,
            user_agent: Some(ua.to_string()),
        });
        sum.downloads += 1;
    }

    if !opts.named_only {
        assert_eq!(
            (sum.links, sum.active, sum.expired, sum.revoked, sum.downloads),
            (806, 315, 427, 64, 3735),
            "seed counts differ from the product's seed set"
        );
    }
    sum
}
