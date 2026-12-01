# Artifact Vault v1: architecture (the split and the seams)

Scope: roadmap step 1 (J1, J2, J3, J4, J5 expiry + revoke basics, J8). Not in scope: `GET /files` admin list, more-links-over-one-upload (J6, J7). Spec: OpenSpec, one capability per subsystem.

## What it is, and how a request flows

One static Rust binary, `artifact-vault` (Tokio + Axum 0.7 / hyper 1), stateless, running under the instance or pod role.

```
POST /files ─▶ av-admin ─(validate query+headers BEFORE body)─▶ ObjectStore::begin_upload ─▶ S3 multipart (objects/{id})
                   │ sha256+size computed on the stream          ObjectStore::put_facts    ─▶ S3 facts/{id}.json (write-once)
                   └──────────────────────────────────────────▶ LinkStore::create          ─▶ SSM {prefix}/links/{id}
GET|HEAD /f/{id}[/{name}] ─▶ av-download ─▶ LinkStore::get (cached ≤10 s) ─▶ 404 / 401 / 410 ─▶ ObjectStore::get(range) ─▶ stream
                                     └─ last byte sent ─▶ ObjectStore::record_download ─▶ S3 downloads/{id}/… (write-once)
DELETE /files/{id} ─▶ av-admin ─▶ LinkStore::get + LinkStore::put(revoked_at=now)  (local cache updated at once)
GET /health, /healthz ─▶ av-app (no key, no AWS call)
```

## Shared decisions

- **Workspace** (Cargo, edition 2021, stable Rust). Root `Cargo.toml` (owned by `app`) declares members and `[workspace.dependencies]`; crates use `dep.workspace = true`. Other parts list the dependencies they need in their design; `app` adds them.
  - `crates/av-core`   — shared types, config, errors, keys, ids, TTL, admin auth (part `core`)
  - `crates/av-store`  — AWS S3 + SSM implementations (part `store`)
  - `crates/av-admin`  — `POST /files`, `DELETE /files/{id}`, handoff text (part `admin`)
  - `crates/av-download` — `GET|HEAD /f/…` (part `download`)
  - `crates/av-app`    — `[[bin]] artifact-vault`: startup, router, health, logging (part `app`)
  - `crates/av-testkit` — in-memory stores, seed loader, integration tests (part `testkit`)
- **Libraries:** tokio (full), axum 0.7, hyper 1, tower, tower-http, bytes, futures, async-trait, serde/serde_json, chrono (UTC), sha2, hex, rand (OsRng), bs58, base64, subtle, tracing + tracing-subscriber, aws-config, aws-sdk-s3, aws-sdk-ssm, aws-smithy-types. No OpenSSL (rustls via the AWS SDK defaults).
- **Port:** `PORT` (default 8080), bind `0.0.0.0`. `BASE_URL` default `http://localhost:{PORT}`, trailing `/` stripped. `AWS_ENDPOINT_URL` honoured through aws-config (LocalStack).
- **Time:** `chrono::DateTime<Utc>`, rendered `%Y-%m-%dT%H:%M:%SZ` (second precision). All "now" comes from `AppState.clock` so tests can move time.
- **Errors (decided here, request over api.md):** every error, admin or download, is `text/plain; charset=utf-8`, ONE sentence ≤ 200 chars ending in `\n`, a custom HTTP/1.1 reason phrase carrying the same meaning (hyper `ext::ReasonPhrase`), and `X-Error-Code: <code>`. Codes and wording start from `product/ux/api.md`'s table (sentence = message + next, compressed). The api.md JSON error shape is NOT used.
- **Logging:** stderr via tracing. The access log writes method, *path only* (never the query string), status, bytes, duration, request id. No header value, no request body field, no key, no 12-char prefix of any key, is ever logged. Store errors log the AWS error code, never request parameters.
- **Storage layout (fixed):**
  - S3 `objects/{id}`: the bytes. User metadata set at `CreateMultipartUpload`: `av-id`, `av-name` (percent-encoded UTF-8), `av-uploaded-at`.
  - S3 `facts/{id}.json`: write-once immutable facts `{"id","name","size","sha256","uploaded_at"}` written after the multipart completes. (Deviation, recorded for the lead: size and SHA-256 are only known after the stream ends and multipart completion cannot set metadata; copying 1 GB onto itself breaks "last byte → 201 ≤ 3 s". So the post-stream facts live in a write-once sidecar, plus the SSM record.)
  - S3 `downloads/{id}/{completed_at}-{8 random base58}.json`: one write-once record per completed download (`DownloadEvent`).
  - SSM `{SSM_PREFIX}/links/{id}`: `String`, Standard tier, value = `LinkRecord` JSON. Never deleted in v1 (tombstones answer 410; cleanup is step 2).
- **IDs:** 8 chars base58 (bitcoin alphabet). **API keys:** `ak_` + 43 base64url (no pad) of 32 OsRng bytes; stored only as lowercase-hex SHA-256 in `LinkRecord.key_sha256`.
- **Revocation propagation:** `LinkStore::get` may serve from an in-process cache for ≤ 10 s; `LinkStore::put`/`create` update that cache synchronously. Hence: same instance immediate, replicas ≤ 15 s.

## SEAMS (fixed; all in `av-core` unless stated)

```rust
// ---- av_core::model
pub struct LinkId(String);                 // validated: 8 chars, base58 alphabet
impl LinkId { pub fn generate() -> LinkId; pub fn parse(s: &str) -> Option<LinkId>; pub fn as_str(&self) -> &str; }

#[derive(Clone, Serialize, Deserialize)]
pub struct LinkRecord {                    // SSM value, JSON, field names exactly these
    pub v: u32,                            // = 1
    pub id: String,
    pub name: String,                      // download filename, UTF-8, 1..=200 bytes
    pub size: u64,
    pub sha256: String,                    // 64 lowercase hex
    pub uploaded_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub key_sha256: String,                // 64 lowercase hex of SHA-256(api_key utf8)
    #[serde(skip_serializing_if = "Option::is_none")] pub note: Option<String>, // ≤200 chars
    #[serde(skip_serializing_if = "Option::is_none")] pub revoked_at: Option<DateTime<Utc>>,
    pub object: String,                    // S3 key, "objects/{id}"
}
pub enum LinkState { Active, Expired, Revoked }
impl LinkRecord { pub fn state(&self, now: DateTime<Utc>) -> LinkState; } // revoked wins over expired; expired iff now >= expires_at

pub struct ObjectMeta { pub id: LinkId, pub name: String, pub uploaded_at: DateTime<Utc> }
pub struct Facts { pub id: String, pub name: String, pub size: u64, pub sha256: String, pub uploaded_at: DateTime<Utc> } // Serialize
pub struct DownloadEvent { pub id: String, pub completed_at: DateTime<Utc>, pub bytes_sent: u64, pub range_start: u64, pub user_agent: Option<String> } // Serialize; no IP, no key
pub struct ByteRange { pub start: u64, pub end_inclusive: u64 } // already validated against size by caller
pub struct ObjectBody { pub content_length: u64, pub stream: futures::stream::BoxStream<'static, Result<bytes::Bytes, std::io::Error>> }

// ---- av_core::store
#[derive(Debug, Clone)]
pub enum StoreError {
    AlreadyExists,
    NotFound,
    Throttled { retry_after_secs: u32 },               // SSM ThrottlingException, S3 SlowDown/503
    Unavailable { aws_code: String, retry_after_secs: u32 }, // timeouts, 5xx, dispatch failures
    Denied { resource: String, aws_code: String },     // AccessDenied, NoSuchBucket, etc. (used by probe)
    Other { aws_code: String },
}

#[async_trait::async_trait]
pub trait LinkStore: Send + Sync + 'static {
    async fn get(&self, id: &LinkId) -> Result<Option<LinkRecord>, StoreError>; // Ok(None) = no such parameter
    async fn create(&self, rec: &LinkRecord) -> Result<(), StoreError>;          // Overwrite=false; AlreadyExists on clash
    async fn put(&self, rec: &LinkRecord) -> Result<(), StoreError>;             // Overwrite=true (revoke)
    async fn probe(&self) -> Result<(), StoreError>;                             // startup only
}

#[async_trait::async_trait]
pub trait UploadSink: Send {
    async fn write(&mut self, chunk: bytes::Bytes) -> Result<(), StoreError>;    // sink buffers parts; bounded memory
    async fn finish(self: Box<Self>) -> Result<(), StoreError>;                  // completes multipart
    async fn abort(self: Box<Self>);                                             // best effort, never panics
}

#[async_trait::async_trait]
pub trait ObjectStore: Send + Sync + 'static {
    async fn begin_upload(&self, meta: &ObjectMeta) -> Result<Box<dyn UploadSink>, StoreError>;
    async fn put_facts(&self, facts: &Facts) -> Result<(), StoreError>;
    async fn get(&self, key: &str, range: Option<ByteRange>) -> Result<ObjectBody, StoreError>;
    async fn record_download(&self, ev: &DownloadEvent) -> Result<(), StoreError>;
    async fn probe(&self) -> Result<(), StoreError>;                             // startup only
}

// ---- av_core::config
pub struct Config { pub region: String, pub bucket: String, pub ssm_prefix: String /* leading '/', no trailing '/' */,
                    pub admin_key: AdminKey, pub base_url: String, pub port: u16 }
pub enum ConfigError { Missing(&'static str), AdminKeyTooShort { len: usize }, Invalid { var: &'static str, reason: String } }
impl Config { pub fn from_env(get: impl Fn(&str) -> Option<String>) -> Result<Config, Vec<ConfigError>>; } // collects ALL errors
pub struct AdminKey(..);  // no Debug/Display of the value; impl AdminKey { pub fn verify(&self, presented: &str) -> bool /* constant time */ }

// ---- av_core::keys / ttl / names
pub fn generate_api_key() -> String;                       // "ak_" + 43 base64url
pub fn hash_key(key: &str) -> String;                      // lowercase hex SHA-256
pub fn key_matches(presented: &str, stored_hex: &str) -> bool; // hashes presented, constant-time compare of digests
pub fn parse_ttl(raw: Option<&str>) -> Result<chrono::Duration, ApiError>; // None/""=30d; bare int=days; s|m|h|d; 60s..=365d
pub fn validate_name(raw: &str) -> Result<String, ApiError>;
pub fn validate_note(raw: &str) -> Result<String, ApiError>;

// ---- av_core::error
pub struct ApiError { pub status: StatusCode, pub code: &'static str, pub reason: String, pub sentence: String,
                      pub retry_after: Option<u32>, pub www_authenticate: bool }
impl IntoResponse for ApiError;            // text/plain body, ReasonPhrase, X-Error-Code, Retry-After, WWW-Authenticate: Basic realm="Artifact Vault", charset="UTF-8"
impl From<StoreError> for ApiError;        // Throttled/Unavailable → 503 storage_unavailable + Retry-After; NEVER 401
pub fn api_error(code: &'static str, ...) -> ApiError; // constructors per code, core owns the wording table

// ---- av_core::state
pub trait Clock: Send + Sync + 'static { fn now(&self) -> DateTime<Utc>; }
#[derive(Clone)]
pub struct AppState { pub cfg: Arc<Config>, pub links: Arc<dyn LinkStore>, pub objects: Arc<dyn ObjectStore>, pub clock: Arc<dyn Clock> }
pub struct RequireAdmin;                   // axum extractor: X-Admin-Key; 401 admin_key_missing / admin_key_invalid

// ---- each handler crate
pub fn routes() -> axum::Router<av_core::AppState>;   // av_admin::routes(), av_download::routes()

// ---- av-store
pub async fn connect(cfg: &Config) -> Result<(Arc<dyn LinkStore>, Arc<dyn ObjectStore>), StoreError>;

// ---- av-testkit (used by any crate's dev-tests)
pub struct MemStore;   // implements LinkStore + ObjectStore in memory, with fault injection (throttle, unavailable)
pub fn test_app(state: AppState) -> axum::Router; // = av_app::build_router(state)
// av-app exports: pub fn build_router(state: AppState) -> axum::Router;  pub async fn run() -> ExitCode;
```

Rules every part relies on:
- Download check order: parse id (404) → `links.get` (StoreError → 503; None → 404) → key (401 missing / invalid) → `state(now)` (410 expired / revoked) → range (416) → serve.
- Upload: admin key and `ttl`/`name`/`note` from query string or headers are validated before reading the body; form fields before `file` are also accepted; a field after `file` → 400. Body > 5 GiB → 413. Answer 201 only after `finish`, `put_facts` and `links.create` all succeed; on any failure `abort` and no `LinkRecord` exists.
- A completed download = the service wrote the file's last byte (200 full, or 206 whose `end_inclusive == size-1`). `record_download` is fire-and-forget (spawned), failures logged by code only.

## Review decisions (binding)

1. **Error wording:** core's table is the only wording. app `normalize` uses `av_core::api_error`: 404→`not_found`, 405→`method_not_allowed` (keeps `Allow`), 413→`file_too_large`, other 4xx→`bad_request`, other 5xx→`internal`. The only app-local code is `starting` (503, Retry-After 2).
2. **No `ObjectStore::delete` in v1.** An object left after `finish` when `put_facts`/`create` fails is unreachable and is swept by step-2 cleanup.
3. **No `LinkStore::reserve`.** The `links.get` pre-check plus `create(Overwrite=false)` is accepted; an `AlreadyExists` clash answers 503.
4. **The 201 carries both `expires` and `expires_at`**, with equal values.
5. **Unknown-ID read governor lives in av-store** (30/s token bucket, 2 s negative cache, 10 s positive cache). Past the budget, an unknown-ID miss is `Throttled` → 503. A valid (cached or budgeted) link must keep downloading.
6. **No TaskTracker for `record_download`.** app only drains HTTP on SIGTERM.
7. **IAM:** the action list in `design/store.md` is the source (there is no `design/store-iam.md`). app copies it into `deploy/iam-policy.json`. No Delete, tagging or KMS actions.
8. **S3_PREFIX is not supported.** BASE_URL defaults to `http://localhost:{PORT}`.
9. **The fake AWS endpoint used by the store checks** is the gap item `fake-aws` (`.cc/checks/lib/fake_aws.py`). app's checks keep their own small in-check fake.
