# Contract the checks use

Seams: `design/architecture.md` section "SEAMS". The binding decisions are in "Review decisions (binding)" at the end of that file.

- **Start:** `cargo build --release -p av-app`, then `target/release/artifact-vault` with no flags.
- **Environment:** `AWS_REGION`, `S3_BUCKET`, `SSM_PREFIX`, `ADMIN_KEY` (at least 16 chars) are required. Optional: `PORT` (default 8080, binds 0.0.0.0), `BASE_URL`, `AWS_ENDPOINT_URL` (path-style S3 when set).
- **Exit codes:** 0 after SIGTERM, 2 for a config or bind error (within 2 s, names every missing variable, in the order AWS_REGION, S3_BUCKET, SSM_PREFIX, ADMIN_KEY), 3 for a probe failure (within 10 s; `error: cannot use s3://{bucket}|ssm {prefix} (AWS said {code}).`). All output goes to stderr.
- **Routes:**
  - `GET|HEAD /health` and `/healthz` answer `200 ok\n`, with no key and no AWS call. Until the service is ready, every other route answers 503 `starting`.
  - `POST /files` takes `X-Admin-Key` and a multipart body with a `file` field. `ttl`, `name` and `note` come as query parameters or as form fields before `file`. Answers 201 with JSON `id, url, short_url, name, size, size_human, sha256, uploaded_at, expires, expires_at, note?, api_key, commands{curl,wget,verify,netrc}, handoff, warning`.
  - `DELETE /files/{id}` takes `X-Admin-Key`. Answers 200 `{id,name,status:"revoked",revoked_at,note?}`, idempotent.
  - `GET|HEAD /f/{id}` and `/f/{id}/{name}` take the key from `X-Api-Key`, the Basic password or `?api_key=`. Headers: Content-Length, Accept-Ranges: bytes, X-Checksum-SHA256, ETag, Content-Disposition. Range answers 206, a range past the end answers 416 with `Content-Range: bytes */size`.
- **Errors:** `text/plain; charset=utf-8`, one sentence of at most 200 chars ending in `\n`, a custom reason phrase, and `X-Error-Code` from core's table. A 401 carries `WWW-Authenticate: Basic realm="Artifact Vault", charset="UTF-8"`. Store throttling or unavailability answers 503 with Retry-After, never 401.
- **Storage layout:** S3 `objects/{id}`, `facts/{id}.json`, `downloads/{id}/…json`. SSM `{SSM_PREFIX}/links/{id}`.
- **Test server:** `av-testserver` (testkit) with `/__test/{advance,fault,stats,dump}`, as in `design/testkit.md`.
