# Artifact Vault

A small, self-hosted HTTP service for handing a build artifact to someone outside the company. Upload a file, get back a link and a per-link key. The recipient downloads it with stock `wget` or `curl`: no AWS account, no portal, no client to install. You control expiry and can revoke a link.

One static binary (Rust, Tokio, Axum). It runs under the instance or pod IAM role and needs four settings.

## Quick start

Upload (admin key required). Use `--form-string` for `note` and `name`: `-F` truncates a value at `;`. Send `ttl`, `name` and `note` before `file`.

```bash
curl -fsS -H "X-Admin-Key: $ADMIN_KEY" \
  --form-string ttl=30d --form-string note="Helios Bank, ticket 4711" \
  -F file=@orkes-conductor-5.6.3.zip "$BASE/files" > upload.json   # keep the key out of CI logs
jq -r .handoff upload.json                                          # paste this into the ticket
```

The `201` response has `id`, `url` (`/f/{id}/{filename}`), `api_key` (shown once, stored only as a SHA-256 hash), `size`, `sha256`, `expires`, `note`, and `handoff` text with a download command, a verify command and a key-out-of-history form.

`ttl` accepts `60s`, `90m`, `12h`, `30d`; a bare integer means days. Minimum 60s, maximum 365d, default 30d. It is validated before any file byte is stored.

## Download

```bash
wget -c --header="X-Api-Key: ak_..." "$BASE/f/{id}/{filename}"
curl -fLOC - -H "X-Api-Key: ak_..." "$BASE/f/{id}/{filename}"
echo "<sha256>  <filename>" | sha256sum -c -
```

The key is accepted three ways: the `X-Api-Key` header (default), the HTTP Basic password (put it in `~/.netrc` to keep it out of argv and history), and `?api_key=` for tools that cannot set headers. A query-string key is visible to proxies and load-balancer logs; the service itself never logs it. `/f/{id}` also works. Downloads are streamed with `Content-Length`, `Content-Disposition`, `Accept-Ranges: bytes`, Range/206/416 and an `X-Checksum-SHA256` header, so `wget -c` and `curl -C -` resume.

## Settings

| Variable | Required | Meaning |
|---|---|---|
| `AWS_REGION` | yes | AWS region, e.g. `us-east-1` |
| `S3_BUCKET` | yes | Bucket for file bytes and write-once records |
| `SSM_PREFIX` | yes | SSM parameter path prefix, e.g. `/artifact-vault/prod` |
| `ADMIN_KEY` | yes | Admin key, at least 16 characters. Generate one with `openssl rand -hex 24` |
| `PORT` | no | Listen port, default `8080` |
| `BASE_URL` | no | Public base URL used in links, default `http://localhost:$PORT` |
| `AWS_ENDPOINT_URL` | no | Custom endpoint, for LocalStack |

```bash
AWS_REGION=us-east-1 S3_BUCKET=orkes-artifacts SSM_PREFIX=/artifact-vault/prod \
ADMIN_KEY=$(openssl rand -hex 24) ./artifact-vault
```

Build with `cargo build --release -p av-app`; the binary is `target/release/artifact-vault`.

## Endpoints

| Method and path | Auth | Purpose |
|---|---|---|
| `POST /files` | `X-Admin-Key` | Upload (multipart `file`); returns the 201 above |
| `GET`/`HEAD /f/{id}/{filename}`, `/f/{id}` | API key | Streamed, resumable download |
| `DELETE /files/{id}` | `X-Admin-Key` | Revoke a link |
| `GET /health`, `/healthz` | none | `200 ok`, no AWS call |

Until startup checks finish, every other route answers `503` with body `starting`.

## Errors

Every error is plain text: a status, a reason phrase and one sentence. Store throttling is always `503` with `Retry-After`, never `401`. Each response has an `X-Error-Code` header.

| Status | Code | Meaning |
|---|---|---|
| 400 | `ttl_invalid`, `ttl_out_of_range`, `file_missing`, `file_empty`, `field_after_file`, `name_invalid`, `note_invalid` | Bad upload request |
| 401 | `admin_key_missing`, `admin_key_invalid`, `key_missing`, `key_invalid` | Missing or wrong key (carries `WWW-Authenticate`) |
| 404 | `link_not_found`, `not_found` | Unknown link or path |
| 410 | `link_expired`, `link_revoked` | Expired (with its time) or revoked by the sender |
| 413 | `file_too_large` | Larger than 5 GiB |
| 416 | `range_not_satisfiable` | Range starts past the end of the file |
| 503 | `storage_unavailable`, `busy` | Retry after `Retry-After` seconds |

A wrong key on an expired or revoked link is `401`, not `410`. Expiry is checked on every request.

## Revoke

```bash
curl -fsS -X DELETE -H "X-Admin-Key: $ADMIN_KEY" "$BASE/files/{id}"
```

Effective on the next request to the same instance and within 15 s on other replicas. Revoking twice returns the same answer. A revoked or expired link answers `410` for 90 days, then `404`.

## Startup and exit codes

All output goes to stderr and never contains a key. Missing settings are all named in one run (exit within 2 s). An `ADMIN_KEY` under 16 characters is refused. The service exposes only health while it probes the bucket and SSM prefix; other routes return `503 starting` until it is ready.

| Exit | Meaning |
|---|---|
| 0 | Clean stop after SIGTERM/SIGINT |
| 2 | Config or bind error |
| 3 | Bucket or prefix unreachable: `error: cannot use s3://{bucket} (AWS said {code}).` within 10 s |

## Running with LocalStack

Create the bucket; SSM needs no setup, parameters are created on first upload.

```bash
docker run -d -p 4566:4566 localstack/localstack
aws --endpoint-url=http://localhost:4566 s3 mb s3://local-artifacts
AWS_ENDPOINT_URL=http://localhost:4566 AWS_ACCESS_KEY_ID=test AWS_SECRET_ACCESS_KEY=test \
S3_BUCKET=local-artifacts SSM_PREFIX=/artifact-vault/local AWS_REGION=us-east-1 \
ADMIN_KEY=$(openssl rand -hex 24) cargo run --release -p av-app
```

## Deployment

The binary is stateless and takes credentials from the instance profile or pod service account (IRSA); set no AWS keys in production. Attach the policy in `deploy/iam-policy.json` (see `deploy/README.md`). From a private subnet, add an S3 gateway VPC endpoint (or a NAT route) and reach SSM likewise. Bytes always stream through the service, so raise proxy or ingress body-size limits and timeouts for 1 GB uploads and downloads.

Storage layout: S3 `objects/{id}`, `facts/{id}.json`, `downloads/{id}/…`; SSM `{SSM_PREFIX}/links/{id}`.

## Known risks

- One admin key does upload and revoke, so it sits in CI. Rotate it by restarting with a new `ADMIN_KEY`.
- `?api_key=` shows up in proxy and load-balancer logs; prefer the header or `~/.netrc`.
- A download counts when the server sends the last byte, not when the file is installed.

## Development

```bash
cargo build --release
cargo clippy
```

License: Apache 2.0.
