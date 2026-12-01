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
