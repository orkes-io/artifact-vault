//! `SsmLinks`: one SSM parameter per link, `{prefix}/links/{id}`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use av_core::{LinkId, LinkRecord, LinkStore, StoreError};
use aws_config::SdkConfig;
use aws_smithy_types::retry::RetryConfig;
use aws_sdk_ssm::types::{ParameterTier, ParameterType};
use futures::future::{BoxFuture, FutureExt, Shared};

use crate::aws::{bounded, check_credentials, probe_code, CALL_TIMEOUT, PROBE_TIMEOUT};
use crate::cache::{Governor, LinkCache, Lookup};

type Fetch = Shared<BoxFuture<'static, Result<Option<LinkRecord>, StoreError>>>;

struct InflightGuard {
    inner: Arc<Inner>,
    key: String,
}

impl Drop for InflightGuard {
    fn drop(&mut self) {
        if let Ok(mut inflight) = self.inner.inflight.lock() {
            inflight.remove(&self.key);
        }
    }
}

struct Inner {
    client: aws_sdk_ssm::Client,
    sdk: SdkConfig,
    prefix: String,
    cache: LinkCache,
    gov: Governor,
    misses: MissLimiter,
    inflight: Mutex<HashMap<String, Fetch>>,
}

#[derive(Clone)]
pub struct SsmLinks {
    inner: Arc<Inner>,
}

impl SsmLinks {
    pub fn new(client: aws_sdk_ssm::Client, sdk: SdkConfig, prefix: String) -> SsmLinks {
        SsmLinks {
            inner: Arc::new(Inner {
                client,
                sdk,
                prefix,
                cache: LinkCache::new(),
                gov: Governor::new(),
                misses: MissLimiter::new(),
                inflight: Mutex::new(HashMap::new()),
            }),
        }
    }
}

/// Longest an unknown-id read waits for a read token before answering "busy".
const MISS_WAIT: Duration = Duration::from_millis(1500);
/// Poll interval while waiting.
const MISS_POLL: Duration = Duration::from_millis(30);
/// Unknown-id reads get their own, tighter bucket on top of the shared `Governor`: at most
/// `MISS_BURST + MISS_RATE` such reads in any one second, which leaves most of SSM's
/// GetParameter budget (40/s by default) for refreshing links already known to be valid.
const MISS_RATE: f64 = 15.0;
const MISS_BURST: f64 = 10.0;

/// Token bucket for reads of ids never seen valid.
struct MissLimiter {
    state: Mutex<(f64, Instant)>,
}

impl MissLimiter {
    fn new() -> MissLimiter {
        MissLimiter { state: Mutex::new((MISS_BURST, Instant::now())) }
    }

    /// Take one token from this bucket and one from the governor, or neither.
    fn try_take(&self, gov: &Governor) -> bool {
        let mut s = self.state.lock().unwrap();
        let now = Instant::now();
        s.0 = (s.0 + now.duration_since(s.1).as_secs_f64() * MISS_RATE).min(MISS_BURST);
        s.1 = now;
        if s.0 >= 1.0 && gov.try_take_miss() {
            s.0 -= 1.0;
            true
        } else {
            false
        }
    }
}

impl Inner {
    /// Take a read token for an unknown id, waiting up to `MISS_WAIT` (no lock is held
    /// across the sleep).
    async fn take_miss_token(&self) -> bool {
        let deadline = Instant::now() + MISS_WAIT;
        loop {
            if self.misses.try_take(&self.gov) {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(MISS_POLL).await;
        }
    }

    fn name(&self, id: &str) -> String {
        format!("{}/links/{}", self.prefix, id)
    }

    async fn fetch(&self, id: &str) -> Result<Option<LinkRecord>, StoreError> {
        let epoch = self.cache.epoch();
        // No SDK retry on reads: the governor already paces them, and retrying a throttled
        // read doubles the load exactly when SSM is asking for less (a throttled read
        // answers 503 + Retry-After and the client retries instead).
        let call = self
            .client
            .get_parameter()
            .name(self.name(id))
            .customize()
            .config_override(aws_sdk_ssm::config::Builder::new().retry_config(RetryConfig::disabled()))
            .send();
        let res = bounded("ssm.get", CALL_TIMEOUT, call).await;
        let out = match res {
            Ok(o) => o,
            Err(StoreError::NotFound) => {
                self.cache.insert_if_epoch(id, None, epoch);
                return Ok(None);
            }
            Err(e) => return Err(e),
        };
        let value = out.parameter().and_then(|p| p.value()).unwrap_or("");
        let rec: LinkRecord = match serde_json::from_str(value) {
            Ok(r) => r,
            Err(_) => {
                tracing::warn!(op = "ssm.get", code = "BadRecord", "store record unreadable");
                return Err(StoreError::Other { aws_code: "BadRecord".to_string() });
            }
        };
        if rec.id != id {
            tracing::warn!(op = "ssm.get", code = "BadRecord", "store record id mismatch");
            return Err(StoreError::Other { aws_code: "BadRecord".to_string() });
        }
        self.cache.insert_if_epoch(id, Some(rec.clone()), epoch);
        Ok(Some(rec))
    }

    async fn write(&self, rec: &LinkRecord, overwrite: bool) -> Result<(), StoreError> {
        let value = serde_json::to_string(rec)
            .map_err(|_| StoreError::Other { aws_code: "Serialize".to_string() })?;
        let op = if overwrite { "ssm.put" } else { "ssm.create" };
        bounded(
            op,
            CALL_TIMEOUT,
            self.client
                .put_parameter()
                .name(self.name(&rec.id))
                .value(value)
                .r#type(ParameterType::String)
                .tier(ParameterTier::Standard)
                .overwrite(overwrite)
                .send(),
        )
        .await?;
        // Only after SSM succeeded: update the local cache at once.
        self.cache.write_through(&rec.id, rec.clone());
        Ok(())
    }
}

#[async_trait::async_trait]
impl LinkStore for SsmLinks {
    async fn get(&self, id: &LinkId) -> Result<Option<LinkRecord>, StoreError> {
        let key = id.as_str();
        let seen_positive = match self.inner.cache.lookup(key) {
            Lookup::Fresh(v) => return Ok(v),
            Lookup::Stale { seen_positive } => seen_positive,
            Lookup::Miss => false,
        };
        // Join a read of this id already in flight: costs no SSM call and no token.
        let joined = self.inner.inflight.lock().unwrap().get(key).cloned();
        if let Some(f) = joined {
            return f.await;
        }
        if seen_positive {
            // Refreshing a known link never waits on the governor.
            self.inner.gov.debit();
        } else {
            // An id never seen valid: wait a bounded time for a read token, then answer
            // "busy" (503 + Retry-After). Waiting instead of refusing outright keeps a
            // legitimate unknown-id read (the upload's id-collision check, a first
            // download) working right after a flood, while SSM reads stay under the rate.
            if !self.inner.take_miss_token().await {
                return Err(StoreError::Throttled { retry_after_secs: 1 });
            }
            // While we waited, another request may have answered this id.
            if let Lookup::Fresh(v) = self.inner.cache.lookup(key) {
                return Ok(v);
            }
        }
        let fut: Fetch = {
            let mut inflight = self.inner.inflight.lock().unwrap();
            inflight
                .entry(key.to_string())
                .or_insert_with(|| {
                    let inner = self.inner.clone();
                    let k = key.to_string();
                    // Drive the fetch in its own task so cancelling a caller cannot stall the
                    // Shared future and leave its entry stranded in `inflight`.
                    let handle = tokio::spawn(async move {
                        let _guard = InflightGuard { inner: inner.clone(), key: k.clone() };
                        inner.fetch(&k).await
                    });
                    async move {
                        match handle.await {
                            Ok(r) => r,
                            Err(_) => Err(StoreError::Other { aws_code: "TaskFailed".to_string() }),
                        }
                    }
                    .boxed()
                    .shared()
                })
                .clone()
        };
        fut.await
    }

    async fn create(&self, rec: &LinkRecord) -> Result<(), StoreError> {
        self.inner.write(rec, false).await
    }

    async fn put(&self, rec: &LinkRecord) -> Result<(), StoreError> {
        self.inner.write(rec, true).await
    }

    async fn probe(&self) -> Result<(), StoreError> {
        let resource = format!("SSM prefix \"{}\"", self.inner.prefix);
        let denied = |code: String| StoreError::Denied { resource: resource.clone(), aws_code: code };
        let work = async {
            check_credentials(&self.inner.sdk).await?;
            let call = self
                .inner
                .client
                .get_parameters_by_path()
                .path(format!("{}/links", self.inner.prefix))
                .max_results(1)
                .recursive(false)
                .customize()
                .config_override(
                    aws_sdk_ssm::config::Builder::new().retry_config(RetryConfig::disabled()),
                );
            call.send().await.map(|_| ()).map_err(|e| probe_code(&e, false))
        };
        match tokio::time::timeout(PROBE_TIMEOUT, work).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(code)) => Err(denied(code)),
            Err(_) => Err(denied("Timeout".to_string())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use chrono::Utc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::sync::Notify;

    fn sample_record(id: &LinkId) -> LinkRecord {
        let now = av_core::trunc_secs(Utc::now());
        LinkRecord {
            v: 1,
            id: id.as_str().to_string(),
            name: "artifact.bin".to_string(),
            size: 42,
            sha256: "0".repeat(64),
            uploaded_at: now,
            expires_at: now + chrono::Duration::days(1),
            key_sha256: "1".repeat(64),
            note: None,
            revoked_at: None,
            object: format!("objects/{}", id.as_str()),
        }
    }

    fn test_ssm_links(endpoint: String) -> SsmLinks {
        let sdk = SdkConfig::builder()
            .behavior_version(aws_config::BehaviorVersion::latest())
            .region(aws_config::Region::new("us-east-1"))
            .endpoint_url(&endpoint)
            .build();
        let conf = aws_sdk_ssm::config::Builder::new()
            .behavior_version(aws_config::BehaviorVersion::latest())
            .region(aws_config::Region::new("us-east-1"))
            .credentials_provider(aws_sdk_ssm::config::Credentials::new(
                "test", "test", None, None, "test",
            ))
            .endpoint_url(endpoint)
            .build();
        SsmLinks::new(aws_sdk_ssm::Client::from_conf(conf), sdk, "/test".to_string())
    }

    async fn spawn_stub_ssm(
        status_line: &'static str,
        body: String,
    ) -> (String, Arc<Notify>, Arc<Notify>, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let started = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let hits = Arc::new(AtomicUsize::new(0));

        let started_c = started.clone();
        let release_c = release.clone();
        let hits_c = hits.clone();
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let started = started_c.clone();
                let release = release_c.clone();
                let hits = hits_c.clone();
                let body = body.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let _ = sock.read(&mut buf).await;
                    hits.fetch_add(1, Ordering::SeqCst);
                    started.notify_waiters();
                    release.notified().await;
                    let resp = format!(
                        "HTTP/1.1 {status_line}\r\ncontent-type: application/x-amz-json-1.1\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                    let _ = sock.shutdown().await;
                });
            }
        });

        (format!("http://{addr}"), started, release, hits)
    }

    async fn wait_inflight_empty(links: &SsmLinks) -> bool {
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if links.inner.inflight.lock().unwrap().is_empty() {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        links.inner.inflight.lock().unwrap().is_empty()
    }

    #[tokio::test]
    async fn cancelled_get_does_not_strand_inflight_entry() {
        let id = LinkId::generate();
        let rec = sample_record(&id);
        let param_json = serde_json::json!({
            "Parameter": {
                "Name": format!("/test/links/{}", id.as_str()),
                "Type": "String",
                "Value": serde_json::to_string(&rec).unwrap(),
            }
        })
        .to_string();
        let (endpoint, started, release, hits) = spawn_stub_ssm("200 OK", param_json).await;
        let links = test_ssm_links(endpoint);

        let links1 = links.clone();
        let id1 = id.clone();
        let task1 = tokio::spawn(async move { links1.get(&id1).await });
        started.notified().await;
        task1.abort();
        let _ = task1.await;

        release.notify_waiters();
        assert!(
            wait_inflight_empty(&links).await,
            "inflight entry remained stranded after caller cancellation"
        );

        let got = links.get(&id).await.unwrap().expect("expected cached record");
        assert_eq!(got.id, id.as_str());
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn cancelled_get_for_missing_link_clears_inflight() {
        let id = LinkId::generate();
        let body = r#"{"__type":"ParameterNotFound","message":"not found"}"#.to_string();
        let (endpoint, started, release, hits) = spawn_stub_ssm("400 Bad Request", body).await;
        let links = test_ssm_links(endpoint);

        let links1 = links.clone();
        let id1 = id.clone();
        let task1 = tokio::spawn(async move { links1.get(&id1).await });
        started.notified().await;
        task1.abort();
        let _ = task1.await;

        release.notify_waiters();
        assert!(
            wait_inflight_empty(&links).await,
            "inflight entry remained stranded for missing link after cancellation"
        );

        let got = links.get(&id).await.unwrap();
        assert!(got.is_none());
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn concurrent_gets_coalesce_even_if_first_caller_cancels() {
        let id = LinkId::generate();
        let rec = sample_record(&id);
        let param_json = serde_json::json!({
            "Parameter": {
                "Name": format!("/test/links/{}", id.as_str()),
                "Type": "String",
                "Value": serde_json::to_string(&rec).unwrap(),
            }
        })
        .to_string();
        let (endpoint, started, release, hits) = spawn_stub_ssm("200 OK", param_json).await;
        let links = test_ssm_links(endpoint);

        let links1 = links.clone();
        let id1 = id.clone();
        let task1 = tokio::spawn(async move { links1.get(&id1).await });
        started.notified().await;

        let links2 = links.clone();
        let id2 = id.clone();
        let task2 = tokio::spawn(async move { links2.get(&id2).await });
        tokio::task::yield_now().await;

        task1.abort();
        let _ = task1.await;
        release.notify_waiters();

        let got = task2.await.unwrap().unwrap().expect("second caller should succeed");
        assert_eq!(got.id, id.as_str());
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        assert!(wait_inflight_empty(&links).await);
    }
}
