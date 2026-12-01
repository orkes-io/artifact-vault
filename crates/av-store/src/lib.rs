//! av-store: the AWS S3 + SSM implementations of `LinkStore` and `ObjectStore`.
//!
//! * `aws`    : SDK configuration, error mapping, probe codes.
//! * `cache`  : bounded link cache and the SSM read governor.
//! * `ssm`    : `SsmLinks`, one SSM parameter per link.
//! * `upload` : the bounded multipart upload sink and write-once facts.
//! * `s3`     : `S3Objects`, ranged lazy reads, download records, the S3 probe.
//!
//! Logging rule: only the operation name and the AWS error code are ever logged.
//! No SDK error is formatted, no record, key, metadata value or request URL is logged.

mod aws;
mod cache;
mod s3;
mod ssm;
mod upload;

use std::sync::Arc;

use av_core::{Config, LinkStore, ObjectStore, StoreError};

pub use s3::S3Objects;
pub use ssm::SsmLinks;

/// Build both stores from one SDK configuration. Makes no AWS call and does not fail on
/// missing credentials: `probe` reports that (`NoCredentials`).
pub async fn connect(cfg: &Config) -> Result<(Arc<dyn LinkStore>, Arc<dyn ObjectStore>), StoreError> {
    let clients = aws::build(cfg).await;
    let links = SsmLinks::new(clients.ssm, clients.sdk.clone(), cfg.ssm_prefix.clone());
    let objects = S3Objects::new(clients.s3, clients.sdk, cfg.bucket.clone());
    Ok((Arc::new(links), Arc::new(objects)))
}
