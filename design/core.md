# av-core: shared model, config, keys, TTL, errors, admin auth

Implements every type in SEAMS of `design/architecture.md` exactly. This file only records what the seams leave open. Crate `crates/av-core`, library only, no I/O, no AWS, no logging of values.

## Layout (one owner per file)

`lib.rs` (declares modules, re-exports **everything public at the crate root**, so `av_core::AppState`, `av_core::LinkId`… work) · `consts.rs` · `model.rs` · `store.rs` · `state.rs` · `error.rs` · `config.rs` · `keys.rs` · `ttl.rs` · `names.rs`.

Dependencies for `app` to put in the workspace: axum 0.7, http, hyper 1 (for `ext::ReasonPhrase`), async-trait, bytes, futures, serde (derive), chrono (serde), sha2, hex, rand, base64, subtle; dev: serde_json. No `bs58` crate: the alphabet is a const.

`consts.rs`: `MIN_TTL=60s`, `MAX_TTL=365d`, `DEFAULT_TTL=30d`, `MAX_NAME_BYTES=200`, `MAX_NOTE_CHARS=200`, `MAX_UPLOAD_BYTES=5 GiB`, `LINK_CACHE_SECS=10`, `API_KEY_LEN=46`.

## model.rs

- `LinkId`: alphabet `123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz`. `generate` draws OsRng bytes and **rejects bytes ≥ 232** (58×4) so there is no modulo bias. `parse` accepts exactly 8 chars, all in the alphabet (so `0 O I l`, 7 or 9 chars → `None`, which the download route answers 404).
- Timestamps: every `DateTime<Utc>` in `LinkRecord`, `Facts`, `DownloadEvent` is (de)serialised with a `ts_secs` serde module as `%Y-%m-%dT%H:%M:%SZ`. `pub fn fmt_ts(&DateTime<Utc>) -> String` and `pub fn trunc_secs(DateTime<Utc>) -> DateTime<Utc>` are public; creators of a `LinkRecord` truncate `now` to seconds so the stored expiry equals the one shown to the user.
- `LinkRecord::state(now)`: revoked wins over expired; expired iff `now >= expires_at`. `LinkRecord` has a hand-written `Debug` that omits `key_sha256` and `note`.
- `ByteRange::len() = end_inclusive - start + 1`.

## config.rs, keys.rs

- `from_env` takes a getter (tests inject a map). A value that is unset, empty or whitespace-only is **Missing**. Errors come back in the order AWS_REGION, S3_BUCKET, SSM_PREFIX, ADMIN_KEY, then PORT, BASE_URL, so the app prints all of them in one run. ADMIN_KEY: Missing xor `AdminKeyTooShort{len}` (`chars().count() < 16`). `SSM_PREFIX`: prepend `/` if absent, strip trailing `/`; if empty after that, or it contains chars outside `[A-Za-z0-9_.\-/]`, or contains `//`, it is `Invalid`. `PORT` must parse as u16 > 0. `BASE_URL` must start with `http://` or `https://`; trailing `/` stripped; default `http://localhost:{PORT}`.
- `impl Display for ConfigError` writes the one line the app prints (names the variable; the too-short case says `ADMIN_KEY is {len} characters; it must be at least 16. Generate one with: openssl rand -hex 24`). **No variant ever holds the key text, only its length.**
- `AdminKey` stores **only SHA-256(key)**, never the plaintext. `verify` hashes the presented value and compares the two 32-byte digests with `subtle::ConstantTimeEq`, so timing does not depend on how many leading characters match. `Debug` prints `AdminKey(<redacted>)`; no `Display`, no `Clone` of plaintext (it has none). `Config` may derive `Debug`.
- `key_matches(presented, stored_hex)`: hash presented; decode `stored_hex` (bad hex → 32 zero bytes, still compared, result false); constant-time compare. `generate_api_key` = `"ak_"` + base64url-nopad of 32 OsRng bytes (46 chars).

## ttl.rs, names.rs

- `parse_ttl`: trim ASCII whitespace at both ends; `None`/empty → 30d. Grammar `^[0-9]+[smhd]?$` (lowercase units only; no sign, no dot, no inner space): anything else → `ttl_invalid`. Bare integer = days. Compute in u128 with saturation, so a huge number is `ttl_out_of_range`, never a panic. Range check 60s..=365d inclusive → `ttl_out_of_range`. Both errors echo the value via `sanitize_arg` (below).
- `validate_name`: returns the input **unchanged** (no trimming, no path stripping, quotes and `;` allowed; the download route owns header encoding). Errors: empty, `.`/`..`, contains `/`, `\`, any Unicode control char (Cc, incl. DEL), or > 200 bytes → `name_invalid`.
- `validate_note`: ≤ 200 Unicode scalars, no control chars (newline included) → else `note_invalid`; `""` is `Ok("")` and the caller maps empty to `None`. Text is otherwise untouched (`;` kept).

## error.rs: the single wording table

One `const TABLE: &[Spec{code,status,reason,sentence}]`; `pub fn api_error(code, args: &[&str]) -> ApiError` fills `{0}`; typed helpers (`ApiError::link_expired(ts)`, `::key_invalid()`, `::storage_unavailable(secs)`, …) call it. Callers never write wording.

Rules: sentence = ONE sentence, ≤ 200 chars after filling, ends `.`, contains no `. ` / `? ` / `! ` and no newline; body is `sentence + "\n"`. Reason phrase: printable ASCII only, ≤ 80 chars, same meaning as the sentence, set via `hyper::ext::ReasonPhrase` in response extensions. `sanitize_arg(s)`: replace every non-ASCII-graphic char with `?`, truncate to 24 chars. **A user-supplied value never reaches the reason phrase; the API key, admin key and request path never appear in any sentence.** Headers: `Content-Type: text/plain; charset=utf-8`, `X-Error-Code`, `Cache-Control: no-store`, `Retry-After` when set, and `WWW-Authenticate: Basic realm="Artifact Vault", charset="UTF-8"` on **every** 401 (RFC 9110).

| status | code | reason phrase | sentence |
|---|---|---|---|
| 400 | multipart_required | Request must be multipart/form-data | The request body must be multipart/form-data with a file field, for example curl -F file=@build.zip. |
| 400 | file_missing | No file field in the form | The form has no file field, so add --form file=@<path> (the @ is required). |
| 400 | file_empty | File is empty | The uploaded file is empty (0 bytes), so check the path before uploading again. |
| 400 | field_after_file | Form field after file | A form field came after the file field, so put ttl, name and note before file or send them as query parameters. |
| 400 | ttl_invalid | TTL not understood | The ttl {0} is not a number of days or a duration, so use a value from 60s to 365d such as 30, 12h or 90m. |
| 400 | ttl_out_of_range | TTL out of range | The ttl {0} is outside the allowed range of 60s to 365d, so send for example 30 for 30 days. |
| 400 | name_invalid | Filename not usable | The name must be 1 to 200 bytes with no slash, backslash or control characters and must not be a lone dot or two dots. |
| 400 | note_invalid | Note not usable | The note must be at most 200 characters with no control characters, so shorten it. |
| 400 | bad_request | Bad request | The request could not be understood, so check the form fields and try again. |
| 401 | admin_key_missing | Admin key required | This endpoint needs the admin key, so send it in the X-Admin-Key header. |
| 401 | admin_key_invalid | Admin key incorrect | The admin key is not correct, so check the ADMIN_KEY the service was started with. |
| 401 | key_missing | API key required | This link needs its API key, so send it in an X-Api-Key header or as the password in ~/.netrc. |
| 401 | key_invalid | API key incorrect | The API key does not match this link, so check that you copied all 46 characters starting with ak_. |
| 404 | link_not_found | Link not found | No such link exists or it was removed, so check the URL or ask the sender for a new link. |
| 404 | not_found | Not found | Nothing exists at this address, and downloads live under /f/<id>/<filename>. |
| 405 | method_not_allowed | Method not allowed | This method is not supported on this address, so check the documentation. |
| 408 | upload_interrupted | Upload interrupted | The upload stopped arriving and nothing was stored, so run the upload again. |
| 410 | link_expired | Link expired {0} | This link expired at {0}, so ask the person who sent it for a new link. |
| 410 | link_revoked | Link revoked by sender | The sender revoked this link at {0}, so ask them for a new link. |
| 413 | file_too_large | File too large | The file is larger than the 5 GiB limit, so split it or ask the operator. |
| 416 | range_not_satisfiable | Range not satisfiable | The requested range starts beyond the end of the {0}-byte file, so delete the partial download and start again. |
| 500 | internal | Internal error | Something went wrong on our side, so retry and tell your Orkes contact if it repeats. |
| 503 | busy | Server busy, retry | Too many downloads are running, so retry in {0} seconds because wget -c and curl -C - resume. |
| 503 | storage_unavailable | Storage unavailable, retry | The storage service did not answer and nothing was changed, so retry in {0} seconds. |

(`{0}` for expired/revoked is `fmt_ts`; for 503 it is the same number as `Retry-After`.)

`ApiError` fields stay `pub` so a caller may build an app-local code (app's `starting` 503) or add a header after `into_response()` (download's `Content-Range: bytes */{size}` on 416, admin's `Connection: close`); every code in the table goes through `api_error`.

`From<StoreError>`: `Throttled`/`Unavailable` → `storage_unavailable`, `Retry-After = clamp(retry_after_secs, 1, 60)` (0 → 5). Every other variant → `internal` (500). **No variant maps to 401, and the AWS code is never put in the response** (stores log it). `AlreadyExists` is meant to be handled by `admin` (new id); the 500 is only a fallback.

## state.rs

`SystemClock`. `RequireAdmin`: `FromRequestParts<AppState>`, `Rejection = ApiError`; reads only the **`X-Admin-Key` header** (first value; non-UTF-8 → invalid), never the query string or Basic, so the admin key cannot reach a URL log. Runs on parts, so it rejects before any body byte is read.

## Build items (no cycle, one edge)

- **`core-foundation`** (no dependency): `Cargo.toml`, `lib.rs`, `consts.rs`, `model.rs`, `store.rs`, `error.rs` (the whole table, `sanitize_arg`, `IntoResponse`, `From<StoreError>`). None of these needs config, keys or state. `lib.rs` declares **all ten** modules with `pub use <mod>::*;` and this item creates `config.rs`, `keys.rs`, `ttl.rs`, `names.rs`, `state.rs` as empty files (a glob re-export of an empty module compiles), so the crate builds on its own.
- **`core-inputs`** (depends on `core-foundation`): fills `config.rs`, `keys.rs`, `ttl.rs`, `names.rs` and `state.rs`. `state.rs` (`Clock`, `SystemClock`, `AppState`, `RequireAdmin`) lives here because it needs `Config`/`AdminKey` (this item) and `ApiError`/store traits (foundation). It never edits `lib.rs`.

## Check harness (for the checks listed in the proposals)

The checks build a throwaway crate in `$TMPDIR` with a path dependency on `av-core`, mount tiny axum routes that return the `ApiError` values and use `RequireAdmin`, serve on `127.0.0.1:0`, and read **raw TCP** so the real status line (reason phrase) and headers are seen. Config, key, TTL and name cases call the public functions directly. No AWS, no other crate.
