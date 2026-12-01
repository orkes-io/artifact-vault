# admin Specification

## Purpose

An Orkes engineer uploads a release with the admin key and gets back a link, a per-link key shown once, the file's size and SHA-256, the expiry and a pasteable handoff text. The same engineer revokes a link so that its next request answers 410. Nothing is kept for a failed upload, and no key is stored or logged in plaintext.

## Requirements

### Requirement: Upload needs the admin key
The system SHALL refuse `POST /files` without the correct `X-Admin-Key` before it reads any file byte.

#### Scenario: admin: upload without the admin key is refused
- **WHEN** a client sends `POST /files` with a file and no `X-Admin-Key` header
- **THEN** the answer is 401 with a one-sentence text/plain body, and no object and no link record are stored

#### Scenario: admin: upload with a wrong admin key is refused
- **WHEN** a client sends `POST /files` with a file and a wrong `X-Admin-Key`
- **THEN** the answer is 401 with a body that differs from the missing-key body, and nothing is stored

### Requirement: Upload options are validated before any file byte is stored
The system SHALL validate `ttl`, `name` and `note`, sent as query parameters or as form fields before the file, before it stores any byte of the file.

#### Scenario: admin: out-of-range ttl is refused before the body
- **WHEN** a client uploads with `ttl` set to `0`, `59s` or `366`
- **THEN** each answer is 400 with a body naming the allowed range of 60s to 365d, the body of the request is never read, and no object is stored

#### Scenario: admin: unparseable ttl is refused before the body
- **WHEN** a client uploads with `ttl=abc`
- **THEN** the answer is 400 saying the value is not a number of days or a duration, and no object is stored

#### Scenario: admin: ttl accepts bare days and durations
- **WHEN** a client uploads with `ttl` set to `30`, `90m`, `12h` and `60s`
- **THEN** each answer is 201 and `expires_at` is 30 days, 90 minutes, 12 hours and 60 seconds after the moment the upload completed

#### Scenario: admin: ttl defaults to 30 days
- **WHEN** a client uploads with no `ttl`
- **THEN** the answer is 201 and `expires_at` is 30 days after the moment the upload completed

#### Scenario: admin: invalid name or note is refused
- **WHEN** a client uploads with a name containing `/`, or an empty-after-validation name such as `..`, or a note longer than 200 characters
- **THEN** each answer is 400 naming the field, and nothing is stored

#### Scenario: admin: options may be sent as form fields before the file
- **WHEN** a client sends `ttl`, `name` and `note` as form fields placed before the `file` field
- **THEN** the answer is 201 using those values, and a bad `ttl` form field is refused with 400 before any file byte is stored

### Requirement: A successful upload returns everything needed to hand the file off
The system SHALL answer 201 with id, url, short_url, api_key, name, size, size_human, sha256, uploaded_at, expires, expires_at, note, commands, handoff text and a Location header, only after the object, the immutable facts and the link record are all stored.

#### Scenario: admin: upload returns link, key, size, checksum and expiry
- **WHEN** a client uploads a file with the admin key, a 30-day ttl and a note
- **THEN** the answer is 201 with an 8-character base58 id, a url ending in `/f/{id}/{filename}`, an `ak_` api_key of 46 characters, size equal to the byte count, sha256 equal to the file's SHA-256, `expires` equal to `expires_at`, and a Location header equal to the url

#### Scenario: admin: checksum and size match a multi-chunk upload
- **WHEN** a client uploads a file of about 20 MiB whose body arrives in irregular chunk sizes
- **THEN** the returned size and sha256 equal those of the bytes sent, and the stored object is byte-identical

#### Scenario: admin: note is returned exactly as sent
- **WHEN** a client uploads with the note `Helios Bank prod; ticket SUP-4812`
- **THEN** the 201 body contains that note unchanged, including the semicolon

#### Scenario: admin: filename is percent-encoded in the link
- **WHEN** a client uploads a file named `my build ü.zip`
- **THEN** the url ends in `/my%20build%20%C3%BC.zip`, and the returned `name` is `my build ü.zip`

#### Scenario: admin: a download works immediately after the 201
- **WHEN** the client downloads the returned url with the returned api_key right after the 201
- **THEN** the answer is 200 with the uploaded bytes

### Requirement: A failed or malformed upload leaves nothing behind
The system SHALL abort the stored upload and create no link record for any upload that fails, is malformed, is empty, is too large or is cut off.

#### Scenario: admin: empty file is refused
- **WHEN** a client uploads a file of 0 bytes
- **THEN** the answer is 400 saying the file is empty, and no object is created

#### Scenario: admin: field after the file is refused
- **WHEN** a client sends the `ttl` field after the `file` field
- **THEN** the answer is 400 saying the field must come first, the upload is aborted, and no link appears

#### Scenario: admin: missing file field is refused
- **WHEN** a client sends a multipart form with only a `ttl` field
- **THEN** the answer is 400 saying no file was sent, and nothing is stored

#### Scenario: admin: non-multipart body is refused
- **WHEN** a client sends a JSON body to `POST /files`
- **THEN** the answer is 400 saying the body must be multipart/form-data, and nothing is stored

#### Scenario: admin: oversized upload is refused
- **WHEN** a client announces a body larger than 5 GiB
- **THEN** the answer is 413 saying the limit is 5 GiB, before any byte is stored

#### Scenario: admin: storage failure while finishing leaves no link
- **WHEN** completing the stored object fails during an upload
- **THEN** the answer is 503 with a Retry-After header, no link record exists, and the upload is aborted

#### Scenario: admin: link record failure leaves no link
- **WHEN** the object is stored but creating the link record fails
- **THEN** the answer is 503 with a Retry-After header, and no download of that id succeeds

#### Scenario: admin: client disconnect aborts the upload
- **WHEN** the client drops the connection halfway through the body
- **THEN** the stored upload is aborted within seconds and no link record exists

#### Scenario: admin: storage throttling before upload answers 503
- **WHEN** the link store is throttled when an upload starts
- **THEN** the answer is 503 with a Retry-After header, never 401, and no object is stored

#### Scenario: admin: fifth concurrent upload waits for a free slot
- **WHEN** five uploads are in progress at the same moment and the first four are held open
- **THEN** only four are being stored at once, the fifth starts when one finishes, and all five end with 201

### Requirement: The handoff text works on the recipient's first try
The system SHALL return a plain-text handoff with the name, size and expiry, a download command for curl and for wget, a verify line, a key-out-of-history form and a status legend.

#### Scenario: admin: handoff contains download, verify and key-out-of-history commands
- **WHEN** a client uploads a file and reads the `handoff` field
- **THEN** it contains a `curl -fL -C - -O` command and a `wget -c` command with the X-Api-Key header, a `sha256sum -c -` line carrying the returned sha256, a `~/.netrc` form with `--netrc`, the expiry in UTC, and a legend explaining 401, 410 and 503

#### Scenario: admin: handoff never contains a query-string key or the note
- **WHEN** a client uploads with a note and reads `handoff` and `commands`
- **THEN** neither contains `api_key=` and neither contains the note text

#### Scenario: admin: shell-hostile filename yields safe commands
- **WHEN** a client uploads a file named `a b"c;$(x).zip`
- **THEN** running the returned verify command in a directory holding that file prints OK, and the curl and wget commands parse in `sh` as the intended arguments with the url percent-encoded

### Requirement: Revoke takes a link back
The system SHALL let the admin revoke a link with `DELETE /files/{id}`, after which the next request to that link answers 410.

#### Scenario: admin: revoke requires the admin key
- **WHEN** a client sends `DELETE /files/{id}` without the admin key or with a wrong one
- **THEN** the answer is 401, and the link still downloads

#### Scenario: admin: revoked link answers 410 on the next request
- **WHEN** the admin revokes a live link and the recipient requests it again with the right key
- **THEN** the revoke answer is 200 with id, name, revoked_at and note, and the download answers 410 with a body saying the sender revoked it

#### Scenario: admin: revoking twice returns the same answer
- **WHEN** the admin revokes the same link twice
- **THEN** both answers are 200 with the same revoked_at

#### Scenario: admin: revoking an unknown id answers 404
- **WHEN** the admin revokes an id that was never issued, or a malformed id
- **THEN** the answer is 404 with a one-sentence body

#### Scenario: admin: revoke during storage throttling answers 503 and changes nothing
- **WHEN** the link store is throttled while the admin revokes a live link
- **THEN** the answer is 503 with a Retry-After header, and the link still downloads

#### Scenario: admin: revoking an expired link records the revocation
- **WHEN** the admin revokes a link whose expiry has passed
- **THEN** the answer is 200 with a revoked_at, and the link's download state is revoked

### Requirement: No key is stored or logged in plaintext
The system SHALL store the per-link key only as a SHA-256 hash and SHALL NOT write any upload key or admin key to its output.

#### Scenario: admin: keys are stored only as hashes
- **WHEN** a client uploads a file and the stored S3 metadata, facts and link record are inspected
- **THEN** the link record holds the SHA-256 hex of the returned api_key, and neither the api_key nor the admin key appears in any stored value

#### Scenario: admin: no key appears in service output
- **WHEN** a client uploads, downloads with the key as `?api_key=`, and revokes, with the admin key, while the service output is captured
- **THEN** the captured output contains no api_key, no admin key and no 12-character prefix of either
