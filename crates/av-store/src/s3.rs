//! `S3Objects`: ranged lazy reads, write-once download records, the bucket probe.

use av_core::{
    ByteRange, DownloadEvent, Facts, LinkId, ObjectBody, ObjectMeta, ObjectStore, StoreError, UploadSink,
};
use aws_config::SdkConfig;
use aws_sdk_s3::primitives::ByteStream;
use aws_smithy_types::retry::RetryConfig;
use bytes::Bytes;
use futures::stream::StreamExt;

use crate::aws::{bounded, check_credentials, probe_code, CALL_TIMEOUT, PROBE_TIMEOUT};
use crate::upload;

#[derive(Clone)]
pub struct S3Objects {
    client: aws_sdk_s3::Client,
    sdk: SdkConfig,
    bucket: String,
}

impl S3Objects {
    pub fn new(client: aws_sdk_s3::Client, sdk: SdkConfig, bucket: String) -> S3Objects {
        S3Objects { client, sdk, bucket }
    }
}

enum Body {
    Open { body: ByteStream, remaining: u64 },
    Done,
}

#[async_trait::async_trait]
impl ObjectStore for S3Objects {
    async fn begin_upload(&self, meta: &ObjectMeta) -> Result<Box<dyn UploadSink>, StoreError> {
        Ok(upload::begin(self.client.clone(), self.bucket.clone(), meta))
    }

    async fn put_facts(&self, facts: &Facts) -> Result<(), StoreError> {
        upload::put_facts(&self.client, &self.bucket, facts).await
    }

    async fn get(&self, key: &str, range: Option<ByteRange>) -> Result<ObjectBody, StoreError> {
        let mut req = self.client.get_object().bucket(&self.bucket).key(key);
        if let Some(r) = range {
            // Open-ended: the store does not know the object size. The stream below is cut at
            // the requested length, so a bounded range never delivers more than asked.
            req = req.range(format!("bytes={}-", r.start));
        }
        let out = bounded("s3.get", CALL_TIMEOUT, req.send()).await?;
        let content_length = match range {
            Some(r) => r.len(),
            None => out.content_length().unwrap_or(0).max(0) as u64,
        };
        let stream = futures::stream::unfold(
            Body::Open { body: out.body, remaining: content_length },
            |state| async move {
                match state {
                    Body::Done => None,
                    Body::Open { remaining: 0, .. } => None,
                    Body::Open { mut body, remaining } => match body.try_next().await {
                        Ok(Some(mut chunk)) => {
                            if chunk.len() as u64 > remaining {
                                chunk.truncate(remaining as usize);
                            }
                            let left = remaining - chunk.len() as u64;
                            Some((Ok::<Bytes, std::io::Error>(chunk), Body::Open { body, remaining: left }))
                        }
                        // The S3 body ended early: abort the response so it is not counted.
                        Ok(None) => Some((
                            Err(std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "object body ended early")),
                            Body::Done,
                        )),
                        Err(_) => {
                            tracing::warn!(op = "s3.get_body", code = "StreamError", "store call failed");
                            Some((
                                Err(std::io::Error::new(std::io::ErrorKind::Other, "storage stream error")),
                                Body::Done,
                            ))
                        }
                    },
                }
            },
        )
        .boxed();
        Ok(ObjectBody { content_length, stream })
    }

    async fn record_download(&self, ev: &DownloadEvent) -> Result<(), StoreError> {
        let body = serde_json::to_vec(ev).map_err(|_| StoreError::Other { aws_code: "Serialize".to_string() })?;
        let len = body.len() as i64;
        let key = format!(
            "downloads/{}/{}-{}.json",
            ev.id,
            ev.completed_at.format("%Y%m%dT%H%M%S%.3fZ"),
            LinkId::generate().as_str()
        );
        bounded(
            "s3.record_download",
            CALL_TIMEOUT,
            self.client
                .put_object()
                .bucket(&self.bucket)
                .key(key)
                .content_type("application/json")
                .content_length(len)
                .body(ByteStream::from(body))
                .send(),
        )
        .await?;
        Ok(())
    }

    async fn probe(&self) -> Result<(), StoreError> {
        let resource = format!("S3 bucket \"{}\"", self.bucket);
        let denied = |code: String| StoreError::Denied { resource: resource.clone(), aws_code: code };
        let work = async {
            check_credentials(&self.sdk).await?;
            let call = self
                .client
                .head_bucket()
                .bucket(&self.bucket)
                .customize()
                .config_override(aws_sdk_s3::config::Builder::new().retry_config(RetryConfig::disabled()));
            call.send().await.map(|_| ()).map_err(|e| probe_code(&e, true))
        };
        match tokio::time::timeout(PROBE_TIMEOUT, work).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(code)) => Err(denied(code)),
            Err(_) => Err(denied("Timeout".to_string())),
        }
    }
}
