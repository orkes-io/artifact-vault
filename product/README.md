# Product

The request: # Artifact Vault — Product Description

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

This folder is the product team's output: who the product is for and why ours would be the best of its kind (`brief.md`), the bar it must meet (`bar.md`), the experience (`ux/`), what should be built, in order (`roadmap.md`), and every decision with its reason (`decisions.md`). The research behind it is in `research/`.

**Why the team stopped:** Good enough to build. Evidence: - The landscape covers eight alternatives, each with a stated position, strengths and weaknesses. The GitHub sources were read; the AWS, curl and wget documentation is cited and marked for re-verification. - THE BET is argued from first principles and from the persona walk's finding that three customers meant three full uploads. - The full HTTP contract, the handoff

**Spent:** $15.62 of $40.00

## The experience

(no screen was drawn)

# Roadmap

What should be built for "# Artifact Vault — Product Description ## What it is A lightweight binary artifact hosting service — "TinyURL for files". You upload a file, get back a short URL and an API key. Anyone with the URL an", in order. Each step is a request a build
team can take as it is: it names what to build, why, and the journeys of the bar it moves.

## 1. 1. Hand off a release: upload, first-try download, resume, expiry, startup (large)

Build the Artifact Vault binary so that an Orkes engineer can upload a release and a customer can download it with stock wget or curl on the first try. It runs with only AWS_REGION, S3_BUCKET, SSM_PREFIX and ADMIN_KEY (BASE_URL and PORT optional) under the instance or pod role.

Scope:
- Upload, authenticated with the admin key. TTL as a duration (default 30d, 60s to 365d), optional name and note, accepted as form fields or query parameters and validated before any bytes are stored. Streams to S3 without buffering. Computes SHA-256 on the way in. Returns the 201 with the link ending in the filename, the key shown once, size, sha256, expiry, note and a pasteable handoff text.
- Download at /f/{id}/{filename} and /f/{id}. Key accepted from the header, the Basic password or the query parameter. Streamed, with Content-Length, Content-Disposition, Accept-Ranges, Range/206/416 and the SHA-256 header. Expiry checked on every request.
- Every error a downloader can get is a status, a reason phrase and a one-sentence plain-text body. SSM throttling is 503, never 401.
- Keys stored only as hashes. No key ever written by the service to its output.
- Startup that fails fast and names every problem.
- A corrected minimum IAM policy and README.

Follow decisions.md over the mocks where they differ. The API shapes, error texts, handoff text and startup output in product/ux/api.md, handoff.md, transcripts.md and startup.md are the starting point; decisions.md lists which parts of them are stale. Use the seed set in product/sample-data.md (product/ux/data/) so the service runs against months of realistic links, not an empty bucket. It must meet J1, J2, J3, J4, the expiry part of J5, and J8 in product/bar.md.

**Why:** This is the whole recipient job and the uploader's one-command handoff. Research found that the request's URL shape and acceptance command fail the recipient: wrong filename, key in the filename, errors saved as the artifact. A 1 GB download that cannot resume is a broken floor (users-alternatives pains 1–4; technical.md §1, §4, §5, §7). It ships something used end to end: Priya can send a release today and Marco can install it.

**Journeys:** J1, J2, J3, J4, J5, J8

## 2. 2. Control and see what was handed off: revoke, admin list, true download counts (medium)

Add the operator side of the product.
- Revoke a link with the admin key. It takes effect on the next request to the same instance and on every replica within 15 s. Revoking twice is harmless. The link keeps its history.
- The admin list shows active links by default, with id, name, size, uploaded, expires, completed downloads and note, and an 'all' view with state and revoke time.
- Completed downloads are counted exactly: once per transfer that reaches the last byte, including a resumed transfer, never lost on restart, never double-counted under concurrency.
- Expired and revoked links stay answerable as 410 for 90 days, then are cleaned up so neither the key store nor the bucket grows without bound.
It must meet J5 and J7 in product/bar.md against the seed set (806 links, 315 active, 3,735 completed downloads), and keep J1–J4 and J8 passing.

**Why:** Jobs 2 and 3 ('know it got there', 'take it back') are the reason Orkes runs this instead of presigned URLs. The requested metadata/tag counter races and cannot be updated in place (UA-4, SR-2). Revoke must answer 410, not 404 (request item 5).

**Journeys:** J5, J7

## 3. 3. One release, many recipients: more links over one upload (medium)

Let Priya create another link for a different customer over bytes already uploaded, in one admin request with no file bytes. The new link has its own key, expiry, note, revoke and download count, and returns the same 201 shape and handoff text as an upload. The stored bytes live as long as any link to them is active and are removed after the last one ends. Keys stay scoped to their own link. It must meet J6 in product/bar.md and keep J1–J5, J7 and J8 passing. The admin list must make clear which links share an upload.

**Why:** Persona walk: three customers meant three full 870 MB uploads (about 17 minutes from a 20 Mbit/s laptop, triple the storage), and a release goes to dozens of customers. Per-recipient revocable links over one file is the second half of THE BET. It is what Cloudsmith sells as entitlements, here without a platform.

**Journeys:** J6, J7
