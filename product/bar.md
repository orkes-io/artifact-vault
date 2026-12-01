# The bar

The journeys that decide whether this product is good. Each is a persona doing a real job,
with a threshold a program can check against the product.

## Priya uploads a 1 GB release and gets everything she needs to hand it off (`J1`)

**Persona:** Priya, Orkes release engineer, uploading from CI or a laptop

**Threshold:** One request returns 201 with id, url ending in /f/{id}/{original filename}, api_key, size equal to the file's byte count, sha256 equal to the file's SHA-256, expires within ±60 s of upload time + TTL, the note exactly as sent (including a semicolon), and handoff text containing a download command, a verify command and a key-out-of-history form. A download started immediately after the 201 succeeds. Without the admin key: 401, and no bytes are stored. TTL 0, 59s, 366 and 'abc' each get 400 before any file bytes are stored, with a body naming the allowed range. Same-region client: 100 MB end-to-end ≤ 2 s, 1 GB end-to-end ≤ 25 s. At any client speed, last request byte to 201 ≤ 2 s at 100 MB and ≤ 3 s at 1 GB. Peak service memory ≤ 128 MiB during one 1 GB upload. A failed upload leaves no link in the admin list.

1) Sends one upload request with the admin key, the file, a 30-day TTL and a note naming the customer. 2) Copies the response's handoff text into the customer ticket.

## Marco downloads with the pasted command and gets the exact file under its real name (`J2`)

**Persona:** Marco, platform engineer at Helios Bank, on a locked-down Linux host with stock wget and curl

**Threshold:** The file on disk has exactly the original filename (also with plain wget and plain curl -O pointed at the url) and its SHA-256 equals the upload's sha256. The verify line reports OK. The response carries Content-Length equal to size, Accept-Ranges: bytes, and the SHA-256 in a header. A UTF-8 filename arrives intact, and a filename with quotes or a semicolon causes no header injection. No file on disk has the key in its name. The same download works with the key as the HTTP Basic password. The link's completed-download count rises by exactly 1. Time to first byte p95 ≤ 500 ms cold. Same-region throughput ≥ 80 MB/s. Peak service memory ≤ 128 MiB with 20 concurrent 1 GB downloads.

1) Runs the download command from the handoff text exactly as pasted. 2) Runs the verify line.

## Marco's 1 GB download drops at 70% and he resumes it (`J3`)

**Persona:** Marco, platform engineer at Helios Bank

**Threshold:** The resumed request gets 206 with a Content-Range starting at the partial size. Total bytes sent across both attempts ≤ file size + 1 MiB. The final SHA-256 equals the upload's sha256. The completed-download count rises by exactly 1 for the whole sequence. An attempt abandoned and never resumed adds 0. A range past the end gets 416. Resumed time to first byte p95 ≤ 500 ms.

1) The download is cut off after 700 MB. 2) He re-runs the same command with the tool's resume option.

## Marco uses a wrong key, no key, or a mistyped link and is told what to do (`J4`)

**Persona:** Marco, platform engineer at Helios Bank

**Threshold:** Wrong and missing key each get 401 with 0 file bytes, a WWW-Authenticate challenge, a text/plain body of one sentence ≤ 200 characters saying what was wrong and what to do, and a reason phrase carrying the same meaning. The two bodies differ, and neither contains the key sent. An unknown ID gets 404 with a one-sentence body. Another link's key never returns that link's bytes. When the key store is throttled or unavailable, the answer is 503 with Retry-After, never 401. The handoff command exits non-zero in every case and writes no error text into the output file. Key-check time p95 differs by ≤ 5 ms between 0 and 42 matching characters. 401 and 404 p95 ≤ 300 ms. 200 unknown-ID requests in 10 s cause 0 errors on a concurrent valid download.

1) Requests his link with the key truncated by one character. 2) Requests it with no key. 3) Requests an ID that was never issued, once with another link's valid key.

## A link that expired or was revoked says so (`J5`)

**Persona:** Marco (downloading) and Sam, SRE (revoking)

**Threshold:** All three get 410 with 0 file bytes and a text/plain body ≤ 200 characters. The expired body states the expiry time in ISO-8601. The revoked body says the sender revoked it. Both say to ask the sender for a new link. A live link answers 410 within 60 s of its expiry. The very next request after a revoke, on the same instance, gets 410. Every other replica does within 15 s. A wrong key on an expired or revoked link gets 401, not 410. Revoking twice returns the same 2xx. Revoking an unknown ID gets 404. The revoked link still appears in the 'all' list with its revoke time and its count. 410 p95 ≤ 300 ms.

1) Priya uploads with a 60s TTL; Marco downloads after 61 s. 2) Marco requests a seeded past-expiry link. 3) Sam revokes a live link with the admin key and Marco requests it again.

## Priya hands the same release to a second customer without uploading it again (`J6`)

**Persona:** Priya, Orkes release engineer

**Threshold:** One request, with the admin key and no file bytes, returns the same 201 shape as an upload: a new id, a new api_key, the same size and sha256, its own expires and note, and handoff text. It completes in ≤ 3 s. Each link's key works only on its own link. Revoking one link leaves the other downloading byte-identical content. The stored bytes stay as long as any link to them is active, and are gone within 48 h after the last link expires or is revoked.

1) Takes an existing upload's id. 2) Asks for a new link for another customer with its own TTL and note. 3) Revokes the first customer's link.

## Sam lists 300+ active links and sees true download counts (`J7`)

**Persona:** Sam, SRE who runs the service

**Threshold:** The default list contains exactly the 315 active links. Each row has id, name, size, uploaded, expires, downloads and note. Every count equals the seed's completed downloads for that link: exact on all 806. The 'all' view returns 806 rows, each with state (active, expired or revoked) and revoke time. After 50 concurrent completed downloads of one link, its count rises by exactly 50. After a kill and restart, every count is unchanged. Uncached list ≤ 3 s, cached p95 ≤ 300 ms, and a completed download shows in the count within 30 s. No key appears in any row.

1) Requests the admin list against the seed set (806 links over 6 months, 315 active). 2) Requests it again. 3) Requests the 'all' view.

## Sam starts the service with only the four required settings (`J8`)

**Persona:** Sam, SRE who deploys the binary on EC2 or in a pod

**Threshold:** With all four set, the health endpoint answers 200 within 5 s and J1–J7 pass with no other setting. The health endpoint needs no key and makes no AWS call. With variables missing, the process exits non-zero within 2 s and names every missing variable in one run. An ADMIN_KEY under 16 characters is refused with how to generate one. An unreachable or forbidden bucket or prefix makes the process exit non-zero within 10 s, naming the resource and the AWS error code. It never starts and then fails on the first request. Across all journeys, nothing the service writes to its output contains any upload key, the admin key, or a 12-character prefix of either, including keys sent as ?api_key=. The key store and object metadata hold 0 plaintext keys.

1) Starts the binary with AWS_REGION, S3_BUCKET, SSM_PREFIX and ADMIN_KEY set, no flags, no config file. 2) Starts it with two of the four missing. 3) Starts it with a bucket that does not exist or is forbidden.
