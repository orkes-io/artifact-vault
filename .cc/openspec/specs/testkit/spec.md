# testkit Specification

## Purpose

The test kit proves the Artifact Vault bar (J1, J2, J3, J4, the expiry and revoke part of J5, and J8) end to end, without an AWS account. It supplies in-memory stand-ins for S3 and SSM with fault injection and call counters, a loader for the six-month seed set, and integration tests that drive a real server process with real HTTP clients and, where the host has them, real curl and wget.

## Requirements

### Requirement: In-memory stores behave like S3 and SSM
The system SHALL provide an in-memory link store and object store that keep the overwrite, write-once, range and abort semantics of SSM and S3.

#### Scenario: testkit: store semantics
- **WHEN** a test creates a link twice with the same id, overwrites it, writes the same facts twice, reads a byte range, and aborts an upload
- **THEN** the second create answers AlreadyExists, the overwrite replaces the record, the second facts write answers AlreadyExists, the range returns exactly those bytes, and the aborted upload leaves no object

#### Scenario: testkit: fault injection and counters
- **WHEN** a test switches the link store to throttled, unavailable or slow, sets a one-shot fault on a single object-store method, and reads the call counters before and after requests
- **THEN** every link-store call fails or is delayed as set, the one-shot fault fails exactly one call of that method and no other, and the counters show exactly how many link-store calls, object-store calls, uploads begun, finished and aborted, and download records happened

### Requirement: Seed set loads with times shifted to now
The system SHALL load the 806 links and 3,735 completed downloads of the seed set, shifting every time by the distance between now and the seed's anchor.

#### Scenario: testkit: seed counts after the shift
- **WHEN** the seed is loaded on any day
- **THEN** it holds 806 links of which 315 are active, 427 expired and 64 revoked, 3,735 download records, and the six named edge cases EdgEZero, EdgE1GiB, EdgEquot, EdgEutf8, EdgEexp1 and EdgErev1

#### Scenario: testkit: every seeded hash is real
- **WHEN** the seed is loaded and each of the 806 stored objects is read back in full
- **THEN** every object's length equals its record's size and its SHA-256 equals its record's sha256, none of the seed file's fake sha256 values is stored, and the 1 GiB edge case is generated at its capped or full size and hashed the same way

#### Scenario: testkit: seeded link downloads
- **WHEN** a test downloads the live named edge cases and twenty other active seeded links with their seed keys
- **THEN** each body has the recorded size, its SHA-256 equals the stored sha256 and the X-Checksum-SHA256 header, and the stored record holds only the key's hash

### Requirement: Upload meets J1
The system SHALL verify that one upload request returns everything needed to hand the file off, and that bad requests store nothing.

#### Scenario: testkit: upload returns the full handoff
- **WHEN** a test uploads a file with the admin key, a 30-day TTL and a note containing a semicolon
- **THEN** it gets 201 with an id, a url ending in /f/{id}/{filename}, an api_key, the exact size, the SHA-256 of the file, expires within 60 seconds of upload time plus 30 days, the note unchanged, and handoff text with a download command, a verify command and a key-out-of-history form, and a download started at once succeeds

#### Scenario: testkit: refused uploads store nothing
- **WHEN** a test uploads without the admin key, or with ttl 0, 59s, 366 or abc and a large body
- **THEN** the answers are 401 and 400, each 400 body names the allowed range, and the counters show no upload begun and no link created

#### Scenario: testkit: failed upload leaves no link
- **WHEN** the client drops the connection halfway through an upload
- **THEN** the upload is aborted, no object and no link exist for it, and the server is still serving

#### Scenario: testkit: upload time and memory bounds
- **WHEN** a large file is uploaded while the server's resident memory is sampled
- **THEN** the time from the last request byte to the 201 stays within 2 seconds at 100 MB (3 seconds at 1 GB) and peak resident memory stays under 128 MiB

### Requirement: Download meets J2
The system SHALL verify that the pasted download command saves the exact file under its real name.

#### Scenario: testkit: pasted command saves the exact file
- **WHEN** a test runs the download command and verify line from the handoff text exactly as pasted, and also plain curl -O and wget on the url with the key as the Basic password
- **THEN** the file on disk has exactly the original filename, its SHA-256 equals the upload's sha256, the verify line prints OK, and no file name on disk contains the key

#### Scenario: testkit: response headers and awkward names
- **WHEN** a test downloads the seeded links with a UTF-8 name and with a name containing quotes and a semicolon
- **THEN** the response carries Content-Length equal to size, Accept-Ranges bytes and the SHA-256 header, the UTF-8 name arrives intact, and no extra header appears from the name

#### Scenario: testkit: completed download is counted once
- **WHEN** a test completes one full download of a link
- **THEN** the download records for that link rise by exactly 1 within 5 seconds

#### Scenario: testkit: concurrent downloads stay in memory bounds
- **WHEN** twenty large downloads run at once while the server's resident memory is sampled
- **THEN** all twenty finish with the right bytes and peak resident memory stays under 128 MiB

### Requirement: Resume meets J3
The system SHALL verify that an interrupted download resumes without re-sending the start and is counted once.

#### Scenario: testkit: interrupted download resumes
- **WHEN** a download is cut after 70% and re-run with curl -C - or a Range request from the partial size
- **THEN** the second answer is 206 with a Content-Range starting at the partial size, the bytes sent over both attempts total at most the file size plus 1 MiB, the final SHA-256 equals the upload's, and the download count rises by exactly 1

#### Scenario: testkit: abandoned and unsatisfiable ranges
- **WHEN** a download is abandoned and never resumed, and a range past the end is requested, including any range on the empty file
- **THEN** the abandoned attempt adds 0 to the count and the range answers 416

### Requirement: Wrong keys and unknown links meet J4
The system SHALL verify that a wrong key, a missing key and an unknown id are each told apart in plain words, and that a throttled key store is never reported as a wrong key.

#### Scenario: testkit: wrong and missing key
- **WHEN** a test requests a link with its key cut by one character and with no key
- **THEN** each answer is 401 with no file bytes, a WWW-Authenticate challenge, a one-sentence text/plain body of at most 200 characters, a reason phrase with the same meaning, the two bodies differ, and neither contains the key sent

#### Scenario: testkit: unknown id and another link's key
- **WHEN** a test requests an id never issued, and requests a link with another link's valid key
- **THEN** the unknown id gets 404 with a one-sentence body and the other link's key never returns the bytes

#### Scenario: testkit: throttled store is 503 not 401
- **WHEN** the link store is switched to throttled and then to unavailable and a valid download is requested
- **THEN** each answer is 503 with a Retry-After header and never 401, and after the fault is cleared the same request succeeds

#### Scenario: testkit: key check timing and isolation
- **WHEN** 300 requests each carry a key wrong at the first character and wrong at the last, and 200 unknown-id requests run in 10 seconds beside a valid download
- **THEN** the 95th percentile times differ by at most 5 ms, 401 and 404 answers stay under 300 ms at the 95th percentile, and the valid download has no error

### Requirement: Expiry and revoke meet J5
The system SHALL verify that an expired or revoked link answers 410 with a plain reason, and that a wrong key still gets 401.

#### Scenario: testkit: expired link answers 410
- **WHEN** a test uploads with ttl 60s, moves the test clock forward 61 seconds, and requests it, and also requests the seeded past-expiry link
- **THEN** both get 410 with no file bytes, a text/plain body of at most 200 characters stating the expiry time in ISO-8601 and telling the recipient to ask the sender for a new link

#### Scenario: testkit: revoke is immediate and idempotent
- **WHEN** a test revokes a live link with the admin key, requests it at once, revokes it again, and revokes an unknown id
- **THEN** the request gets 410 saying the sender revoked it, the second revoke returns the same 2xx, the unknown id gets 404, and the seeded revoked link also answers 410

#### Scenario: testkit: wrong key on a dead link
- **WHEN** a test requests an expired link and a revoked link with a wrong key
- **THEN** both answers are 401, not 410

### Requirement: Startup meets J8
The system SHALL verify that the real binary starts with four settings, refuses bad configuration at once, and never starts against an unreachable bucket.

#### Scenario: testkit: missing variables exit fast
- **WHEN** the binary is started with two of the four required variables missing
- **THEN** it exits non-zero within 2 seconds and its error output names both missing variables

#### Scenario: testkit: short admin key refused
- **WHEN** the binary is started with an ADMIN_KEY of fewer than 16 characters
- **THEN** it exits non-zero and says how to generate a longer key, without printing the key

#### Scenario: testkit: unreachable bucket exits
- **WHEN** the binary is started with a bucket on a closed endpoint
- **THEN** it exits non-zero within 10 seconds, names the bucket and an AWS error code, and never prints that it is listening

#### Scenario: testkit: health needs no key and no AWS call
- **WHEN** a test requests /health fifty times without a key right after the server starts
- **THEN** every answer is 200, the first comes within 5 seconds of the start, and no store call counter changes

### Requirement: No key leaks
The system SHALL verify that no upload key, admin key or 12-character prefix of either appears in service output or stored records.

#### Scenario: testkit: no key in output or stored records
- **WHEN** a sweep of uploads, downloads with all three key forms including ?api_key=, wrong keys and a revoke has run
- **THEN** none of the admin key, the upload keys, the seed keys used, or their 12-character prefixes occur in the captured stdout and stderr or in the stored link records, facts, object metadata and download records

### Requirement: Real AWS emulation is optional
The system SHALL run an extra suite against LocalStack only when asked.

#### Scenario: testkit: localstack suite is gated
- **WHEN** the suite runs with AV_LOCALSTACK unset, and then with it set to a running LocalStack
- **THEN** the first run reports it skipped and passes, and the second replays upload, download and resume against the real binary and real S3 and SSM calls and passes
