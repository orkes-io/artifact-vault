# Artifact Vault v1: the HTTP contract

Charter `api-contract`. Built on `product/research/users-alternatives/research.md` (cited as **R**) and `product/technical.md` (cited as **T**). Choices are made here, not offered. Anything beyond the request names the evidence that earns it. The design notes and the conflict log are in `product/research/api-contract/notes.md`.

Sample data used everywhere: today is 2026-12-01. Service at `https://artifacts.orkes.io`. The release is `orkes-conductor-5.6.3.zip`, 963,117,056 bytes (918.5 MiB).

## Quick start (README-first)

```
# operator: start it (EC2/EKS role supplies AWS credentials)
AWS_REGION=us-east-1 S3_BUCKET=orkes-artifacts SSM_PREFIX=/artifact-vault/prod \
ADMIN_KEY=$(openssl rand -hex 24) ./artifact-vault

# release engineer: upload, then paste the handoff text into the ticket
curl -fsS -H @admin.hdr -F ttl=30 -F file=@orkes-conductor-5.6.3.zip \
  https://artifacts.orkes.io/files | jq -r .handoff

# customer: download (resumes if re-run), then verify
curl -fL -C - -O -H "X-Api-Key: ak_…" https://artifacts.orkes.io/f/7Hq2mXwK/orkes-conductor-5.6.3.zip
echo "3f9a…c7e1  orkes-conductor-5.6.3.zip" | sha256sum -c -
```
(`admin.hdr` holds one line, `X-Admin-Key: …`. See `handoff.md` for keeping keys out of history.)

## Endpoints (the whole surface)

| Method and path | Who | Auth | Purpose |
|---|---|---|---|
| `POST /files` | uploader | `X-Admin-Key` | Upload a file; get link, key, checksum, handoff text |
| `GET /f/{id}` and `GET /f/{id}/{filename}` | recipient | API key | Download (streamed, resumable) |
| `HEAD /f/{id}` and `HEAD /f/{id}/{filename}` | recipient | API key | Size, name and checksum without the body |
| `GET /files` | uploader | `X-Admin-Key` | List links with status and download counts |
| `DELETE /files/{id}` | uploader | `X-Admin-Key` | Revoke a link (410 from the next request) |
| `GET /healthz` | probes | none | Liveness; makes no AWS call |

Nothing else. No `GET /files/{id}`, no key rotation, no PATCH to extend expiry (re-upload instead), no web pages.

**Decision D1, upload needs the admin key.** The request's acceptance item 1 shows `curl -F file=@artifact.zip …/files` with no key. An unauthenticated `POST /files` on an internet-facing host makes `artifacts.orkes.io` a free, anonymous file host under Orkes' name, paid from Orkes' egress (T cost table: egress dominates at $0.09/GB). The request protects the *list* with the admin key; creating a public link is the more dangerous act. So `POST /files` requires `X-Admin-Key`, and acceptance item 1 is read as the same command plus `-H "X-Admin-Key: …"`. This is a conflict with the request and is posted to the board for the lead. If the lead overrules it, delete the `401` rows from the upload section and nothing else changes.

## Conventions

- **IDs:** 8 characters of base58 (no `0 O I l`), e.g. `7Hq2mXwK` (T §5). Not a secret.
- **API key:** `ak_` plus 43 base64url characters (256 random bits), e.g. `ak_Zq3vR8mT1xKp0LwN5yHs7dJc2bFg9uEa4oVi6tYkQe0`. Shown once, in the upload response. Stored only as a SHA-256 hash (T §5).
- **Times:** ISO-8601 UTC with `Z`, second precision: `2026-12-31T14:03:27Z`. Human text writes `2026-12-31 14:03 UTC`.
- **Sizes:** `size` is an integer in bytes. `size_human` uses binary units with one decimal: `918.5 MiB`, `4.2 KiB`, `1.0 GiB`.
- **Checksum:** `sha256` is 64 lowercase hex characters, computed by the service while the upload streams in. It is the format `sha256sum` prints. The S3 ETag is never published (T §4: multipart ETags are not MD5s).
- **JSON** responses: `Content-Type: application/json`. Field names are `snake_case`. No nulls for absent things: the field is omitted.
- **Every response** carries `X-Request-Id: req_<26 chars>`. Error bodies repeat it, for support tickets.
- **Secrets in logs:** the service logs the path only, never the query string. `X-Api-Key`, `X-Admin-Key` and `Authorization` are never logged (T §7).

## Errors

Two shapes, one per audience, the same codes in both.

**Admin routes (`/files…`)** answer JSON, because uploaders script them with `jq`:
```json
{"error":{"code":"ttl_out_of_range","message":"ttl must be between 60s and 365d; got 366 (days).","next":"Send a ttl from 1 to 365 days, e.g. -F ttl=30.","request_id":"req_01JEC4N8W2Q7T5ZK3M9XGV6B1D"}}
```

**Download routes (`/f/…`)** answer `text/plain; charset=utf-8`, three short lines, because the recipient reads them in a terminal, not a parser (R §6.5):
```
This link expired on 2026-12-31 14:03 UTC.
Next step: ask the person who sent you this link for a new one.
(code link_expired, request req_01JEC4P3D8F1H6KQ2R7VTW9Y0A)
```

Both shapes also send the code as a header, `X-Error-Code: link_expired`, so a script can branch without parsing the body.

**The HTTP/1.1 reason phrase carries the first sentence.** `wget` throws the error body away and prints only `ERROR 410: <reason phrase>` (R pain 3). The service sends `HTTP/1.1 410 Link expired 2026-12-31 14:03 UTC` so wget shows a useful line. (HTTP/2 has no reason phrase; curl over HTTP/2 shows only the number. The handoff text carries a status legend for that case; see `handoff.md`.)

### Error codes (complete list)

| Status | `code` | Route | `message` (template) | `next` |
|---|---|---|---|---|
| 400 | `multipart_required` | POST /files | The request body must be multipart/form-data with a `file` field. | Use `curl -F file=@<path> …`. |
| 400 | `file_missing` | POST /files | No `file` field in the form. | Add `-F file=@<path>`; the `@` is required. |
| 400 | `file_empty` | POST /files | The file `<name>` is 0 bytes. | Check the path; an empty artifact is almost always a build mistake. |
| 400 | `field_after_file` | POST /files | The `<field>` field came after `file`; it must come first. | Put `-F ttl=…` and `-F name=…` before `-F file=@…`. |
| 400 | `ttl_invalid` | POST /files | ttl `<value>` is not a number of days or a duration. | Use days (`30`) or a duration (`12h`, `90m`, `7d`). |
| 400 | `ttl_out_of_range` | POST /files | ttl must be between 60s and 365d; got `<value>`. | Send a ttl from 1 to 365 days, e.g. `-F ttl=30`. |
| 400 | `name_invalid` | POST /files | name `<value>` is not usable as a filename (`<reason>`). | Use 1–200 bytes, no `/`, `\` or control characters. |
| 401 | `admin_key_missing` | /files… | This endpoint needs the admin key. | Send it in the `X-Admin-Key` header. |
| 401 | `admin_key_invalid` | /files… | The admin key is not correct. | Check the key the service was started with (`ADMIN_KEY`). |
| 401 | `key_missing` | /f/… | This link needs its API key. | Send it as `-H "X-Api-Key: ak_…"` (see the message you were sent). |
| 401 | `key_invalid` | /f/… | The API key does not match this link. | Check you copied the whole key (it starts with `ak_` and is 46 characters). |
| 404 | `link_not_found` | /f/…, DELETE | No link `<id>` exists. Links are removed 90 days after they expire or are revoked. | Check the URL, or ask the sender for a new link. |
| 404 | `not_found` | any other path | Nothing at `<path>`. | Downloads live under `/f/<id>`. |
| 405 | `method_not_allowed` | any | `<method>` is not supported on `<path>`. | Allowed: `<list>` (also in the `Allow` header). |
| 410 | `link_expired` | /f/… | This link expired on `<date> <time> UTC`. | Ask the person who sent you this link for a new one. |
| 410 | `link_revoked` | /f/… | This link was revoked by its sender on `<date> <time> UTC`. | Ask the person who sent you this link for a new one. |
| 413 | `file_too_large` | POST /files | The file is larger than the 5 GiB limit. | Split the artifact, or ask the operator. |
| 416 | `range_not_satisfiable` | GET /f/… | The requested range starts beyond the file's 963117056 bytes. | Delete the partial file and download again. |
| 503 | `busy` | /f/… | Too many downloads are running right now. | Retry in `<n>` seconds (`Retry-After`); `wget -c` and `curl -C -` resume. |
| 503 | `storage_unavailable` | any | The storage service did not answer; nothing was changed. | Retry in `<n>` seconds (`Retry-After`). |
| 500 | `internal` | any | Something went wrong on our side. | Retry; if it repeats, send the request id to your Orkes contact. |

Rules the codes encode:
- **Order of checks on `/f/{id}`:** look up the record (404), check the key (401), then check revoked and expiry (410), then serve. A wrong key on an expired link gets **401**, not 410: link state is revealed only to key holders (T §2).
- **AWS throttling is never a 401.** An SSM read that is throttled or fails becomes `503 storage_unavailable` with `Retry-After: 5` (R Y9). Telling a customer their key is wrong when SSM is slow is the worst failure this product can produce.
- **401 on `/f/…` carries `WWW-Authenticate: Basic realm="Artifact Vault", charset="UTF-8"`.** This makes `wget` and `curl --netrc` send the key from `~/.netrc`, and makes a browser ask for it (username ignored, key as password).

## POST /files: upload

```
POST /files
X-Admin-Key: <admin key>
Content-Type: multipart/form-data

fields, in this order:
  ttl   optional  days ("30") or duration ("12h", "90m", "3600s", "7d"). Default 30d.
  name  optional  display and download filename. Default: the uploaded file's own name.
  note  optional  who it is for, up to 200 characters, e.g. "Helios Bank prod, ticket SUP-4812".
                  Shown only in GET /files and DELETE answers, never to the recipient.
  file  required  the bytes. Max 5 GiB.
```
`note` is not in the request. It is earned by the `bar-journeys` seed: the same artifact goes to dozens of customers, so without it the admin list has rows identical but for a random id, and the uploader cannot tell which link to revoke. Too long a note gets `400 note_invalid` ("note is longer than 200 characters"; next: "shorten it").

**TTL rules.** A bare integer means days. Suffixes `s`, `m`, `h`, `d` are accepted (one unit, no spaces). The minimum is 60 s and the maximum is 365 d. Shorter durations exist so the expiry journey can be checked by a program in minutes, and they serve "valid for one hour" handoffs (T acceptance note 2).

| Input | Result |
|---|---|
| (absent) or empty | 30 days |
| `30`, `30d` | 30 days |
| `1` | 1 day |
| `365` | 365 days |
| `12h`, `90m`, `60s` | that duration |
| `0` | 400 `ttl_out_of_range`: "ttl must be between 60s and 365d; got 0 (days)." |
| `366` | 400 `ttl_out_of_range`: "… got 366 (days)." |
| `59s` | 400 `ttl_out_of_range`: "… got 59s." |
| `abc` | 400 `ttl_invalid`: "ttl abc is not a number of days or a duration." |
| `-3`, `1.5`, `30 d`, `2w` | 400 `ttl_invalid` |

**Name rules.** `name`, or the multipart filename, is kept as given (UTF-8, up to 200 bytes). It is rejected (`name_invalid`) if it is empty, contains `/`, `\`, a control character, or is `.` or `..`. Nothing is silently rewritten; the uploader sees exactly the name the customer will get.

**Why the field order matters.** The upload streams to S3 as it arrives, so `ttl` and `name` must be known before the bytes (T §1). `curl -F ttl=7 -F file=@x` works; `curl -F file=@x -F ttl=7` gets `400 field_after_file`, and nothing is stored.

**When it answers.** Only after the object is complete in S3 and the key record is written in SSM. If either fails, nothing is kept and the answer is `503 storage_unavailable`. A link is never returned that cannot be downloaded (T §1).

### 201 Created

```
HTTP/1.1 201 Created
Content-Type: application/json
Location: https://artifacts.orkes.io/f/7Hq2mXwK/orkes-conductor-5.6.3.zip
X-Request-Id: req_01JEC3ZJ5M2R8T4W6Y9B1D3F5H
```
```json
{
  "id": "7Hq2mXwK",
  "url": "https://artifacts.orkes.io/f/7Hq2mXwK/orkes-conductor-5.6.3.zip",
  "short_url": "https://artifacts.orkes.io/f/7Hq2mXwK",
  "api_key": "ak_Zq3vR8mT1xKp0LwN5yHs7dJc2bFg9uEa4oVi6tYkQe0",
  "name": "orkes-conductor-5.6.3.zip",
  "size": 963117056,
  "size_human": "918.5 MiB",
  "sha256": "3f9a1c2e7b4d58a06e1f92c4b7d3a815c60e2f9b4a7d1c384e5f06b2a9d4c7e1",
  "uploaded_at": "2026-12-01T14:03:27Z",
  "expires_at": "2026-12-31T14:03:27Z",
  "commands": {
    "curl": "curl -fL -C - -O -H \"X-Api-Key: ak_Zq3vR8mT1xKp0LwN5yHs7dJc2bFg9uEa4oVi6tYkQe0\" https://artifacts.orkes.io/f/7Hq2mXwK/orkes-conductor-5.6.3.zip",
    "wget": "wget -c --header \"X-Api-Key: ak_Zq3vR8mT1xKp0LwN5yHs7dJc2bFg9uEa4oVi6tYkQe0\" https://artifacts.orkes.io/f/7Hq2mXwK/orkes-conductor-5.6.3.zip",
    "verify": "echo \"3f9a1c2e7b4d58a06e1f92c4b7d3a815c60e2f9b4a7d1c384e5f06b2a9d4c7e1  orkes-conductor-5.6.3.zip\" | sha256sum -c -"
  },
  "handoff": "<the plain-text block in handoff.md, with \\n line breaks>",
  "warning": "This is the only time the API key is shown. Store it or send it now."
}
```

- `url` is the canonical link: the filename is the last path segment, so `curl -O`, `wget` and a browser all save the right name with no extra flags, and resume works (R pain 2, Y2). The request's `/f/{id}` shape is `short_url` and works identically. Acceptance item 1 is satisfied: `url` and `api_key` are present; extra fields are additive.
- The filename segment is percent-encoded per RFC 3986 (`my build.zip` → `my%20build.zip`). It is **ignored for lookup**: `/f/7Hq2mXwK/anything` serves the same file under its stored name.

## GET /f/{id} and GET /f/{id}/{filename}: download

The key may be sent in any of three ways, checked in this order. The first one present is used; if it is wrong, the answer is 401 (the others are not tried).
1. `X-Api-Key: ak_…` header. **The documented default.**
2. HTTP Basic auth, any username, key as password: `Authorization: Basic …`. This is what `~/.netrc`, `curl -u`, `wget --password` and a browser prompt send (R Y6). Earned by R pain 4: it keeps the key out of argv and history with stock tools.
3. `?api_key=ak_…` query parameter. Kept because the request asks for it. For tools that cannot set headers only; see `handoff.md` for when it is acceptable.

### 200 OK

```
GET /f/7Hq2mXwK/orkes-conductor-5.6.3.zip HTTP/1.1
Host: artifacts.orkes.io
X-Api-Key: ak_Zq3vR8mT1xKp0LwN5yHs7dJc2bFg9uEa4oVi6tYkQe0

HTTP/1.1 200 OK
Content-Type: application/octet-stream
Content-Length: 963117056
Content-Disposition: attachment; filename="orkes-conductor-5.6.3.zip"; filename*=UTF-8''orkes-conductor-5.6.3.zip
Accept-Ranges: bytes
ETag: "3f9a1c2e7b4d58a06e1f92c4b7d3a815c60e2f9b4a7d1c384e5f06b2a9d4c7e1"
Last-Modified: Tue, 01 Dec 2026 14:03:27 GMT
X-Checksum-Sha256: 3f9a1c2e7b4d58a06e1f92c4b7d3a815c60e2f9b4a7d1c384e5f06b2a9d4c7e1
X-Link-Expires: 2026-12-31T14:03:27Z
Cache-Control: private, no-store
X-Request-Id: req_01JEC4A6C9E2G5J8M1P4S7V0X3

<963117056 bytes, streamed>
```

What each header is for:
| Header | Why the downloader depends on it |
|---|---|
| `Content-Length` | Always sent. A dropped stream shows as a short read that `-c`/`-C -` can resume, never as a silently truncated file (T §4). |
| `Content-Disposition` | Correct name for `curl -OJ`, `wget --content-disposition` and browsers when the short URL is used. ASCII fallback plus RFC 8187 `filename*`; quotes and control characters stripped (T §4). |
| `Accept-Ranges: bytes` | Tells `wget -c` and `curl -C -` that resume will work. |
| `ETag` | Strong, equal to the SHA-256. Objects are immutable, so `If-Range` with it is always safe. |
| `Last-Modified` | Upload time. Used by `If-Range` from clients that send a date. |
| `X-Checksum-Sha256` | The value to verify against, same as `sha256` in the upload response. |
| `X-Link-Expires` | So a scripted downloader can warn before the link dies. |
| `Content-Type: application/octet-stream` | Always. A browser saves rather than renders; no type sniffing of customer files. |

### 206 Partial Content (resume)

```
GET /f/7Hq2mXwK/orkes-conductor-5.6.3.zip HTTP/1.1
X-Api-Key: ak_…
Range: bytes=734003200-

HTTP/1.1 206 Partial Content
Content-Length: 229113856
Content-Range: bytes 734003200-963117055/963117056
Accept-Ranges: bytes
ETag: "3f9a1c2e…c7e1"
(other headers as for 200)
```
- One range per request. A multi-range request (`bytes=0-1,5-9`) is answered `200` with the whole file, which RFC 9110 allows.
- `If-Range` that does not match the ETag (or date) gets a full `200`.
- A start beyond the end gets `416` with `Content-Range: bytes */963117056` and the `range_not_satisfiable` body.
- **The download count goes up only when the response reaches the file's last byte** (a full 200, or a 206 ending at byte `size-1`). Three interrupted `wget -c` attempts and one finishing attempt count once (T §2).
- **Revocation and expiry stop new requests,** including resumes. A stream already in flight finishes. With several replicas, a revoke takes effect everywhere within 15 s (T §2).

### HEAD

Same auth, same checks, same status codes and headers as GET, no body. `curl -I` and `wget --spider` show size, name and checksum without downloading.

## GET /files: list links (admin)

```
GET /files            active links only (the request's behaviour)
GET /files?all=1      also expired and revoked links still on record
X-Admin-Key: <admin key>
```
Newest upload first. Answer is a JSON array (empty array `[]` when there are none, never 404).

```json
[
  {
    "id": "7Hq2mXwK",
    "name": "orkes-conductor-5.6.3.zip",
    "note": "Helios Bank prod, ticket SUP-4812",
    "url": "https://artifacts.orkes.io/f/7Hq2mXwK/orkes-conductor-5.6.3.zip",
    "size": 963117056,
    "size_human": "918.5 MiB",
    "sha256": "3f9a1c2e7b4d58a06e1f92c4b7d3a815c60e2f9b4a7d1c384e5f06b2a9d4c7e1",
    "uploaded_at": "2026-12-01T14:03:27Z",
    "expires_at": "2026-12-31T14:03:27Z",
    "status": "active",
    "downloads": 3,
    "last_download_at": "2026-12-02T09:41:05Z"
  },
  {
    "id": "Rt9pZc4V",
    "name": "conductor-enterprise-5.6.2-hotfix1.jar",
    "url": "https://artifacts.orkes.io/f/Rt9pZc4V/conductor-enterprise-5.6.2-hotfix1.jar",
    "size": 187695104,
    "size_human": "179.0 MiB",
    "sha256": "a07c3e91d5b2f8460c1e7a93b5d2f80e64c9a1b73d5e8f2046b9c1d7e3a5f802",
    "uploaded_at": "2026-11-18T08:12:40Z",
    "expires_at": "2026-12-18T08:12:40Z",
    "status": "active",
    "downloads": 0
  }
]
```
With `?all=1`, entries can also have `"status": "expired"` or `"status": "revoked"` plus `"revoked_at"`. `downloads` counts completed downloads (above). `last_download_at` is omitted when there were none. The api key and its hash are never listed. The list may be up to 30 s old, except that the instance's own uploads and revokes appear immediately (T §3).

## DELETE /files/{id}: revoke (admin)

```
DELETE /files/7Hq2mXwK
X-Admin-Key: <admin key>

HTTP/1.1 200 OK
Content-Type: application/json
```
```json
{"id":"7Hq2mXwK","name":"orkes-conductor-5.6.3.zip","status":"revoked","revoked_at":"2026-12-03T10:15:02Z","downloads":3,"bytes_deleted_after":"2026-12-10T10:15:02Z"}
```
- From the next request, downloads answer `410 link_revoked` (acceptance item 5).
- **Idempotent.** Revoking again answers the same `200` with the original `revoked_at`. Revoking an expired link records the revocation and answers `200`.
- `bytes_deleted_after` is revoke time + 7 days: the bytes are kept that long so an accidental revoke can be recovered by the operator (T §6; principle 12). The link itself is never re-enabled: re-upload for a new link and key.
- Unknown id: `404 link_not_found` (JSON shape).

## GET /healthz

`200 OK`, `text/plain`, body `ok`. No auth, no AWS calls, never logged. For load balancer and Kubernetes probes.

## Limits a user can meet

| Limit | Value | What the user sees |
|---|---|---|
| File size | 5 GiB | 413 `file_too_large` |
| TTL | 60 s to 365 d | 400 `ttl_out_of_range` |
| Concurrent uploads per instance | 4 | the 5th waits (no error); memory stays bounded (T §1) |
| Concurrent downloads per instance | 64 | 503 `busy` with `Retry-After: 10` |
| Link record kept after expiry/revoke | 90 days | then 404 `link_not_found` instead of 410 |
| Bytes kept after expiry/revoke | 7 days | then gone for good |

## Said no to (v1)

`GET /files/{id}`; extending a link's expiry; more than one key per file; per-link download caps (R: weaker evidence); `Repr-Digest`/`Content-Digest` headers (`X-Checksum-Sha256` and ETag already carry it in the form `sha256sum` prints); a text/plain variant of the upload response (one format; `jq -r .handoff`); a JSON variant of download errors; `?refresh=1` on the list; rate limiting on download keys (256-bit keys, T §5).
