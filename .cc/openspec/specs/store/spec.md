# store Specification

## Purpose
The AWS-backed storage of Artifact Vault: mutable link state in one SSM parameter per link, file bytes streamed to and from S3 with bounded memory, immutable facts and download records written once, a startup probe that names what is unreachable, and an IAM policy that grants exactly the calls made.

## Requirements

### Requirement: One SSM parameter per link
The system SHALL keep each link's mutable state in one SSM String parameter named `{SSM_PREFIX}/links/{id}` whose value contains a SHA-256 hash of the key and never the plaintext key.

#### Scenario: store: one SSM parameter per link
- **WHEN** Priya uploads a file
- **THEN** exactly one SSM String parameter `{SSM_PREFIX}/links/{id}` exists, holding the size, sha256, expiry, note and a 64-hex key hash

### Requirement: Revocation propagates quickly
The system SHALL make a revoke effective on the next request to the same instance and within 15 s on every other instance.

#### Scenario: store: revoke is immediate on the same instance
- **WHEN** Marco has just downloaded a link, Sam revokes it on the same instance, and Marco requests it again
- **THEN** the very next request gets 410

#### Scenario: store: replica sees revoke within 15 s
- **WHEN** a link is warm on two instances and Sam revokes it on one
- **THEN** the other instance answers 410 within 15 s

### Requirement: Unknown IDs do not starve the key store
The system SHALL cache negative lookups briefly and limit unknown-ID reads so that a flood of bad IDs neither throttles SSM nor disturbs a valid download.

#### Scenario: store: repeated unknown id costs one SSM read
- **WHEN** the same never-issued ID is requested 100 times within 1 s
- **THEN** every request gets 404 and SSM saw at most 2 reads for that ID

#### Scenario: store: unknown-id flood leaves valid download unaffected
- **WHEN** 200 distinct unknown IDs are requested in 10 s while a valid link is downloaded repeatedly against an SSM that throttles above 40 reads/s
- **THEN** all valid downloads succeed and no request gets a 5xx other than a 503 for an unknown ID

### Requirement: Key store failures are 503
The system SHALL answer 503 with Retry-After, never 401, when SSM is throttled or unavailable.

#### Scenario: store: throttled key store answers 503
- **WHEN** SSM answers ThrottlingException to the lookup of a valid link and Marco sends the correct key
- **THEN** the response is 503 with a Retry-After header and zero file bytes

#### Scenario: store: unavailable key store answers 503
- **WHEN** SSM answers HTTP 500 or does not answer within its timeout
- **THEN** the response is 503 with a Retry-After header within 8 s

### Requirement: Streaming multipart upload with bounded memory
The system SHALL stream an upload to S3 as 8 MiB multipart parts with at most four in flight and complete it promptly after the last byte.

#### Scenario: store: upload memory stays bounded
- **WHEN** Priya uploads a 512 MiB file
- **THEN** the service's peak resident memory stays at or below 128 MiB

#### Scenario: store: upload parts are 8 MiB with at most four in flight
- **WHEN** a 200 MiB file is uploaded to an S3 that records concurrent UploadPart requests
- **THEN** all parts except the last are 8 MiB, parts are complete and ordered, and never more than four were in flight

#### Scenario: store: 201 follows last byte within 3 s
- **WHEN** the last request byte of a 512 MiB upload is sent
- **THEN** the 201 arrives within 3 s

#### Scenario: store: small and empty files upload with one request
- **WHEN** Priya uploads a 0-byte file and a 1 KiB file
- **THEN** each is stored by a single PutObject with no multipart, and downloads back byte-identical

#### Scenario: store: failed upload aborts multipart and leaves no link
- **WHEN** S3 fails an UploadPart or the client disconnects mid-upload
- **THEN** the multipart upload is aborted and no `links/{id}` parameter exists

#### Scenario: store: object user metadata set at creation
- **WHEN** a multi-part upload of `Ünï cödé.zip` starts
- **THEN** CreateMultipartUpload carries `av-id`, `av-name` percent-encoded and `av-uploaded-at`, and no key

### Requirement: Immutable facts are written once
The system SHALL write each upload's name, size, sha256 and upload time once to `facts/{id}.json` and never overwrite them.

#### Scenario: store: facts sidecar written once
- **WHEN** an upload completes
- **THEN** `facts/{id}.json` exists with the true size and sha256, was written with `If-None-Match: *`, and a second write to it is rejected

### Requirement: Streamed, ranged reads without buffering
The system SHALL stream S3 objects to the recipient without buffering, pass byte ranges through to S3, and tolerate slow recipients.

#### Scenario: store: ranged request becomes ranged GetObject
- **WHEN** Marco resumes with `Range: bytes=700000000-`
- **THEN** S3 receives a GetObject with exactly that range and only the remaining bytes are fetched

#### Scenario: store: download memory stays bounded under concurrency
- **WHEN** 20 concurrent downloads of a 1 GiB object run
- **THEN** the service's peak resident memory stays at or below 128 MiB

#### Scenario: store: slow client does not break download
- **WHEN** a recipient stops reading for 30 s in the middle of a 64 MiB download and then continues
- **THEN** the download completes with the correct bytes, or the connection ends so that a Range resume finishes it

#### Scenario: store: truncated storage body is not a completed download
- **WHEN** S3 ends the body before the promised length
- **THEN** the recipient's transfer fails and no `downloads/{id}/` record is written

#### Scenario: store: completed download recorded write-once
- **WHEN** a download reaches its last byte
- **THEN** exactly one new `downloads/{id}/…json` object appears holding the completion time, bytes sent and range start, and no key or client address

### Requirement: Startup probe names the unreachable resource
The system SHALL probe the bucket and the SSM prefix at startup and report the resource with the AWS error code within 10 s.

#### Scenario: store: missing bucket named at startup
- **WHEN** Sam starts the binary with a bucket that does not exist
- **THEN** it exits non-zero within 10 s with output naming the bucket and `NoSuchBucket`

#### Scenario: store: forbidden prefix named at startup
- **WHEN** Sam starts the binary with an SSM prefix the role may not read
- **THEN** it exits non-zero within 10 s with output naming the prefix and `AccessDeniedException`

#### Scenario: store: unreachable endpoint fails within 10 s
- **WHEN** the AWS endpoint accepts connections but never answers
- **THEN** the process exits non-zero within 10 s naming the resource and a timeout code

### Requirement: No plaintext key in storage or output
The system SHALL never write an upload key, the admin key or any 12-character prefix of either into SSM, S3 (objects, metadata, keys) or its own output.

#### Scenario: store: no plaintext key in SSM, S3 or logs
- **WHEN** uploads, downloads with all three key forms including `?api_key=`, a revoke and failures are run
- **THEN** none of the keys nor their 12-character prefixes appear in any SSM value, S3 object body, key or metadata, nor in stdout or stderr

### Requirement: Minimum IAM policy
The system SHALL need exactly the IAM actions it calls and the policy shipped in `deploy/iam-policy.json` SHALL grant those and no others.

#### Scenario: store: IAM policy matches calls made
- **WHEN** the full upload, download, revoke and startup flows run against a recording AWS
- **THEN** every AWS action used is allowed by `deploy/iam-policy.json` on the resources touched, and the policy grants no action the flows did not use
