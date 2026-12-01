//! Streaming multipart upload sink and write-once facts.
//!
//! Lazy multipart: nothing is sent until a full 8 MiB part exists. A body that ends before
//! that is one `PutObject`. At most 4 parts are in flight; `write` awaits the oldest before
//! accepting a fifth, so peak memory is about 5 x 8 MiB whatever the file size.

use av_core::{fmt_ts, Facts, ObjectMeta, StoreError, UploadSink};
use aws_sdk_s3::primitives::ByteStream;
use aws_sdk_s3::types::{CompletedMultipartUpload, CompletedPart};
use aws_smithy_types::retry::RetryConfig;
use aws_smithy_types::timeout::TimeoutConfig;
use bytes::Bytes;
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use std::time::Duration;
use tokio::task::JoinSet;

use crate::aws::{bounded, map_err, CALL_TIMEOUT, CONNECT_TIMEOUT};

pub(crate) const PART_SIZE: usize = 8 * 1024 * 1024;
const MAX_IN_FLIGHT: usize = 4;
const PART_ATTEMPT_TIMEOUT: Duration = Duration::from_secs(60);
const COMPLETE_TIMEOUT: Duration = Duration::from_secs(120);

/// Everything but unreserved characters is percent-encoded.
const ENCODE: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'.').remove(b'_').remove(b'~');

pub(crate) fn begin(client: aws_sdk_s3::Client, bucket: String, meta: &ObjectMeta) -> Box<dyn UploadSink> {
    Box::new(Sink {
        client,
        bucket,
        key: format!("objects/{}", meta.id.as_str()),
        id: meta.id.as_str().to_string(),
        name_enc: utf8_percent_encode(&meta.name, ENCODE).to_string(),
        uploaded_at: fmt_ts(&meta.uploaded_at),
        buf: Vec::with_capacity(PART_SIZE),
        upload_id: None,
        next_part: 1,
        tasks: JoinSet::new(),
        completed: Vec::new(),
        failed: None,
        done: false,
    })
}

type PartResult = Result<(i32, String), StoreError>;

struct Sink {
    client: aws_sdk_s3::Client,
    bucket: String,
    key: String,
    id: String,
    name_enc: String,
    uploaded_at: String,
    buf: Vec<u8>,
    upload_id: Option<String>,
    next_part: i32,
    tasks: JoinSet<PartResult>,
    completed: Vec<(i32, String)>,
    failed: Option<StoreError>,
    /// finish or abort ran: `Drop` has nothing to clean up.
    done: bool,
}

impl Sink {
    fn note(&mut self, r: Result<PartResult, tokio::task::JoinError>) {
        match r {
            Ok(Ok(p)) => self.completed.push(p),
            Ok(Err(e)) => {
                self.failed.get_or_insert(e);
            }
            Err(_) => {
                self.failed
                    .get_or_insert(StoreError::Other { aws_code: "TaskFailed".to_string() });
            }
        }
    }

    fn drain_ready(&mut self) {
        while let Some(r) = self.tasks.try_join_next() {
            self.note(r);
        }
    }

    async fn ensure_multipart(&mut self) -> Result<(), StoreError> {
        if self.upload_id.is_some() {
            return Ok(());
        }
        let out = bounded(
            "s3.create_multipart",
            CALL_TIMEOUT,
            self.client
                .create_multipart_upload()
                .bucket(&self.bucket)
                .key(&self.key)
                .content_type("application/octet-stream")
                .metadata("av-id", &self.id)
                .metadata("av-name", &self.name_enc)
                .metadata("av-uploaded-at", &self.uploaded_at)
                .send(),
        )
        .await?;
        match out.upload_id() {
            Some(u) => {
                self.upload_id = Some(u.to_string());
                Ok(())
            }
            None => Err(StoreError::Other { aws_code: "NoUploadId".to_string() }),
        }
    }

    /// Start uploading one full part; waits for the oldest in-flight part when 4 are running.
    async fn spawn_part(&mut self, part: Bytes) -> Result<(), StoreError> {
        self.ensure_multipart().await?;
        while self.tasks.len() >= MAX_IN_FLIGHT {
            if let Some(r) = self.tasks.join_next().await {
                self.note(r);
            }
            if let Some(e) = &self.failed {
                return Err(e.clone());
            }
        }
        let number = self.next_part;
        self.next_part += 1;
        let client = self.client.clone();
        let bucket = self.bucket.clone();
        let key = self.key.clone();
        let upload_id = self.upload_id.clone().unwrap_or_default();
        self.tasks.spawn(async move {
            let len = part.len() as i64;
            let call = client
                .upload_part()
                .bucket(bucket)
                .key(key)
                .upload_id(upload_id)
                .part_number(number)
                .content_length(len)
                .body(ByteStream::from(part))
                .customize()
                .config_override(
                    aws_sdk_s3::config::Builder::new()
                        .timeout_config(
                            TimeoutConfig::builder()
                                .connect_timeout(CONNECT_TIMEOUT)
                                .operation_attempt_timeout(PART_ATTEMPT_TIMEOUT)
                                .build(),
                        )
                        .retry_config(RetryConfig::standard().with_max_attempts(3)),
                );
            match call.send().await {
                // Send the part ETag to CompleteMultipartUpload without its surrounding quotes.
                // S3 accepts the bare hex value, and it avoids `&quot;` in the XML body, which
                // some S3-compatible endpoints (the checks' Fake AWS among them) do not unescape
                // and then answer InvalidPart.
                Ok(o) => Ok((number, bare_etag(o.e_tag().unwrap_or_default()))),
                Err(e) => Err(map_err("s3.upload_part", e)),
            }
        });
        Ok(())
    }

    async fn abort_inner(&mut self) {
        self.done = true;
        self.tasks.abort_all();
        if let Some(u) = self.upload_id.take() {
            abort_upload(&self.client, &self.bucket, &self.key, &u).await;
        }
    }

    async fn finish_inner(&mut self) -> Result<(), StoreError> {
        if let Some(e) = &self.failed {
            return Err(e.clone());
        }
        if self.upload_id.is_none() {
            // Under one part (including zero bytes): a single PutObject.
            let body = Bytes::from(std::mem::take(&mut self.buf));
            let len = body.len() as i64;
            bounded(
                "s3.put_object",
                Duration::from_secs(60),
                self.client
                    .put_object()
                    .bucket(&self.bucket)
                    .key(&self.key)
                    .content_type("application/octet-stream")
                    .content_length(len)
                    .metadata("av-id", &self.id)
                    .metadata("av-name", &self.name_enc)
                    .metadata("av-uploaded-at", &self.uploaded_at)
                    .body(ByteStream::from(body))
                    .send(),
            )
            .await?;
            return Ok(());
        }
        if !self.buf.is_empty() {
            let last = Bytes::from(std::mem::take(&mut self.buf));
            self.spawn_part(last).await?;
        }
        while let Some(r) = self.tasks.join_next().await {
            self.note(r);
        }
        if let Some(e) = &self.failed {
            return Err(e.clone());
        }
        let mut parts = std::mem::take(&mut self.completed);
        parts.sort_by_key(|p| p.0);
        let parts: Vec<CompletedPart> = parts
            .into_iter()
            .map(|(n, etag)| CompletedPart::builder().part_number(n).e_tag(etag).build())
            .collect();
        let upload_id = self.upload_id.clone().unwrap_or_default();
        bounded(
            "s3.complete_multipart",
            COMPLETE_TIMEOUT,
            self.client
                .complete_multipart_upload()
                .bucket(&self.bucket)
                .key(&self.key)
                .upload_id(upload_id)
                .multipart_upload(CompletedMultipartUpload::builder().set_parts(Some(parts)).build())
                .send(),
        )
        .await?;
        Ok(())
    }
}

/// `"abc"` / `W/"abc"` -> `abc`.
fn bare_etag(raw: &str) -> String {
    let t = raw.trim();
    let t = t.strip_prefix("W/").unwrap_or(t);
    t.trim_matches('"').to_string()
}

async fn abort_upload(client: &aws_sdk_s3::Client, bucket: &str, key: &str, upload_id: &str) {
    let r = tokio::time::timeout(
        CALL_TIMEOUT,
        client.abort_multipart_upload().bucket(bucket).key(key).upload_id(upload_id).send(),
    )
    .await;
    match r {
        Ok(Ok(_)) => {}
        Ok(Err(e)) => {
            let _ = map_err("s3.abort_multipart", e);
        }
        Err(_) => {
            tracing::warn!(op = "s3.abort_multipart", code = "Timeout", "store call failed");
        }
    }
}

#[async_trait::async_trait]
impl UploadSink for Sink {
    async fn write(&mut self, chunk: Bytes) -> Result<(), StoreError> {
        if let Some(e) = &self.failed {
            return Err(e.clone());
        }
        self.drain_ready();
        if let Some(e) = &self.failed {
            return Err(e.clone());
        }
        // Copy into a buffer of exactly PART_SIZE capacity and hand a full one over whole
        // (`Bytes::from(Vec)` takes the allocation, no copy). The buffer never grows past
        // PART_SIZE and is never split, so each part is one fixed-size allocation that is
        // freed as soon as its UploadPart finishes. (A growing `BytesMut` split with
        // `split_to` reallocated every part and kept RSS climbing with the file size.)
        let mut rest: &[u8] = &chunk;
        while !rest.is_empty() {
            let room = PART_SIZE - self.buf.len();
            let n = room.min(rest.len());
            self.buf.extend_from_slice(&rest[..n]);
            rest = &rest[n..];
            if self.buf.len() == PART_SIZE {
                let full = std::mem::replace(&mut self.buf, Vec::with_capacity(PART_SIZE));
                self.spawn_part(Bytes::from(full)).await?;
            }
        }
        Ok(())
    }

    async fn finish(mut self: Box<Self>) -> Result<(), StoreError> {
        let r = self.finish_inner().await;
        match &r {
            Ok(()) => self.done = true,
            Err(_) => self.abort_inner().await,
        }
        r
    }

    async fn abort(mut self: Box<Self>) {
        self.abort_inner().await;
    }
}

impl Drop for Sink {
    fn drop(&mut self) {
        // A client disconnect cancels the handler: abort the open multipart in the background.
        if self.done {
            return;
        }
        if let Some(u) = self.upload_id.take() {
            if let Ok(h) = tokio::runtime::Handle::try_current() {
                let (client, bucket, key) = (self.client.clone(), self.bucket.clone(), self.key.clone());
                h.spawn(async move { abort_upload(&client, &bucket, &key, &u).await });
            }
        }
    }
}

/// `facts/{id}.json`, write-once (`If-None-Match: *`); 412 is `AlreadyExists`.
pub(crate) async fn put_facts(client: &aws_sdk_s3::Client, bucket: &str, facts: &Facts) -> Result<(), StoreError> {
    let body = serde_json::to_vec(facts).map_err(|_| StoreError::Other { aws_code: "Serialize".to_string() })?;
    let len = body.len() as i64;
    bounded(
        "s3.put_facts",
        CALL_TIMEOUT,
        client
            .put_object()
            .bucket(bucket)
            .key(format!("facts/{}.json", facts.id))
            .content_type("application/json")
            .content_length(len)
            .if_none_match("*")
            .body(ByteStream::from(body))
            .send(),
    )
    .await?;
    Ok(())
}
