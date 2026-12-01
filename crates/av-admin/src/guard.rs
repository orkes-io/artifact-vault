//! Owns an in-flight upload: the sink, the concurrency permit and the SHA-256 state.
//! Dropping it before `finish` or `abort` ran spawns `sink.abort()`, so a dropped handler
//! future (client disconnect) never leaves billed multipart parts behind.

use av_core::{StoreError, UploadSink};
use bytes::Bytes;
use sha2::{Digest, Sha256};
use tokio::sync::OwnedSemaphorePermit;

pub struct UploadGuard {
    sink: Option<Box<dyn UploadSink>>,
    hasher: Sha256,
    pub size: u64,
    _permit: OwnedSemaphorePermit,
}

impl UploadGuard {
    pub fn new(permit: OwnedSemaphorePermit) -> Self {
        UploadGuard { sink: None, hasher: Sha256::new(), size: 0, _permit: permit }
    }

    pub fn started(&self) -> bool {
        self.sink.is_some()
    }

    pub fn set_sink(&mut self, sink: Box<dyn UploadSink>) {
        self.sink = Some(sink);
    }

    /// Hash inline, then hand the same `Bytes` to the sink (its backpressure is the only buffer).
    pub async fn write(&mut self, chunk: Bytes) -> Result<(), StoreError> {
        self.size += chunk.len() as u64;
        self.hasher.update(&chunk);
        match self.sink.as_mut() {
            Some(s) => s.write(chunk).await,
            None => Ok(()),
        }
    }

    /// Complete the multipart upload; returns `(size, sha256 hex)`.
    pub async fn finish(&mut self) -> Result<(u64, String), StoreError> {
        let sink = self.sink.take().expect("finish after begin");
        let digest = hex::encode(self.hasher.clone().finalize());
        sink.finish().await?;
        Ok((self.size, digest))
    }

    pub async fn abort(&mut self) {
        if let Some(s) = self.sink.take() {
            s.abort().await;
        }
    }
}

impl Drop for UploadGuard {
    fn drop(&mut self) {
        if let Some(s) = self.sink.take() {
            if let Ok(h) = tokio::runtime::Handle::try_current() {
                h.spawn(async move { s.abort().await });
            }
        }
    }
}
