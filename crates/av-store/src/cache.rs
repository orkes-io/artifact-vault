//! Bounded link cache (positive 10 s, negative 2 s) and the SSM read governor.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use av_core::{LinkRecord, LINK_CACHE_SECS};

const POSITIVE_TTL: Duration = Duration::from_secs(LINK_CACHE_SECS);
const NEGATIVE_TTL: Duration = Duration::from_secs(2);
/// A stale positive entry is kept (never served) this long as the marker "this id was seen valid".
const SEEN_KEEP: Duration = Duration::from_secs(600);
const MAX_ENTRIES: usize = 50_000;
const SWEEP_EVERY: Duration = Duration::from_secs(1);

struct Entry {
    rec: Option<LinkRecord>,
    at: Instant,
}

pub(crate) enum Lookup {
    /// Served from cache (`None` = cached "no such link").
    Fresh(Option<LinkRecord>),
    /// Expired; never served. `seen_positive` = this id was a valid link before.
    Stale { seen_positive: bool },
    Miss,
}

struct Inner {
    map: HashMap<String, Entry>,
    last_sweep: Instant,
}

pub(crate) struct LinkCache {
    inner: Mutex<Inner>,
    epoch: AtomicU64,
}

impl LinkCache {
    pub(crate) fn new() -> LinkCache {
        LinkCache {
            inner: Mutex::new(Inner { map: HashMap::new(), last_sweep: Instant::now() }),
            epoch: AtomicU64::new(0),
        }
    }

    pub(crate) fn lookup(&self, id: &str) -> Lookup {
        let g = self.inner.lock().unwrap();
        match g.map.get(id) {
            None => Lookup::Miss,
            Some(e) => {
                let age = e.at.elapsed();
                let ttl = if e.rec.is_some() { POSITIVE_TTL } else { NEGATIVE_TTL };
                if age < ttl {
                    Lookup::Fresh(e.rec.clone())
                } else {
                    Lookup::Stale { seen_positive: e.rec.is_some() }
                }
            }
        }
    }

    /// Current write epoch; a read that started at epoch `n` may only cache its answer if no
    /// create/put happened since (otherwise it could overwrite newer state with older).
    pub(crate) fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::SeqCst)
    }

    pub(crate) fn insert_if_epoch(&self, id: &str, rec: Option<LinkRecord>, epoch: u64) {
        let mut g = self.inner.lock().unwrap();
        if self.epoch.load(Ordering::SeqCst) != epoch {
            return;
        }
        Self::insert_locked(&mut g, id, rec);
    }

    /// After a successful create/put: synchronous local update, replaces any negative entry.
    pub(crate) fn write_through(&self, id: &str, rec: LinkRecord) {
        let mut g = self.inner.lock().unwrap();
        self.epoch.fetch_add(1, Ordering::SeqCst);
        Self::insert_locked(&mut g, id, Some(rec));
    }

    fn insert_locked(g: &mut Inner, id: &str, rec: Option<LinkRecord>) {
        if g.map.len() >= MAX_ENTRIES {
            g.map.clear();
        } else if g.last_sweep.elapsed() >= SWEEP_EVERY {
            g.last_sweep = Instant::now();
            g.map.retain(|_, e| {
                let age = e.at.elapsed();
                if e.rec.is_some() {
                    age < SEEN_KEEP
                } else {
                    age < NEGATIVE_TTL
                }
            });
        }
        g.map.insert(id.to_string(), Entry { rec, at: Instant::now() });
    }
}

/// Token bucket, 30 per second, burst 30 (SSM's default is 40 TPS).
pub(crate) struct Governor {
    state: Mutex<(f64, Instant)>,
}

const RATE: f64 = 30.0;
const BURST: f64 = 30.0;
/// Unknown-id misses may not take the last tokens: those stay for refreshing known links.
const RESERVE: f64 = 5.0;

impl Governor {
    pub(crate) fn new() -> Governor {
        Governor { state: Mutex::new((BURST, Instant::now())) }
    }

    fn refill(s: &mut (f64, Instant)) {
        let now = Instant::now();
        let dt = now.duration_since(s.1).as_secs_f64();
        s.0 = (s.0 + dt * RATE).min(BURST);
        s.1 = now;
    }

    /// A cache miss for an id never seen valid: needs a token beyond the reserve.
    pub(crate) fn try_take_miss(&self) -> bool {
        let mut s = self.state.lock().unwrap();
        Self::refill(&mut s);
        if s.0 >= 1.0 + RESERVE {
            s.0 -= 1.0;
            true
        } else {
            false
        }
    }

    /// Refreshing a known link never waits or fails on the bucket, but still debits it.
    pub(crate) fn debit(&self) {
        let mut s = self.state.lock().unwrap();
        Self::refill(&mut s);
        s.0 = (s.0 - 1.0).max(-BURST);
    }
}
