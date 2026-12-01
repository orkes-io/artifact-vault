# core Specification

## Purpose

The shared rules every other part of Artifact Vault relies on: how the four required settings are validated, how link ids and API keys look and are checked, how a TTL, a filename and a note are accepted or refused, when a link counts as expired or revoked, how the admin key is checked, and how every error reaches the person who caused it (a status, a reason phrase and one plain sentence, never a secret).

## Requirements

### Requirement: Startup configuration validation
The system SHALL validate AWS_REGION, S3_BUCKET, SSM_PREFIX and ADMIN_KEY together, report every problem in one pass, and refuse an ADMIN_KEY shorter than 16 characters without ever printing it.

#### Scenario: core: every missing variable is named in one pass
- **WHEN** the service is configured with only two of the four required variables set
- **THEN** the configuration result lists both missing variables by name in a single result, in the order AWS_REGION, S3_BUCKET, SSM_PREFIX, ADMIN_KEY

#### Scenario: core: short admin key is refused with guidance
- **WHEN** ADMIN_KEY is set to a value of 8 characters
- **THEN** the configuration is refused with a message that says the key must be at least 16 characters and shows how to generate one, and the message does not contain the key text

#### Scenario: core: optional settings get their defaults
- **WHEN** only the four required variables are set and PORT and BASE_URL are absent
- **THEN** the port is 8080 and the base URL is http://localhost:8080, and a BASE_URL given with a trailing slash is used without it

#### Scenario: core: bad optional settings are reported with the required ones
- **WHEN** PORT is "abc" and S3_BUCKET is missing
- **THEN** the result names both S3_BUCKET and PORT in the same pass

#### Scenario: core: ssm prefix is normalised
- **WHEN** SSM_PREFIX is given as "artifact-vault/prod/" or "/artifact-vault/prod"
- **THEN** both yield the prefix "/artifact-vault/prod", and a prefix of "/" or one containing spaces is refused naming SSM_PREFIX

#### Scenario: core: the admin key never appears in debug output
- **WHEN** a configuration is printed with its debug form
- **THEN** the output shows a redacted placeholder in place of the admin key and the key text appears nowhere

### Requirement: Link identifiers
The system SHALL issue link ids of exactly 8 base58 characters and accept only such ids when parsing a request path.

#### Scenario: core: generated ids are 8 base58 characters
- **WHEN** 10,000 ids are generated
- **THEN** every one is 8 characters long, none contains 0, O, I or l, and no two are equal

#### Scenario: core: malformed ids are rejected
- **WHEN** an id of 7 characters, 9 characters, or containing 0, O, I, l or a slash is parsed
- **THEN** it is not accepted as an id

### Requirement: API key generation and checking
The system SHALL generate 256-bit API keys of the form ak_ plus 43 base64url characters, keep only their SHA-256 hash, and compare keys in constant time.

#### Scenario: core: a generated key has the documented shape
- **WHEN** an API key is generated
- **THEN** it is 46 characters, starts with ak_, and two generated keys differ

#### Scenario: core: a key matches only its own hash
- **WHEN** a key is hashed and then checked against that hash, the same key with its last character removed, an empty string, and another key's hash
- **THEN** only the original key against its own hash matches, and the stored hash is 64 lowercase hex characters that do not contain the key

#### Scenario: core: key checking time does not depend on matching characters
- **WHEN** a stored hash is checked 20,000 times with a key that matches 0 leading characters and 20,000 times with a key that matches 42 leading characters
- **THEN** the 95th-percentile check times differ by less than 5 ms

### Requirement: Admin key verification
The system SHALL accept an admin request only when it carries the exact admin key in the X-Admin-Key header, and SHALL answer before reading any request body.

#### Scenario: core: admin key is required in the header
- **WHEN** an admin route is called with no key, with a wrong key, and with the right key in X-Admin-Key
- **THEN** the first gets 401 with code admin_key_missing, the second 401 with code admin_key_invalid, and the third is let through

#### Scenario: core: admin key in the query string or as a Basic password is not accepted
- **WHEN** the right admin key is sent as ?admin_key= or as an HTTP Basic password instead of the header
- **THEN** the request gets 401 admin_key_missing

### Requirement: TTL parsing
The system SHALL accept a TTL as a bare number of days or a number with one of the units s, m, h or d, default to 30 days, and reject anything below 60 seconds or above 365 days with a message naming the allowed range.

#### Scenario: core: an absent ttl means 30 days
- **WHEN** the ttl is absent or empty
- **THEN** it is 30 days

#### Scenario: core: bare integers are days and units are honoured
- **WHEN** the ttl is "30", "1", "365", "30d", "12h", "90m", "60s"
- **THEN** it is 30 days, 1 day, 365 days, 30 days, 12 hours, 90 minutes and 60 seconds

#### Scenario: core: out-of-range ttl names the allowed range
- **WHEN** the ttl is "0", "59s", "366", "366d" or "99999999999999999999"
- **THEN** each is refused with 400 ttl_out_of_range and a one-sentence body that names the range 60s to 365d

#### Scenario: core: unparseable ttl is refused
- **WHEN** the ttl is "abc", "-3", "1.5", "30 d", "2w" or "30D"
- **THEN** each is refused with 400 ttl_invalid and a one-sentence body that says to use days or a duration

### Requirement: Filename and note validation
The system SHALL keep an accepted filename and note exactly as sent and refuse names and notes that cannot be served safely.

#### Scenario: core: filenames are kept exactly
- **WHEN** the names "orkes-conductor-5.6.3.zip", "résumé 日本語.zip" and `a"b;c.zip` are validated
- **THEN** each is returned unchanged

#### Scenario: core: unusable filenames are refused
- **WHEN** the names "", ".", "..", "a/b.zip", "a\\b.zip", a name with a newline, and a name of 201 bytes are validated
- **THEN** each is refused with 400 name_invalid

#### Scenario: core: notes are kept exactly and bounded
- **WHEN** the note "Helios Bank prod; ticket SUP-4812" and a note of 201 characters are validated
- **THEN** the first is returned unchanged including its semicolon and the second is refused with 400 note_invalid

### Requirement: Link state
The system SHALL treat a link as expired from the instant of its expiry, and as revoked as soon as it has a revoke time, with revoked taking precedence.

#### Scenario: core: expiry is exact
- **WHEN** a link expiring at 14:03:27 is checked at 14:03:26 and at 14:03:27
- **THEN** it is active at the first time and expired at the second

#### Scenario: core: revoked wins over expired
- **WHEN** a link has a revoke time and is also past its expiry
- **THEN** its state is revoked

#### Scenario: core: stored records keep second precision
- **WHEN** a link record is written to JSON and read back
- **THEN** its times are written as UTC with a trailing Z and no fractional seconds, and the key hash and note do not appear in its debug output

### Requirement: Error responses
The system SHALL answer every error with a status, a reason phrase carrying the same meaning, an X-Error-Code header and a text/plain body of one sentence of at most 200 characters, and SHALL never put a key, a request path or user-supplied text in the reason phrase.

#### Scenario: core: an error is a status, a reason phrase and one sentence
- **WHEN** any error from the code table is sent over a real connection
- **THEN** the status line carries a reason phrase in printable ASCII, the content type is text/plain, the body is a single sentence ending in a newline of at most 200 characters, and X-Error-Code names the code

#### Scenario: core: missing-key and wrong-key answers differ and never echo the key
- **WHEN** a download is refused once with no key and once with the key "ak_TESTKEY0123456789" that is wrong
- **THEN** both are 401, the two reason phrases and the two bodies differ, and neither contains the key that was sent

#### Scenario: core: a 401 carries a Basic challenge
- **WHEN** any 401 is sent
- **THEN** it has a WWW-Authenticate header of Basic realm="Artifact Vault", charset="UTF-8"

#### Scenario: core: expired and revoked links say so and what to do
- **WHEN** a link that expired at 2026-12-31T14:03:27Z and a link that was revoked are refused
- **THEN** both are 410 with a body of at most 200 characters that tells the reader to ask the sender for a new link, the expired body contains 2026-12-31T14:03:27Z, and the revoked body says the sender revoked it

#### Scenario: core: storage throttling is 503 with Retry-After and never 401
- **WHEN** the link store reports throttling, an unavailable service or a timeout, and then an access-denied error
- **THEN** the first three become 503 storage_unavailable with a Retry-After of 1 to 60 seconds, the access-denied one becomes 500 internal, none is 401, and no AWS error code appears in the body

#### Scenario: core: an upload that stops arriving says nothing was stored
- **WHEN** the upload_interrupted error is sent over a real connection
- **THEN** the status line is 408 with the reason phrase Upload interrupted, and the one-sentence body says nothing was stored and to run the upload again

#### Scenario: core: user input cannot inject headers through an error
- **WHEN** the ttl "abc\r\nX-Evil: 1" is refused
- **THEN** the response has exactly one status line, no X-Evil header, and the reason phrase contains none of the submitted text

#### Scenario: core: every sentence fits the limit even with the longest input
- **WHEN** every code in the table is rendered with a 500-character argument
- **THEN** every body is still one sentence of at most 200 characters and every reason phrase is at most 80 printable ASCII characters
