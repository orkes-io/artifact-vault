# av-admin design: upload (POST /files) and revoke (DELETE /files/{id})

Against the seams in `architecture.md`; spec capability `admin` (`.cc/openspec/specs/admin/spec.md`). API shapes and error codes come from `product/ux/api.md` unless this file says otherwise. This file lists only what a builder cannot infer.

## Modules (crate `crates/av-admin`)

| File | Contents |
|---|---|
| `Cargo.toml`, `src/lib.rs` | `pub fn routes() -> Router<AppState>`: `POST /files` (with `DefaultBodyLimit::disable()`), `DELETE /files/:id` (axum 0.7 path syntax). Declares the modules. |
| `src/upload.rs` | The handler and the streaming loop (below). |
| `src/guard.rs` | `UploadGuard`: owns the `Box<dyn UploadSink>`, the semaphore permit and the SHA-256 state. Its `Drop` spawns `sink.abort()` unless `finish()` or `abort()` ran. |
| `src/handoff.rs` | `build(&HandoffInput) -> Handoff { curl, wget, verify, netrc, text }`; pure, no I/O. |
| `src/util.rs` | `pct_encode_segment`, `size_human`, `sh_quote`, `host_of(base_url)`, `fmt_utc_minutes`. |
| `src/revoke.rs` | The revoke handler. |

Extra dependencies for `app` to put in the workspace: axum feature `multipart`, `serde_urlencoded`, `percent-encoding`, plus the libraries already listed in `architecture.md`. Never `#[derive(Debug)]` on a type that holds an `api_key`, and never log one.

## Upload, in this order (the order is the design)

1. Extractors: `RequireAdmin` first, then `RawQuery`, then the raw `Request`. Nothing has touched the body yet.
2. Query `ttl`, `name`, `note` go through `core::parse_ttl`, `validate_name` and `validate_note`. Unknown parameters are ignored. A failure answers the core error at once. Every answer sent before the body is read carries `Connection: close`, so the client stops sending. A `Content-Length` above 5 GiB + 1 MiB is 413 here too.
3. Take a permit from a process-wide `OnceLock<Semaphore>` (4 permits): a fifth upload waits, it is not refused. The permit lives in the guard.
4. Build `Multipart::from_request(req, &())`. A request that is not multipart is `multipart_required`.
5. Reserve the id: `LinkId::generate()`, then `links.get` must return `None`, otherwise regenerate (3 tries). A storage error is the 503 here, before any byte is stored. The reservation is only a check (see Decisions 5).
6. Read fields in order. `ttl`, `name` and `note` text fields are capped at 4 KiB, and a form value overrides the query value. Each is validated as soon as it is read. Other fields before `file` are drained and ignored. The first field named `file` ends this phase. End of stream with no `file` is `file_missing`. The stored name is the `name` value, else the part's filename, validated by `validate_name`. An empty `name`, `note` or `ttl` field means "absent".
7. Stream the file. Loop `timeout(60s, field.chunk())`. The first non-empty chunk calls `begin_upload(ObjectMeta{id, name, uploaded_at: clock.now()})`, so an empty file never touches S3. For each chunk: add to `size` (over 5 GiB is `file_too_large`), `hasher.update(&chunk)` inline (no `spawn_blocking`: a chunk hashes in well under a millisecond), then `sink.write(chunk)` with the same `Bytes` and no copy. Never collect chunks. The sink's backpressure is the only buffer. A 60 s stall aborts and answers 408 `upload_interrupted`.
8. A file of 0 bytes is `file_empty`. Then call `multipart.next_field()` once more. If it returns `Some`, abort and answer `field_after_file` (naming the field). A multipart parse error aborts with `multipart_required`.
9. Commit, strictly in this order: `sink.finish()`, `objects.put_facts(Facts{..})`, `links.create(&rec)`. `create` (Overwrite=false) is the commit point. Any error aborts if possible and answers `From<StoreError>` (503 + Retry-After). Then 201.

Failure before `finish` always calls `abort`. A client that disconnects drops the handler future, so the guard's `Drop` does the abort. Without it, S3 keeps billed multipart parts.

## Decisions where the sources leave a choice

1. **`uploaded_at` is the instant `begin_upload` is called; `expires_at` is `clock.now()` at commit, plus the TTL.** A 60 s TTL must not lose 25 s to a 1 GB upload. `uploaded_at` goes into S3 metadata at multipart creation, so it cannot be the commit time. Both stay within J1's ±60 s.
2. **The response carries `expires` (the request's name) and `expires_at` (api.md), equal.** `uploaded_at`, `size`, `size_human`, `sha256`, `name`, `url`, `short_url`, `api_key`, `commands{curl,wget,verify,netrc}`, `handoff` and `warning` follow api.md. `note` is present only when given and is byte-exact: no trimming, so `a; b` survives. `Location` equals `url`.
3. **The note is admin-only.** It is in the 201 and revoke JSON and never in the handoff text.
4. **Errors** are core's text/plain sentence plus `X-Error-Code`. api.md's JSON shape is not used (architecture decision).
5. **ID reservation is a `links.get` pre-check plus `create` without overwrite at the end.** The seams cannot reserve an id before the record exists. The clash window (two uploads drawing the same id within seconds) is about 1e-14. On `AlreadyExists` the answer is 503.
6. **Revoke:** `RequireAdmin`, then `LinkId::parse` (a malformed id is 404 `link_not_found`, never 400), then `links.get` (store error → 503, `None` → 404). If `revoked_at` is already set, answer 200 with the stored body and write nothing. Otherwise set `revoked_at = clock.now()`, `links.put`, and answer 200 `{"id","name","status":"revoked","revoked_at","note"?}`. A failed `put` leaves the link untouched and answers 503. Revoking an expired link records the revocation (revoked wins over expired). The record has no other mutable field, so `put` of a copy read from the cache cannot lose an update. If step 2 or 3 ever adds one, revoke must switch to a compare-and-set.

## Handoff text (`handoff.rs`)

Follow `product/ux/handoff.md` word for word, with these deltas:
- The URL is `{BASE_URL}/f/{id}/{pct_encode_segment(name)}`. Every byte outside `A-Za-z0-9-._~` is percent-encoded as UTF-8. The URL then never needs shell quoting.
- The verify line is `echo '<sha>  <name>' | sha256sum -c -` with `sh_quote` (single quotes, `'` → `'\''`). Names are already free of `\`, `/` and control characters, so `sha256sum -c` reads them literally. Also print the macOS `shasum -a 256 -c -` line.
- Insert the key-out-of-history section (handoff.md form 1, `~/.netrc` with `machine {host_of(BASE_URL)} login key password <key>`, then the `--netrc` curl and plain `wget -c` commands) after the verify block. Forms 2 and 3 are one line each. A `?api_key=` form never appears, anywhere in `commands` or `handoff`.
- Expiry reads `YYYY-MM-DD HH:MM UTC` from `expires_at`. Size is `size_human`: binary units, one decimal (`918.5 MiB`), plain `N B` below 1 KiB.
- `commands.netrc` is the heredoc block. `commands.curl`, `wget` and `verify` are the same strings embedded in `handoff`.

## What I need from the other parts

- **core**: error codes `multipart_required`, `file_missing`, `file_empty`, `field_after_file`, `ttl_invalid`, `ttl_out_of_range`, `name_invalid`, `note_invalid`, `file_too_large`, `link_not_found`, `storage_unavailable`, and one new code, `upload_interrupted` (408, "The upload stopped arriving and nothing was stored; run the upload again."). `parse_ttl` errors name the allowed range (J1).
- **store**: `UploadSink::write` must apply backpressure with its own part buffer of at most 16 MiB (J1: 128 MiB peak with 4 uploads). `abort` must be safe after a failed `write`.
- **testkit** (for the acceptance checks): `MemStore` counters for `begin_upload`, `finish` and `abort`, one-shot fault injection on each trait method, a dump of every stored S3 metadata and SSM value, and a capture of the tracing output.

Known gap: after `finish`, a failed `put_facts` or `create` leaves an unreachable stored object (`ObjectStore` has no `delete`); the step-2 cleanup sweeps `objects/` entries without a record.
