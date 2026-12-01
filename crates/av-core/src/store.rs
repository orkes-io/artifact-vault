//! Store traits and the error type every store implementation returns.

use crate::model::{ByteRange, DownloadEvent, Facts, LinkId, LinkRecord, ObjectBody, ObjectMeta};

#[derive(Debug, Clone)]
pub enum StoreError {
    AlreadyExists,
    NotFound,
    /// SSM ThrottlingException, S3 SlowDown/503.
    Throttled { retry_after_secs: u32 },
    /// Timeouts, 5xx, dispatch failures.
    Unavailable { aws_code: String, retry_after_secs: u32 },
    /// AccessDenied, NoSuchBucket, etc. (used by probe).
    Denied { resource: String, aws_code: String },
    Other { aws_code: String },
}

#[async_trait::async_trait]
pub trait LinkStore: Send + Sync + 'static {
    /// `Ok(None)` = no such parameter.
    async fn get(&self, id: &LinkId) -> Result<Option<LinkRecord>, StoreError>;
    /// Overwrite=false; `AlreadyExists` on clash.
    async fn create(&self, rec: &LinkRecord) -> Result<(), StoreError>;
    /// Overwrite=true (revoke).
    async fn put(&self, rec: &LinkRecord) -> Result<(), StoreError>;
    /// Startup only.
    async fn probe(&self) -> Result<(), StoreError>;
}

#[async_trait::async_trait]
pub trait UploadSink: Send {
    /// The sink buffers parts; memory is bounded.
    async fn write(&mut self, chunk: bytes::Bytes) -> Result<(), StoreError>;
    /// Completes the multipart upload.
    async fn finish(self: Box<Self>) -> Result<(), StoreError>;
    /// Best effort, never panics.
    async fn abort(self: Box<Self>);
}

#[async_trait::async_trait]
pub trait ObjectStore: Send + Sync + 'static {
    async fn begin_upload(&self, meta: &ObjectMeta) -> Result<Box<dyn UploadSink>, StoreError>;
    async fn put_facts(&self, facts: &Facts) -> Result<(), StoreError>;
    async fn get(&self, key: &str, range: Option<ByteRange>) -> Result<ObjectBody, StoreError>;
    async fn record_download(&self, ev: &DownloadEvent) -> Result<(), StoreError>;
    /// Startup only.
    async fn probe(&self) -> Result<(), StoreError>;
}
