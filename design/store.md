# av-store: AWS S3 + SSM (part `store`)

Implements `LinkStore` + `ObjectStore` from `design/architecture.md` SEAMS, nothing else. Crate `crates/av-store`; deps (for `app` to add): aws-config, aws-sdk-s3, aws-sdk-ssm, aws-smithy-types, aws-smithy-runtime-api (error metadata), percent-encoding, bs58, rand, futures, bytes, tokio, tracing, serde_json, chrono, async-trait, av-core.

## Modules and ownership

| file | owner item | content |
|---|---|---|
| `Cargo.toml`, `src/lib.rs`, `src/aws.rs` | store-ssm | `connect(cfg)`, SDK config, `map_err` (SDK error → `StoreError`) |
| `src/ssm.rs`, `src/cache.rs` | store-ssm | `SsmLinks: LinkStore`, link cache, SSM read governor, SSM probe |
| `src/upload.rs` | store-upload | `pub(crate) async fn begin(client, bucket, meta) -> Box<dyn UploadSink>`, `put_facts` |
| `src/s3.rs` | store-read | `S3Objects: ObjectStore` (delegates `begin_upload`/`put_facts` to `upload.rs`), `get`, `record_download`, S3 probe |

`connect` loads ONE `SdkConfig` (region from `cfg.region`, default credential chain, `AWS_ENDPOINT_URL` honoured by aws-config) and builds both clients. When `AWS_ENDPOINT_URL` is set, build the S3 client with `force_path_style(true)` (LocalStack, test fakes). `connect` makes no AWS call and never fails on missing credentials; `probe` reports that (`aws_code` `NoCredentials`).

## SDK settings (non-obvious, all required)

- Timeouts: connect 3 s; SSM `operation_attempt_timeout` 3 s, 2 attempts; S3 UploadPart attempt 60 s, 3 attempts; every other S3 call wrapped in `tokio::time::timeout(10 s)`. No call can hang.
- **Stalled-stream protection DISABLED** (`StalledStreamProtectionConfig::disabled()`): it errors when the *consumer* of a response body is slow, which would kill a download to a slow recipient. A dropped S3 connection after a long client pause surfaces as a stream `io::Error`; the recipient resumes with Range.
- Request checksums `WhenRequired` if the SDK version has the knob (saves CPU, works against S3-compatible stores).
- Probe calls use `max_attempts = 1` via `config_override`.

## Error mapping (`aws.rs`)

Use `ProvideErrorMetadata::code()`; synthesise a code from the HTTP status when the body has none (HeadBucket: 403→`AccessDenied`, 404→`NoSuchBucket`, 301→`PermanentRedirect`). `ThrottlingException`, `TooManyUpdates`, `SlowDown`, `RequestLimitExceeded`, HTTP 429 → `Throttled{retry_after_secs: 2}`. Timeouts, dispatch failures, 5xx → `Unavailable{aws_code: "Timeout"|"DispatchFailure"|code, retry_after_secs: 2}`. `ParameterNotFound` → `Ok(None)` (get); `ParameterAlreadyExists` and S3 412 `PreconditionFailed` → `AlreadyExists`; `NoSuchKey` → `NotFound`. Everything else → `Other{aws_code}`. **Probe maps every failure to `Denied{resource, aws_code}`** (including timeouts, code `Timeout`), `resource` = `S3 bucket "<name>"` or `SSM prefix "<prefix>"`.

## Logging rule

Log only `tracing::warn!(op = "ssm.get", code = %code)`. Never log an SDK error with `{:?}`/`{}`, a `LinkRecord`, an object key from the request path, a metadata value or a request URL. The crate never enables SDK debug targets.

## SSM links (`ssm.rs`, `cache.rs`)

- Name `{ssm_prefix}/links/{id}`; `Type=String`, `Tier=Standard`, no tags, no description (so IAM needs no `AddTagsToResource`). `create`: `Overwrite=false`; `put`: `Overwrite=true`. Records stay far below 4 KB.
- Cache: `Mutex<HashMap<String, Entry{rec: Option<LinkRecord>, at: Instant}>>`. Positive TTL 10 s, negative (`Ok(None)`) TTL 2 s (short: a link created on another replica must be reachable within seconds). Errors are never cached and never replaced by stale data (a throttled store answers 503). `create`/`put` update the cache **only after SSM succeeded**, replacing any negative entry. Concurrent misses for one id coalesce into one `GetParameter` (`futures::future::Shared`). Evict expired entries on insert; if over 50 000 entries clear all.
- Read governor (token bucket, 30/s, burst 30, under SSM's 40 TPS default): a cache **miss** (unknown or never-seen id) takes a token or returns `Throttled{retry_after_secs:1}` without calling SSM; **refreshing** an id previously seen positive never waits or fails on the bucket (it still debits it). So a flood of random IDs cannot make a valid link's refresh fail.
- `probe`: `GetParametersByPath(Path="{prefix}/links", MaxResults=1, Recursive=false)`; empty result is success.

## Upload sink (`upload.rs`)

- **Lazy multipart.** `begin` makes no AWS call. Writes fill a `BytesMut` part buffer of **8 MiB**. On first full part: `CreateMultipartUpload` (key `objects/{id}`, `Content-Type: application/octet-stream`, user metadata `av-id`, `av-name` = percent-encoded UTF-8 (everything but unreserved), `av-uploaded-at` RFC 3339). Total < 8 MiB (including 0 bytes): single `PutObject` with the same metadata at `finish`.
- Each full part is frozen to `Bytes` and uploaded by a spawned task (`JoinSet`); **at most 4 in flight**: `write` awaits the oldest task before accepting the 5th part (backpressure to the request body). Peak ≈ 5 × 8 MiB = 40 MiB. 5 GiB ⇒ 640 parts.
- `finish`: flush last part, await all tasks, `CompleteMultipartUpload` with parts sorted by number. Budget after last byte: ≤ 4 parts in flight + Complete, < 3 s.
- First task failure is stored; the next `write`/`finish` returns it. `abort` = abort tasks, `AbortMultipartUpload` (ignore errors, log code). **`Drop` without finish/abort (client disconnect cancels the handler) must spawn the same abort** on the runtime.
- `put_facts`: `PutObject facts/{id}.json`, `application/json`, `If-None-Match: *`; 412 → `AlreadyExists`.

## Reads (`s3.rs`)

- `get(key, range)`: `GetObject` with `Range: bytes=start-end` when given; 404 → `NotFound`. `content_length` from the response. Stream via `futures::stream::unfold` over `ByteStream::try_next()`: no read-ahead, no buffering (20 concurrent 1 GB downloads cost kilobytes each). Count bytes yielded; if the S3 body ends before `content_length`, yield `Err(UnexpectedEof)` so the download is aborted and **not** counted.
- `record_download`: `PutObject downloads/{id}/{completed_at:%Y%m%dT%H%M%S%.3fZ}-{8 random base58}.json`, body = `DownloadEvent` JSON. No retry loop beyond SDK's 2 attempts.
- `probe`: `HeadBucket`, 6 s cap, concurrent-safe with the SSM probe (both self-limit to 6 s so the app's 10 s bound holds).

## Minimum IAM policy (app copies into `deploy/iam-policy.json`)

Exactly the calls above; README's tag/Delete actions are wrong and must go. Multipart create/upload-part/complete are covered by `s3:PutObject`. `HeadBucket` needs `s3:ListBucket`. No `DeleteObject`, `DeleteParameter`, tagging, KMS (v1 never deletes; step 2 cleanup adds its own).

```json
{"Version":"2012-10-17","Statement":[
 {"Sid":"Probe","Effect":"Allow","Action":["s3:ListBucket"],"Resource":"arn:aws:s3:::BUCKET"},
 {"Sid":"WriteObjects","Effect":"Allow","Action":["s3:PutObject","s3:AbortMultipartUpload"],
  "Resource":["arn:aws:s3:::BUCKET/objects/*","arn:aws:s3:::BUCKET/facts/*","arn:aws:s3:::BUCKET/downloads/*"]},
 {"Sid":"ReadObjects","Effect":"Allow","Action":["s3:GetObject"],"Resource":"arn:aws:s3:::BUCKET/objects/*"},
 {"Sid":"LinkState","Effect":"Allow","Action":["ssm:GetParameter","ssm:PutParameter","ssm:GetParametersByPath"],
  "Resource":["arn:aws:ssm:REGION:ACCOUNT:parameter/SSM_PREFIX/links","arn:aws:ssm:REGION:ACCOUNT:parameter/SSM_PREFIX/links/*"]}]}
```
(`SSM_PREFIX` without leading slash in the ARN.) Advise in the README: S3 lifecycle rule `AbortIncompleteMultipartUpload` after 1 day, as the backstop for crashed uploads.

## Items

`store-ssm` (crate skeleton, connect, errors, SSM + cache + governor), `store-upload` (sink, facts), `store-read` (S3Objects, get, record, probes). The last two need only `store-ssm`'s `aws.rs` signatures: `pub(crate) fn map_err<E>(op:&'static str, e: SdkError<E>) -> StoreError`.
