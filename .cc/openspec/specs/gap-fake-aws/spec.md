## Purpose

A Python 3 standard-library fake of AWS S3 (path-style) and SSM (JSON 1.1) behind one endpoint, with an operation recorder and fault knobs, so the store checks can run the real binary through `AWS_ENDPOINT_URL` and see exactly which AWS calls it made and how it behaves when AWS misbehaves.

## Requirements

### Requirement: Bucket probe answers like S3
The system SHALL answer HeadBucket with 200 for a configured bucket, 404 for an unknown bucket and 403 for a forbidden bucket.

#### Scenario: gap-fake-aws: head existing bucket
- **WHEN** a check sends a signed HEAD to the path of a configured bucket
- **THEN** it receives 200

#### Scenario: gap-fake-aws: head missing or forbidden bucket
- **WHEN** a check sends a signed HEAD for an unknown bucket and for a forbidden bucket
- **THEN** it receives 404 for the first and 403 for the second, both recorded with their operation name HeadBucket

### Requirement: Objects, conditional writes and ranged reads
The system SHALL store objects with user metadata, refuse a conditional overwrite, and serve ranged reads like S3.

#### Scenario: gap-fake-aws: conditional put refuses overwrite
- **WHEN** a check puts a key with `If-None-Match: *` twice
- **THEN** the first answers 200 and the second answers 412 with the error code PreconditionFailed, and the stored bytes are unchanged

#### Scenario: gap-fake-aws: ranged get returns 206 and 416
- **WHEN** a check reads a stored object with `Range: bytes=10-19`, `bytes=5-` and `bytes=<size>-`
- **THEN** it receives 206 with the exact bytes and a Content-Range, 206 to the end, and 416 InvalidRange with `Content-Range: bytes */size`

#### Scenario: gap-fake-aws: missing key is NoSuchKey
- **WHEN** a check reads a key that does not exist
- **THEN** it receives 404 with the error code NoSuchKey in an XML body

### Requirement: Multipart uploads behave like S3
The system SHALL implement Create, UploadPart, Complete and Abort multipart upload, decode the request bodies, and keep bytes on disk.

#### Scenario: gap-fake-aws: multipart assembles parts
- **WHEN** a check creates an upload, sends three parts out of order from concurrent connections, and completes with the part list
- **THEN** the object holds the parts in part-number order, its SHA-256 equals the payload's, and the ETag has the form md5-of-md5s followed by `-3`

#### Scenario: gap-fake-aws: metadata survives complete
- **WHEN** a check creates an upload with `x-amz-meta-av-name` and completes it
- **THEN** a later GET and the fake's object table both show that metadata value

#### Scenario: gap-fake-aws: small non-final part is refused
- **WHEN** a check completes an upload whose first part is smaller than the minimum part size
- **THEN** Complete answers 400 EntityTooSmall and no object is created

#### Scenario: gap-fake-aws: abort discards upload
- **WHEN** a check aborts an open upload and then tries to upload a part to it
- **THEN** Abort answers 204 and the part upload answers 404 NoSuchUpload

#### Scenario: gap-fake-aws: aws-chunked body is decoded
- **WHEN** a check sends a part with `Content-Encoding: aws-chunked`, chunk signatures and a trailer
- **THEN** the stored part has the decoded payload's size and SHA-256 and no signature bytes

#### Scenario: gap-fake-aws: inflight parts are reported
- **WHEN** a check holds five concurrent UploadPart bodies open and then releases them
- **THEN** the statistics report a maximum of five in flight and the largest part size sent

### Requirement: SSM parameters behave like Parameter Store
The system SHALL implement GetParameter, PutParameter and GetParametersByPath with the documented error codes.

#### Scenario: gap-fake-aws: parameter put and get
- **WHEN** a check puts a String parameter and gets it back, then puts it again with Overwrite true
- **THEN** the value is returned, the version increases, and the recorded Type and Tier are String and Standard

#### Scenario: gap-fake-aws: overwrite false conflicts
- **WHEN** a check puts an existing name with Overwrite false
- **THEN** it receives 400 ParameterAlreadyExists and the stored value is unchanged

#### Scenario: gap-fake-aws: missing parameter not found
- **WHEN** a check gets a name that was never stored
- **THEN** it receives 400 ParameterNotFound with the type in the body and in `x-amzn-ErrorType`

#### Scenario: gap-fake-aws: get by path
- **WHEN** a check lists a path with stored children, with no stored children, and with MaxResults 1
- **THEN** it receives the children, an empty successful result, and one parameter with a NextToken

#### Scenario: gap-fake-aws: oversized or malformed parameter refused
- **WHEN** a check puts a value over 4096 bytes and a name without a leading slash
- **THEN** each receives 400 ValidationException and nothing is stored

### Requirement: SSM rate limit
The system SHALL throttle SSM calls above 40 per second with ThrottlingException and leave state untouched.

#### Scenario: gap-fake-aws: ssm 40 rps throttle
- **WHEN** a check sends 60 PutParameter calls inside one second
- **THEN** at least the 41st receives 400 ThrottlingException, throttled calls are marked in the record, and their writes are absent

### Requirement: Fault injection
The system SHALL inject throttling, HTTP 500, explicit 404 and 403, hangs, delays and truncated bodies for chosen services, operations and resources, a chosen number of times.

#### Scenario: gap-fake-aws: s3 throttle and 500
- **WHEN** a check arms a throttle on UploadPart and an http500 on GetObject
- **THEN** UploadPart answers 503 SlowDown, GetObject answers 500 InternalError, and the faulted calls are recorded with their fault id

#### Scenario: gap-fake-aws: explicit 404 and 403
- **WHEN** a check arms status 404 NoSuchBucket and status 403 AccessDenied on HeadBucket for a named bucket
- **THEN** the probe answers those statuses for that bucket only

#### Scenario: gap-fake-aws: fault count and skip
- **WHEN** a check arms a fault with `after=2` and `count=1` on UploadPart and sends five parts
- **THEN** only the third part fails and the fault is gone afterwards

#### Scenario: gap-fake-aws: hang holds the connection until released
- **WHEN** a check arms a hang on GetParameter, sends a request with a 1 second client timeout, then releases the hang
- **THEN** the client times out with no bytes received and the next identical request answers normally

#### Scenario: gap-fake-aws: truncated get
- **WHEN** a check arms a truncate at byte 1000 on GetObject for a 5000 byte object
- **THEN** the client receives the full headers with Content-Length 5000 and exactly 1000 body bytes before the connection closes

#### Scenario: gap-fake-aws: ssm faults leave state untouched
- **WHEN** a check arms throttle, http500 and hang faults on PutParameter, one at a time
- **THEN** each answers 400 ThrottlingException, 500 InternalServerError and no response, and the parameter does not exist afterwards

### Requirement: Every operation is recorded
The system SHALL record every request with service, operation, parameters, headers, region and status, and refuse unsigned requests.

#### Scenario: gap-fake-aws: records every operation
- **WHEN** a check makes S3 and SSM calls with custom headers
- **THEN** the operation list holds each call in order with its operation name, parameters, all lower-cased headers, the region from the credential scope and the status

#### Scenario: gap-fake-aws: unsigned request refused
- **WHEN** a check sends a request without an Authorization header
- **THEN** it receives 403 and the call is recorded with that status

### Requirement: Usable from any language
The system SHALL run as a standalone process with a control API so shell and Node checks can drive it.

#### Scenario: gap-fake-aws: control API in CLI mode
- **WHEN** a check starts `fake_aws.py` as a process, reads the LISTENING line, arms a fault, seeds an object and reads the operation list over `/__fake/`
- **THEN** each control call succeeds and the fault and seeded object take effect on normal S3 requests

#### Scenario: gap-fake-aws: reset clears state
- **WHEN** a check calls reset after storing objects, parameters and faults
- **THEN** objects, parameters, open uploads, faults and operations are all empty and the endpoint still answers

#### Scenario: gap-fake-aws: fake output carries no credentials
- **WHEN** a check runs the fake as a process, sends requests with an Authorization header and a security token, and reads the process's stdout and stderr
- **THEN** neither stream contains the credential or token values
