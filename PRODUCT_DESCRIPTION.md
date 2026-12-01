# Artifact Vault — Product Description

## What it is

A lightweight binary artifact hosting service — "TinyURL for files". You upload a file, get back a short URL and an API key. Anyone with the URL and API key can download it. No login, no portal, no overhead.

## The job it does

Orkes releases build artifacts (JARs, ZIPs, up to ~1 GB) to S3. Right now, handing a release to a customer means sharing raw S3 paths and managing AWS access. We need a simpler handoff: generate a URL and an API key, send both to the customer, they wget it.

This also covers any team that needs to distribute internal binaries or large files to external parties without granting them cloud access.

## Who it is for

- **Orkes SRE / release engineers** — uploading artifacts, generating download links and API keys to share with customers.
- **Customer engineers / end users** — downloading artifacts using a URL and API key they were given (no AWS account, no portal, just an HTTP client or wget).

## Core behaviour

### Upload
- `POST /files` with the file (multipart) and optional TTL (default 30 days, max 365).
- Stores the file in S3 using the IAM role of the running VM or pod — no hardcoded AWS credentials.
- Returns a short download URL (e.g. `/f/xK3mQ`) and an API key.

### Download
- `GET /f/{id}` with the API key in the `X-Api-Key` header (or `?api_key=` query param).
- Validates the key and TTL; returns the file bytes (streamed, not buffered in memory).
- Returns 401 on a bad key, 410 on an expired link.

### Key management
- API keys are stored in **AWS Parameter Store** (SSM), not in a local database.
- Keys are scoped to a single file ID.
- `DELETE /files/{id}` revokes the key and marks the link expired.
- No key rotation UI needed for v1.

### Admin
- `GET /files` lists all active links (upload date, expiry, file name, size, download count).
- Protected by a separate admin API key set via environment variable.

## What it is NOT (v1)

- No user accounts or multi-tenancy.
- No web UI for upload — CLI or curl is the interface.
- No resumable uploads.
- No CDN or presigned S3 URLs — the service streams from S3 through itself so the API key is always validated server-side.

## Implementation preferences

- **Language:** Rust (async, using Tokio + Axum or Actix-web).
- **Storage:** AWS S3 — bucket and prefix configurable via environment variable.
- **Key store:** AWS SSM Parameter Store — prefix configurable via environment variable.
- **Auth:** API key in `X-Api-Key` header; admin key in `X-Admin-Key` header.
- **Config:** environment variables only, no config files. Runs with no flags: `./artifact-vault`.
- **Deployment:** single stateless binary; runs on EC2 or in a Kubernetes pod using the instance/pod IAM role for AWS access.
- **No database** — S3 object metadata (custom headers) stores file name, TTL, and download count. SSM stores the key-to-fileId mapping.

## Acceptance bar

1. `curl -F file=@artifact.zip http://localhost:8080/files` returns `{"url":"http://localhost:8080/f/xK3mQ","api_key":"..."}` in under 2 s for a 100 MB file.
2. `curl -H "X-Api-Key: ..." http://localhost:8080/f/xK3mQ -o out.zip` downloads the same bytes.
3. The same request after TTL expiry returns 410.
4. A wrong API key returns 401.
5. After `DELETE /files/xK3mQ` with the admin key, download returns 410.
6. The binary starts with `AWS_REGION`, `S3_BUCKET`, `SSM_PREFIX`, and `ADMIN_KEY` set and no other config.
