# av-download: GET/HEAD /f/{id} and /f/{id}/{filename}

Scope: the recipient's path (J2, J3, J4, J5 expiry+revoked answers). Builds only against the SEAMS in `design/architecture.md`. Crate `crates/av-download` (lib), exports `pub fn routes() -> Router<AppState>`. Error wording, reason phrases and `X-Error-Code` belong to `av-core`; this crate only chooses the code. Codes used (from api.md): `link_not_found`, `key_missing`, `key_invalid`, `link_expired`, `link_revoked`, `range_not_satisfiable`, `storage_unavailable`.

## Files (this part owns all of them)

- `Cargo.toml`: deps `av-core`, tokio, axum 0.7, futures, bytes, chrono, base64, percent-encoding, httpdate, tracing, pin-project-lite, hex; dev-deps `av-testkit`, tokio (a dev-dependency cycle through av-testkit is fine for integration tests under `tests/`). `app` adds the workspace entries.
- `src/lib.rs`: `routes()`: `/f/:id` and `/f/:id/*name` (wildcard: the name is never validated or used) both `get(serve)`. axum routes HEAD to the GET handler; `serve` takes `Method` and skips the body.
- `src/key.rs`, `src/range.rs`, `src/headers.rs`, `src/stream.rs`, `src/serve.rs`: below.

## Fixed internal signatures (so items can be built in parallel)

```rust
// key.rs
pub struct PresentedKey(String);                       // no Debug/Display/Clone-to-log; .as_str() only for key_matches
pub fn extract_key(h: &HeaderMap, raw_query: Option<&str>) -> Option<PresentedKey>;
// range.rs
pub enum RangeDecision { Full, Partial(ByteRange), Unsatisfiable }
pub fn decide(range: Option<&str>, if_range: Option<&str>, size: u64, etag: &str, last_modified: DateTime<Utc>) -> RangeDecision;
// headers.rs
pub fn content_disposition(name: &str) -> HeaderValue;
pub fn base_headers(rec: &LinkRecord) -> HeaderMap;    // everything except Content-Length / Content-Range / body
// stream.rs
pub struct CompletionStream;                           // Stream<Item = Result<Bytes, io::Error>>
impl CompletionStream { pub fn new(inner: BoxStream<'static, Result<Bytes, io::Error>>, expect_len: u64, on_complete: impl FnOnce() + Send + 'static) -> Self }
```

## serve.rs flow (the seam's check order, nothing else)

1. `LinkId::parse(id)` fails → 404 `link_not_found` without touching a store.
2. `links.get`: `Err(e)` → `ApiError::from(e)` (503 + Retry-After, never 401); `None` → 404.
3. `extract_key` → `None` = 401 `key_missing`; `key_matches(presented, rec.key_sha256)` false = 401 `key_invalid`. The key check comes before state, so a wrong key on an expired or revoked link is 401 and a state is only revealed to the key holder.
4. `rec.state(clock.now())`: `Expired` → 410 `link_expired` (core renders `expires_at` as ISO-8601); `Revoked` → 410 `link_revoked`. `clock.now()` is read per request; there is no download-side cache of state.
5. `decide(...)`: `Unsatisfiable` → 416 built from core's error, then `Content-Range: bytes */{size}` inserted by this crate (core's ApiError carries no extra headers).
6. HEAD: headers only, never calls `objects.get`, never records. GET: `objects.get(&rec.object, range)`; `StoreError::NotFound` (object gone while the record lives) → 404 `link_not_found`; other errors → `ApiError::from`.
7. Build the response with `Body::from_stream(CompletionStream)`. No buffering, no `collect`, no compression, no per-request timeout layer on these routes (the app must not layer them).

## Key extraction (key.rs)

Order: `X-Api-Key`, then `Authorization: Basic` (base64 decode, split at the FIRST `:`, password is the key, username ignored), then `?api_key=` (percent-decode `%XX` only; `+` stays `+`). The first source that is present and non-empty is used and the others are not tried (api.md): a wrong header plus a right query is 401. A non-Basic `Authorization` is ignored. The query string is parsed from `Uri::query()` and is never put in any log field, error or span. `PresentedKey` has no Debug so a `{:?}` cannot leak it.

## Range (range.rs)

Only `bytes=` with exactly one range is honoured. Anything else (other unit, multi-range, unparseable) is `Full` (RFC 9110 allows ignoring). `a-b` with `b >= size` clamps to `size-1`; `a-` ; `-n` (n > size = whole file, n = 0 = unsatisfiable); `a >= size` = `Unsatisfiable`. `size == 0`: no Range or an ignored Range → 200 with Content-Length 0; any valid single `bytes=` range → `Unsatisfiable` (416 with `Content-Range: bytes */0`). `If-Range`: honour the range only if it equals the strong ETag (`"{sha256}"`) or the `Last-Modified` HTTP-date exactly (second precision); else `Full`.

## Headers (headers.rs)

`Content-Type: application/octet-stream`, `Accept-Ranges: bytes`, `Content-Length` (= range length on 206), `Content-Disposition`, `ETag: "{sha256}"`, `Last-Modified` (uploaded_at, HTTP-date), `X-Checksum-SHA256: {sha256 hex}`, `Repr-Digest: sha-256=:{base64}:`, `Digest: sha-256={base64}` (both of the whole file, also on 206), `X-Link-Expires: {ISO}`, `Cache-Control: private, no-store`, `X-Content-Type-Options: nosniff`, `Content-Range` on 206.

`content_disposition(name)`: `attachment; filename="<fallback>"; filename*=UTF-8''<pct>`. Fallback: every char outside printable ASCII or in `" \ ; % / ` and controls (incl. CR/LF) becomes `_`; empty becomes `download`. `pct`: percent-encode every UTF-8 byte except RFC 8187 attr-chars (`ALPHA DIGIT ! # $ & + - . ^ _ ` | ~`). The result is pure visible ASCII, so `HeaderValue::from_str` cannot fail or inject. The name always comes from `rec.name`, never from the URL.

## Completion detection (stream.rs): the only non-obvious part

`on_complete` must fire exactly once per transfer that delivered the last byte of the response. hyper may stop polling a body whose Content-Length is satisfied and never poll the final `None`, so the end is detected in two ways: (a) the inner stream returns `None` with `sent == expect_len`; or (b) on `Drop`, if `sent == expect_len` and it has not fired. A flag guards "once". Cases:
- sent < expect_len at drop (client left, proxy cut) → never fires: an abandoned attempt counts 0.
- inner ends early (`None` with `sent < expect_len`) or yields more than `expect_len` → the stream yields `Err(io::ErrorKind::UnexpectedEof / InvalidData)` so the connection is aborted and curl/wget see a failure, never a short 200. Never fires.
- inner `Err` → forward it, never fires.

`serve.rs` passes a closure that, only when the response is a 200 or a 206 with `end_inclusive == size-1`, runs `tokio::spawn(objects.record_download(DownloadEvent{ id, completed_at: clock.now(), bytes_sent: range len, range_start, user_agent: UA truncated to 200 chars, control chars stripped }))`. Retry only `StoreError::Throttled` (a request that was definitely not applied), at most 3 times with 200 ms / 1 s backoff; other errors are logged by AWS code only (no retry: an ambiguous failure could double count). A resumed sequence counts once because the abandoned first attempt never fires and the 206 that ends at the last byte fires once.

## Decisions

- No concurrency cap or `busy` 503 in v1: memory stays bounded by backpressure (one chunk in flight per connection) and the store's `ObjectBody` stream, which is lazy.
- 401 and 404 paths make no S3 call and one cached SSM read at most, so p95 ≤ 300 ms holds and unknown-ID floods cost no S3.
- `X-Checksum-SHA256` etc. are served only after the key check, so the checksum is not public.
