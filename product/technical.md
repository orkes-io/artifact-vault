# Artifact Vault: technical reality (charter `system-reality`)

Scope: what the promised experience demands of S3, SSM and the binary, and what it costs. Nothing is built, so nothing was run or timed. Every number below is an **estimate computed from AWS's published limits**, not a measurement. The limits are cited from AWS documentation URLs. I did not re-fetch them this session, so the build team should re-check the quota pages before relying on a number (prices are us-east-1 list prices as I know them). Anything marked *(verify)* is the least certain.

Scale used for cost: 30 releases/month x 500 MB, 20 downloads each, default 30-day TTL. That is 600 downloads and 300 GB of egress per month, roughly 15 GB stored at steady state, and about 30-40 live links. A stress case of 500 live links and 50 concurrent downloads is used for the limits.

## Summary of decisions

| # | Question | Decision |
|---|---|---|
| 1 | 100 MB in under 2 s | Achievable on the S3 side (parallel multipart, in-region). Bar item 1 is mis-specified: it only holds for a client on localhost or in-region. Respond only after both CompleteMultipartUpload and the SSM write succeed. |
| 2 | Where each fact lives | Immutable facts go in S3 user metadata at upload. One JSON record per link in SSM is the index and state (hash, expiry, revoked, name, size, sha256). Download events go in S3 as tiny ledger objects. Counting is "exact enough, never lost", not a hot counter. |
| 3 | Listing | List from SSM `GetParametersByPath` (no per-object calls) with a 30 s cache. About 2 s uncached at 500 links. |
| 4 | Streaming, Range, headers | Pass `Range` through to S3. Always send Content-Length. Send RFC 6266 Content-Disposition. Publish a service-computed SHA-256, never the S3 ETag. Also accept `/f/{id}/{filename}` so wget names the file right with no flags. |
| 5 | IDs, keys, hashing | 8-char base58 ID. 256-bit random key. SHA-256 hash (not bcrypt/argon2). Constant-time compare. |
| 6 | Expired bytes | Sweeper deletes bytes 7 days after expiry/revocation. Lifecycle rules are only a backstop (age 380 d, abort incomplete multipart after 1 d). |
| 7 | Secrets hygiene | Never log the query string. Mark key headers sensitive. ALB access logs record the full URL, so `?api_key=` leaks there and cannot be redacted. Compare ADMIN_KEY in constant time and enforce a minimum length. |
| 8 | IAM | The README policy is incomplete and has a bug. Corrected policy below. |

## 1. "100 MB in under 2 s"

**Evidence.**
- Multipart upload limits: part size 5 MiB-5 GiB (last part may be smaller), at most 10,000 parts, 5 TiB per object. A single PutObject is capped at 5 GiB. https://docs.aws.amazon.com/AmazonS3/latest/userguide/qfacts.html
- S3 guidance: one connection to S3 delivers roughly 85-90 MB/s, and you scale by parallel requests (also for byte-range GETs). https://docs.aws.amazon.com/AmazonS3/latest/userguide/optimizing-performance-guidelines.html
- 100 MB in 2 s is 50 MB/s, or 400 Mbit/s, sustained from the client's first byte to the HTTP response.

**Analysis.**
- Service to S3, in-region: 8 MiB parts, 4 in flight, gives well over 100 MB/s. The S3 side alone is about 1 s for 100 MB. SHA-256 on the stream costs about 0.1-0.3 s per 100 MB and can overlap with the part uploads.
- Client to service: the bar silently assumes localhost or a same-VPC client. A release engineer on office Wi-Fi or a home uplink (typically 20-200 Mbit/s up) needs 4-40 s for 100 MB however fast the service is. The same holds for a CI runner outside the region.
- Conclusion: the bar is achievable only as "client in the same region (or localhost) -> service -> S3". As written it reads as a product promise it cannot keep. Restate it as: with a same-region client, a 100 MB upload returns the link within 2 s, and the service's ingest throughput is at least 50 MB/s. A user on a slow uplink should be told the upload takes as long as the uplink does.

**What to wait for before returning the link.** All of these, in order:
1. CompleteMultipartUpload succeeded. S3 has been strongly read-after-write consistent since Dec 2020, so a GET right after is safe. https://aws.amazon.com/s3/consistency/
2. SSM PutParameter (without Overwrite, which also detects ID collisions) succeeded.
3. Only then return 201.

If step 2 fails, delete the object and return 503. The upload is retryable and nothing orphaned is left (the lifecycle backstop in section 6 covers a crash between the steps). Never return a link that cannot be downloaded: the recipient is an external customer.

**Design consequences.**
- Disable axum's default 2 MB body limit (`DefaultBodyLimit::disable()` and an explicit cap of about 5 GiB). Otherwise every real artifact fails with 413. This is the first thing a build team will hit.
- Memory per upload is part size x concurrency: 8 MiB x 4 = 32 MiB. Cap concurrent uploads (say 4) so memory is bounded. Files under 5 MiB use a single PutObject.
- Multipart streams in order, so `ttl` and `name` fields must come **before** `file` in the form. Return 400 with an explanation if they follow it. `curl -F ttl=7 -F file=@x` works, the reverse does not.
- Reverse proxies break big uploads silently: ingress-nginx defaults `proxy-body-size` to 1m and buffers request bodies; ALB idle timeout defaults to 60 s *(verify)*. Put this in the deployment notes.
- Set `AbortMultipartUpload` on any failure. Incomplete parts are billed until aborted.

**Cost.** Effort about 3-4 engineer-days (streamed multipart, concurrency cap, SHA-256 tee, cleanup on failure). AWS spend is about $0.01/month in requests (about 62 PUTs per 500 MB upload x 30).

## 2. Which store holds which fact

**Limits.**
- S3 user-defined metadata: 2 KB total, set only at write time. Changing it needs CopyObject, a server-side rewrite of the whole object. A single CopyObject is limited to 5 GB, and a 1 GB copy takes seconds to tens of seconds. https://docs.aws.amazon.com/AmazonS3/latest/userguide/UsingMetadata.html
- S3 object tags: at most 10 per object, key up to 128 chars, value up to 256 chars. They can be changed in place with PutObjectTagging, which does not rewrite bytes. `ListObjectsV2` returns neither metadata nor tags. HeadObject returns metadata and only a tag *count*. https://docs.aws.amazon.com/AmazonS3/latest/userguide/object-tagging.html
- SSM Standard parameters: 10,000 per region per account (the account cap is shared with everything else in that account), 4 KB value, 8 KB for Advanced. Advanced parameters cost $0.05 per parameter per month; Standard are free. Default throughput: GetParameter about 40 TPS, GetParametersByPath about 100 TPS with at most 10 results per page, PutParameter about 3 TPS. Higher throughput can be enabled for extra cost. https://docs.aws.amazon.com/general/latest/gr/ssm.html and https://docs.aws.amazon.com/systems-manager/latest/userguide/parameter-store-advanced-parameters.html
- SSM keeps 100 versions of a parameter's history, which is irrelevant at this scale.

**Decision.**

| Fact | Store | Why |
|---|---|---|
| name, size, uploaded_at, expires_at, key hash, sha256 | S3 user metadata, written once at upload | Immutable, under 2 KB, survives loss of SSM (disaster recovery and re-index). |
| The same fields plus `revoked_at` | One SSM String parameter per link at `{SSM_PREFIX}/{id}`, JSON of a few hundred bytes | The index and live state. Download needs one GetParameter and no S3 HEAD. Listing needs no per-object calls. Revocation rewrites a few hundred bytes, never the object. |
| Download events | One empty S3 object per *completed* download at `ledger/{id}/{unix_ts}-{rand}`, with IP and bytes in the key or metadata | Never lost on crash, exact across pods, no read-modify-write race, doubles as "did the customer actually pull it?" |

This stays within the request's choices (S3 for bytes, SSM for keys, no database, env-only config). It only moves *where within them* mutable state lives. Use a String parameter, not SecureString. The stored value is a hash, so no KMS is needed, and SecureString would add `kms:Decrypt`.

**Why not the README's tag-based count.** A download counter in a tag or metadata is read-modify-write with no atomicity. Two concurrent downloads lose an update. A crash between read and write loses one too. Metadata cannot be changed without CopyObject. SSM `PutParameter` is limited to about 3 TPS and has the same race. Per-pod in-memory counters flushed to SSM lose counts when a second replica exists or a pod dies.

**Is exact counting worth it?** The user value is one question, "has the customer downloaded it?", plus a rough count. "Approximately, never lost" is enough, and the ledger delivers it nearly for free: 600 PUTs/month is $0.003. Count a download when the response reaches the last byte of the object (a full 200, or a 206 that ends at the final byte). A flaky `wget -c` sequence then counts once, and an aborted attempt does not count. Add a lifecycle rule to expire `ledger/` at 400 days. The admin list gets counts via one `ListObjectsV2 prefix=ledger/{id}/` per link, run in parallel and cached (see 3).

**Tombstones.** `DELETE /files/{id}` rewrites the record with `revoked_at` and deletes nothing yet. Download order is: look up the record (404 if absent), check the key (401 if wrong), then check revoked or expired (410). This gives acceptance item 5 (410 after revoke) and only reveals link state to a key holder. Keep tombstones 90 days after expiry/revocation, then purge. At about 30 links/month that adds only about 100 parameters, well below the 10,000 cap. Warn the operators that the cap is account-wide. If the account is shared and near the cap, use a dedicated account or Advanced tier ($0.05/parameter/month = about $2 for 40).

**What breaks at 500 links and 50 concurrent downloads.**
- 500 parameters is 5% of the cap, so storage is fine.
- 50 downloads starting in the same second is 50 GetParameter calls, which exceeds 40 TPS. The SDK retries with backoff and adds latency rather than failing. A 15 s in-memory cache of each record, keyed by ID, brings steady load to about 500/15 = 33 TPS in the worst case and about 0 in normal use. DELETE invalidates the local entry immediately. With several replicas, revocation takes at most 15 s to propagate. Document that and keep it fixed.
- At the stated scale (600 downloads/month) no cache is needed at all. The cache is for the "customer fleet pulls after the email" burst.
- Resumes (`wget -c`) are separate requests, so the cache also absorbs retry storms.

**Cost.** About 4-5 engineer-days (record schema, tombstones, cache, ledger). AWS spend is about $0.01/month in requests, with Standard parameters free.

## 3. Listing `GET /files` with no database

- **From S3 only:** `ListObjectsV2` returns 1,000 keys per call, with no tags and no metadata. Each link then needs a HeadObject (about 5,500 GET/HEAD per second per prefix is allowed). 500 HEADs at concurrency 32 and about 20-30 ms each is about 0.5 s. Counts need 500 more LISTs (ledger). Cost is under $0.01 per call, which is negligible. https://docs.aws.amazon.com/AmazonS3/latest/userguide/optimizing-performance.html
- **From SSM (decision):** `GetParametersByPath` returns at most 10 per page and pages are token-chained, so they cannot run in parallel. 500 links is 50 sequential calls, about 1.5-2.5 s at 30-50 ms each. It is within the 100 TPS default.
- Both are fine at 500 links. SSM gives everything except counts in one pass, and the ledger counts parallelize. Cache the whole listing for 30 s, with `?refresh=1` for the operator. At 30-40 live links, which is the realistic scale, the listing takes under 0.3 s uncached.
- The listing returns only active links by default (as the request asks). Add `?all=1` for revoked and expired ones, because "what did I revoke?" is a real admin question.
- **Cost.** About 1-2 engineer-days. About $0.001 per listing.

## 4. Streaming, Range, headers, checksum

- **Constant memory:** stream the S3 `ByteStream` into the response body (`Body::from_stream`). hyper backpressure keeps per-download memory to roughly 64-256 KB. 50 concurrent 1 GB downloads is about 12 MB of buffers, not 50 GB. Cap concurrent downloads (say 64) with a semaphore, answering 503 + `Retry-After` beyond it. Otherwise the instance NIC is what saturates.
- **SDK trap:** aws-sdk-rust enables stalled-stream protection by default, which can abort a body that is polled slowly. Slow recipient networks are the norm here, so configure it for download bodies *(verify the current default)*. https://docs.rs/aws-smithy-runtime-api/latest/aws_smithy_runtime_api/client/stalled_stream_protection/
- **Range / 206:** S3 GetObject supports `Range`. Pass `Range` and `If-Range` through, return 206 with `Content-Range` (and 416 when unsatisfiable), and send `Accept-Ranges: bytes` on every 200. `wget -c` and `curl -C -` rely on this. https://docs.aws.amazon.com/AmazonS3/latest/API/API_GetObject.html Objects are immutable, so resuming is always safe. A 1 GB download that cannot resume is a broken floor for the recipient (brief assumption (a) is confirmed as v1).
- **Content-Length:** always set it from S3's ContentLength. A mid-stream S3 failure after headers are sent then shows as a short read the client can resume, not as silent truncation.
- **Content-Disposition:** `attachment; filename="<ascii fallback>"; filename*=UTF-8''<pct-encoded>` (RFC 6266 / RFC 8187). Strip quotes, CR/LF, `/`, `\` and control characters from the stored name to prevent header injection.
- **wget/curl naming:** wget ignores Content-Disposition unless `--content-disposition`, and curl needs `-OJ`. Without them the file is named `xK3mQ`. With the query form it is named `xK3mQ?api_key=ak_...`, which writes the secret into a filename and onto the terminal. Fix at low cost: accept an optional trailing segment `/f/{id}/{filename}` that is ignored for lookup. Then plain `wget --header "X-Api-Key: ..." URL` saves the right name. Put that URL in the handoff text.
- **Checksum:** the S3 ETag of a multipart object is not an MD5 (`md5-of-md5s-N`), so do not publish it. Compute SHA-256 on the upload stream, store it in the record and return it as `sha256` in the upload response and in the handoff text (`sha256sum -c`). Also send it as a response header on downloads. Acceptance item 2 ("same bytes") then becomes a checkable SHA-256 equality.
- **HEAD:** support `HEAD /f/{id}` with the same auth, so `wget --spider` and `curl -I` can show the size without downloading.
- **Cost.** About 3-4 engineer-days (Range handling is the long part). No AWS spend.

## 5. ID length, API key entropy, hashing

- **ID:** the example `xK3mQ` is 5 base62 characters (916 million values, about 2^30). Birthday collisions reach 50% at about 30,000 IDs and about 0.05% at 1,000. That is tolerable, but an 8-character base58 ID (about 2^47, with no 0/O/I/l confusion in an email) costs the user nothing and puts collisions beyond any realistic count. Create it with PutParameter *without* Overwrite so a collision is detected and retried, never overwritten. The ID is **not a secret**: the key is.
- **Key:** 32 bytes from the OS CSPRNG (256 bits), encoded as `ak_` + base64url (43 chars). Guessing is infeasible, so rate limiting is not needed for the download path. Plaintext is returned once and never stored (brief assumption (d) is confirmed).
- **Hash:** SHA-256 of the key. A slow password hash (bcrypt/argon2) buys nothing against a 256-bit random secret and would cost tens of milliseconds per download request plus a CPU-exhaustion vector. Compare digests with a constant-time compare (the `subtle` crate): it costs a line and removes any timing argument. Keys are scoped to one ID because the hash lives in that ID's record.
- **Cost.** About 0.5-1 engineer-day. No AWS spend.

## 6. Expired objects and the lifecycle rule

- Expiry is enforced **at read time** by comparing `expires_at` to the clock, so a link returns 410 the second it expires. It does not depend on any deletion job.
- S3 lifecycle rules work on object age (or tag match), not per-object dates, so they cannot implement per-file TTLs. Use them as a backstop only: expire everything under the prefix at 380 days (max TTL 365 + 15), expire `ledger/` at 400 days, and set `AbortIncompleteMultipartUpload` at 1 day. https://docs.aws.amazon.com/AmazonS3/latest/userguide/object-lifecycle-mgmt.html
- The actual deletion is a background sweeper in the binary, hourly: delete the bytes 7 days after `expires_at` or `revoked_at`. The grace period lets an operator recover from an accidental revoke (re-issue by re-uploading from the retained bytes) and costs about $0.10/month at 15 GB. It is fixed, not a setting.
- Revocation stops **new** requests immediately (at most 15 s with several replicas). A download already streaming finishes. Say so in the API docs.
- **Cost.** About 1-2 engineer-days. Storage is about 15 GB steady-state, plus about 4 GB for the grace period, which is about $0.45/month at $0.023/GB-month.

## 7. Secrets hygiene

- **Never log the query string.** Log the path only (the tracing layer must not print the full URI), and mark `X-Api-Key` and `X-Admin-Key` as sensitive on the header values so debug output prints `Sensitive`.
- **The `?api_key=` form leaks outside the binary.** ALB access logs record the full request URL including the query string, and the operator cannot redact them. Proxies, browser history, shell history and CI logs (wget echoes the URL) do the same. Keep the form because the request wants it, but the docs, the handoff text and the response must default to the header form and say "query form is for browsers and tools that cannot set headers".
- **ADMIN_KEY:** operator-chosen, so entropy may be low. Hash both sides with SHA-256 and constant-time compare. Refuse to start when it is shorter than 16 characters, with a message saying how to generate one (`openssl rand -hex 24`). The README's examples `changeme` and `devkey` should be replaced.
- **Admin brute force:** a small per-IP throttle on failed admin auth is optional, cheap and worth about 0.5 days. Skip it only if the service is not internet-facing.
- **Cost.** About 1 engineer-day. No AWS spend.

## 8. The IAM policy in the README

Problems with the README's policy:
- `s3:ListBucket` on the **bucket** ARN is missing. It is needed by the sweeper and the ledger counts. Without it S3 answers 403 instead of 404 for a missing key, which breaks the 404 case. https://docs.aws.amazon.com/AmazonS3/latest/API/API_GetObject.html
- `s3:AbortMultipartUpload` is missing (`s3:PutObject` covers Create, UploadPart and Complete). `s3:ListMultipartUploadParts` is optional.
- `ssm:GetParametersByPath` is missing, and listing needs it.
- The SSM resource template breaks when `SSM_PREFIX` starts with `/`, which the README's own example does. The ARN is `arn:aws:ssm:REGION:ACCOUNT:parameter/artifact-vault/prod/*`, so `parameter/YOUR_SSM_PREFIX/*` with a leading slash gives `parameter//artifact-vault/...`, which matches nothing. https://docs.aws.amazon.com/systems-manager/latest/userguide/sysman-paramstore-access.html
- Tagging actions are not needed under this design. Remove them to keep the policy minimal.

Corrected minimum:
```json
{"Version":"2012-10-17","Statement":[
 {"Effect":"Allow","Action":["s3:PutObject","s3:GetObject","s3:DeleteObject","s3:AbortMultipartUpload"],
  "Resource":"arn:aws:s3:::BUCKET/PREFIX/*"},
 {"Effect":"Allow","Action":"s3:ListBucket","Resource":"arn:aws:s3:::BUCKET",
  "Condition":{"StringLike":{"s3:prefix":["PREFIX/*"]}}},
 {"Effect":"Allow","Action":["ssm:PutParameter","ssm:GetParameter","ssm:DeleteParameter","ssm:GetParametersByPath"],
  "Resource":["arn:aws:ssm:REGION:ACCOUNT:parameter/SSM_PREFIX","arn:aws:ssm:REGION:ACCOUNT:parameter/SSM_PREFIX/*"]}]}
```
(Write `SSM_PREFIX` without a leading slash in the ARN.) *(verify the GetParametersByPath resource form.)*

Deployment notes that belong with it: enable Block Public Access on the bucket (default SSE-S3 encryption is already on for new objects). On EKS use IRSA or Pod Identity. On plain EC2 with containers, IMDSv2 needs hop limit 2. Add a free S3 **gateway VPC endpoint**: without it S3 traffic from a private subnet goes through NAT at $0.045/GB.

## Cost at the stated scale (per month, us-east-1 list prices)

| Item | Basis | $/month |
|---|---|---|
| Internet egress | 300 GB, first 100 GB free, then $0.09/GB | about 18 |
| S3 storage | about 19 GB (steady state + grace) x $0.023 | about 0.45 |
| S3 requests | about 1,900 PUT + about 2,500 GET + ledger | under 0.05 |
| SSM | Standard parameters, standard throughput | 0 |
| NAT, if no S3 gateway endpoint | about 315 GB x $0.045 | about 14 (avoidable: endpoint is free) |
| Compute | one small instance (t4g.small) | about 12 |
| Load balancer, if used | ALB base | about 16 |

Egress dominates. Streaming through the service does not change it (S3 to the VM in the same region is free), but it means the instance NIC and the data-transfer line are the real capacity and cost. Total AWS usage is about $19/month plus about $12 compute. Build effort for everything above is roughly 15-20 engineer-days.

## Acceptance-bar items unachievable or mis-specified as written

1. **Item 1 (100 MB in under 2 s): mis-specified.** It holds only for a localhost or same-region client. State that condition, and add a checkable proxy: ingest throughput of at least 50 MB/s measured with a same-region client.
2. **Item 3 (410 after TTL expiry): untestable as specified.** The request gives TTL in days (minimum effectively 1 day), so no automated check can wait for expiry. Accept `ttl` as days by default but also `90s`/`12h` style durations with a 60 s minimum. That also serves "link valid for one hour". Cost is about 0.5 days.
3. **Item 5 (410 after DELETE): needs the tombstone design.** The README says DELETE "removes the SSM key". If the record is really deleted, the service cannot tell revoked (410) from unknown (404). Keep a tombstone as in section 2.
4. **Item 6 (starts with four env vars): incomplete.** Outside EC2/EKS the AWS SDK also needs a credential source (profile or keys), and the README adds `PORT` and `BASE_URL`. If `BASE_URL` is unset, build handoff URLs from `X-Forwarded-Proto`/`Host`, otherwise links point at `localhost:8080` behind an ALB. Add startup checks (HeadBucket, one SSM read) that fail fast with a clear message, and an unauthenticated `/healthz` for probes that makes no AWS call.
5. **Item 2 (same bytes): unchecked as written.** Make it a SHA-256 equality with the `sha256` in the upload response.
6. **The example `xK3mQ` (5 characters)** is an illustration. Do not freeze the ID length at 5.
