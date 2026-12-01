# download Specification

## Purpose

The recipient's path: a customer downloads a released file with stock wget or curl from `/f/{id}/{filename}` or `/f/{id}`, with the per-link key, and gets the exact bytes under the exact name, can resume a dropped transfer, and gets a short plain-text answer when the key is wrong, the link is unknown, expired or revoked, or storage is unavailable. The service counts a download only when it has sent the last byte.

## Requirements

### Requirement: Key extraction
The system SHALL accept the link's API key from the `X-Api-Key` header, from the HTTP Basic password (any username), or from the `api_key` query parameter, using the first one present, and SHALL never write or echo the key.

#### Scenario: download: key in X-Api-Key header
- **WHEN** a client requests a live link with the correct key in the `X-Api-Key` header
- **THEN** it receives 200 with the file's bytes

#### Scenario: download: key as Basic password
- **WHEN** a client requests a live link with HTTP Basic credentials whose username is arbitrary and whose password is the correct key
- **THEN** it receives 200 with the file's bytes

#### Scenario: download: key in api_key query parameter
- **WHEN** a client requests a live link with `?api_key=` carrying the correct key and no key header
- **THEN** it receives 200 with the file's bytes

#### Scenario: download: first key present wins
- **WHEN** a client sends a wrong `X-Api-Key` header together with a correct `?api_key=` query value
- **THEN** it receives 401 and no file bytes

### Requirement: Check order and plain-text errors
The system SHALL check, in this order, the id (404), the link record (503 on store failure), the key (401 missing or invalid), then the link state (410), and every refusal SHALL be a status, a reason phrase and a one-sentence plain-text body that carries no file bytes and never contains the key sent.

#### Scenario: download: unknown id gives 404
- **WHEN** a client requests an id that was never issued
- **THEN** it receives 404 with a one-sentence text/plain body and no file bytes

#### Scenario: download: missing key gives 401 with challenge
- **WHEN** a client requests a live link with no key
- **THEN** it receives 401 with a `WWW-Authenticate` Basic challenge and a one-sentence text/plain body of at most 200 characters saying a key is needed

#### Scenario: download: wrong key gives a different 401
- **WHEN** a client requests a live link with the key truncated by one character
- **THEN** it receives 401 with a `WWW-Authenticate` challenge and a body that differs from the missing-key body

#### Scenario: download: error never echoes the key
- **WHEN** a client sends a wrong key as a header, as a Basic password and as a query value
- **THEN** no response body or header contains the key that was sent

#### Scenario: download: another link's key is rejected
- **WHEN** a client requests link A with the valid key of link B
- **THEN** it receives 401 and none of link A's bytes

#### Scenario: download: wrong key on an expired link is 401
- **WHEN** a client requests an expired link with a wrong key
- **THEN** it receives 401, not 410

#### Scenario: download: store throttling is 503 never 401
- **WHEN** the link store answers a request with throttling or unavailability
- **THEN** the client receives 503 with a `Retry-After` header and not 401

### Requirement: Expired and revoked links answer 410
The system SHALL check expiry against the current time on every request and SHALL answer 410 with a one-sentence body for an expired or revoked link when the key is right.

#### Scenario: download: expired link says when it expired
- **WHEN** a client with the right key requests a link whose expiry time has passed
- **THEN** it receives 410, no file bytes, and a body of at most 200 characters stating the expiry time in ISO-8601 and telling the client to ask the sender for a new link

#### Scenario: download: revoked link says the sender revoked it
- **WHEN** a client with the right key requests a revoked link
- **THEN** it receives 410, no file bytes, and a body saying the sender revoked it and to ask for a new link

#### Scenario: download: expiry is checked on every request
- **WHEN** a client downloads a live link successfully and requests it again after the clock passes its expiry
- **THEN** the second request receives 410

### Requirement: Response headers
The system SHALL answer a successful download with Content-Length, Content-Type application/octet-stream, Accept-Ranges bytes, a safe Content-Disposition built from the stored filename, and the file's SHA-256 in headers, and SHALL answer HEAD with the same headers and no body.

#### Scenario: download: full download carries the contract headers
- **WHEN** a client downloads a live link with the right key
- **THEN** it receives 200 with Content-Length equal to the file size, Accept-Ranges bytes, `X-Checksum-SHA256` equal to the file's SHA-256, a matching ETag, and `Content-Disposition` with the stored filename

#### Scenario: download: stored name wins over the URL segment
- **WHEN** a client requests `/f/{id}/other-name.zip` for a file stored as `release.zip`
- **THEN** the response is 200 and its `Content-Disposition` names `release.zip`

#### Scenario: download: UTF-8 filename arrives intact
- **WHEN** a client downloads a file whose stored name contains non-ASCII characters
- **THEN** the `filename*` parameter percent-encodes the exact UTF-8 name and the `filename` fallback is plain ASCII

#### Scenario: download: hostile filename cannot inject headers
- **WHEN** a client downloads a file whose stored name contains quotes, a semicolon, a percent sign and a CR LF sequence
- **THEN** the response has exactly one `Content-Disposition` header, no extra header is created, and the fallback contains none of those characters

#### Scenario: download: HEAD returns headers without a body
- **WHEN** a client sends HEAD with the right key
- **THEN** it receives the same status and headers as GET with Content-Length equal to the file size and an empty body

### Requirement: Range requests
The system SHALL serve a single byte range with 206 and a Content-Range, answer a range starting past the end with 416 and `Content-Range: bytes */size`, and fall back to a full 200 for ranges it does not support.

#### Scenario: download: resume range gets 206
- **WHEN** a client sends `Range: bytes=N-` with the right key
- **THEN** it receives 206 with `Content-Range: bytes N-(size-1)/size`, Content-Length equal to size minus N, and exactly those bytes

#### Scenario: download: bounded and suffix ranges
- **WHEN** a client sends `Range: bytes=0-9` and, separately, `Range: bytes=-10`
- **THEN** it receives 206 with the first 10 bytes and the last 10 bytes respectively

#### Scenario: download: range past the end gets 416
- **WHEN** a client sends a range whose start is at or beyond the file size
- **THEN** it receives 416 with `Content-Range: bytes */size`, a one-sentence body and no file bytes

#### Scenario: download: unsupported ranges fall back to 200
- **WHEN** a client sends a multi-range request, or a range with an `If-Range` that does not match the ETag
- **THEN** it receives 200 with the whole file

### Requirement: Streaming without buffering
The system SHALL stream the file from storage to the client with bounded memory and SHALL abort the connection rather than send a short body as complete.

#### Scenario: download: stream is pulled lazily
- **WHEN** many clients download a large file and read slowly
- **THEN** the amount of data the service has read from storage ahead of what clients have consumed stays below a small constant per connection

#### Scenario: download: truncated storage stream aborts the transfer
- **WHEN** storage ends the byte stream before the promised Content-Length
- **THEN** the connection is aborted with an error, not closed as a complete response

### Requirement: Completed downloads are counted exactly once
The system SHALL record one write-once download event when and only when it has sent the last byte of the file (a full 200, or a 206 ending at the last byte).

#### Scenario: download: full transfer counts once
- **WHEN** a client downloads the whole file and reads it to the end
- **THEN** exactly one download event is recorded

#### Scenario: download: resumed transfer counts once
- **WHEN** a client reads part of the file, abandons the connection, then requests `Range: bytes=N-` and reads to the end
- **THEN** exactly one download event is recorded for the whole sequence

#### Scenario: download: abandoned transfer counts zero
- **WHEN** a client closes the connection before the last byte and never resumes
- **THEN** no download event is recorded

#### Scenario: download: HEAD and refusals count zero
- **WHEN** a client sends HEAD, a wrong key, a request for an expired link, or a range past the end
- **THEN** no download event is recorded
