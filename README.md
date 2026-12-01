# Artifact Vault

A small HTTP service for handing a build artifact to someone outside the company. Upload a file, get back a link and a per-link API key. The recipient downloads it with stock `wget` or `curl` — no AWS account, no portal, no client to install. You control expiry and can revoke a link at any time.

One static binary (Rust, Tokio, Axum). Backed by `s3://orkes-artifacts-repo` (us-east-1) for file storage and AWS SSM Parameter Store for link records.

**Service URL:** `https://vault.orkes.io`

---

## For Orkes CI — uploading an artifact

You need `ADMIN_KEY` from Secrets Manager (ask SRE) and `ARTIFACT_VAULT_URL=https://vault.orkes.io`.

```bash
curl -fsS -H "X-Admin-Key: $ADMIN_KEY" \
  --form-string ttl=30d \
  --form-string note="Acme Corp — conductor-5.6.3" \
  -F file=@conductor-5.6.3.zip \
  "$ARTIFACT_VAULT_URL/files" > upload.json

# Print the handoff text — paste this into the customer Jira/Slack/email
jq -r .handoff upload.json
```

The `201` response includes:

| Field | Meaning |
|---|---|
| `id` | 8-char link ID |
| `url` | Full download URL including filename |
| `api_key` | Customer's key — shown **once**, store it now |
| `sha256` | File checksum for the customer to verify |
| `expires_at` | When the link dies |
| `handoff` | Ready-to-paste text with curl/wget/verify commands |

`ttl` accepts `60s`, `90m`, `12h`, `30d`; a bare integer means days (min 60s, max 365d, default 30d).

---

## For customers — downloading

Paste the `handoff` text from the Jira ticket into a terminal. It looks like:

```
Orkes has shared a file with you: conductor-5.6.3.zip (142 MB)
The link works until 2025-02-14 10:30 UTC.

Download with curl:
  curl -fL -C - -O -H "X-Api-Key: ak_..." https://vault.orkes.io/f/aBcD1234/conductor-5.6.3.zip

Then check the file (prints "OK" for the file):
  echo '<sha256>  conductor-5.6.3.zip' | sha256sum -c -
```

The key opens this one file only. If a download stops mid-way, run the same command again — it resumes where it left off (`-C -`).

**Troubleshooting:**

| Error | Meaning |
|---|---|
| `401` | Key was not copied in full |
| `410` | Link expired or was revoked — ask Orkes for a new one |
| `503` | Service busy — wait a minute and retry |

---

## Revoke a link

```bash
curl -fsS -X DELETE -H "X-Admin-Key: $ADMIN_KEY" \
  "$ARTIFACT_VAULT_URL/files/{id}"
```

Takes effect within 15 seconds across all replicas. A revoked link returns `410` for 90 days, then `404`.

---

## Endpoints

| Method | Path | Auth | Purpose |
|---|---|---|---|
| `POST` | `/files` | `X-Admin-Key` | Upload; returns `201` with link + key |
| `GET`/`HEAD` | `/f/{id}/{filename}` | API key | Streamed, resumable download |
| `DELETE` | `/files/{id}` | `X-Admin-Key` | Revoke a link |
| `GET` | `/health` | none | `200 ok`, no AWS call |

---

## Infrastructure

| Component | Value |
|---|---|
| Region | `us-east-1` |
| S3 bucket | `orkes-artifacts-repo` |
| SSM prefix | `/artifact-vault/prod/links/{id}` |
| IAM | Service runs under an EC2/ECS role — no long-lived keys |

Files are stored at `s3://orkes-artifacts-repo/objects/{id}`. The `api_key` is never stored — only its SHA-256 hash is written to SSM. The admin key is never logged.

For deployment details, IAM policy, and CI wiring see [DEPLOY.md](DEPLOY.md).

---

## Local development

```bash
cargo build --release
cargo clippy

# Run against LocalStack
docker run -d -p 4566:4566 localstack/localstack
aws --endpoint-url=http://localhost:4566 s3 mb s3://local-artifacts
AWS_ENDPOINT_URL=http://localhost:4566 AWS_ACCESS_KEY_ID=test AWS_SECRET_ACCESS_KEY=test \
  S3_BUCKET=local-artifacts SSM_PREFIX=/artifact-vault/local AWS_REGION=us-east-1 \
  ADMIN_KEY=$(openssl rand -hex 24) cargo run --release -p av-app
```

License: Apache 2.0.
