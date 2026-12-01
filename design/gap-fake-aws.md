# gap-fake-aws: fake AWS endpoint for the store checks

One Python 3 stdlib file, `.cc/checks/lib/fake_aws.py` (+ `fake_aws_s3.py` beside it), that the `store-*.py` checks import (`sys.path.insert(0, <dir of lib>)`). The binary reaches it only through `AWS_ENDPOINT_URL` (path-style S3, `POST /` for SSM) with dummy credentials. A test tool, not a product: no AWS reference is restated here, only what a builder cannot infer. Spec: `.cc/openspec/specs/gap-fake-aws/spec.md`.

## Public API (fixed; checks and `store-*` checks code against it)

```python
fake = FakeAws(buckets={"b"}, forbidden_buckets=(), ssm_rps=40, min_part_size=5*1024*1024)
fake.start() -> url            # ThreadingHTTPServer on 127.0.0.1:0, HTTP/1.1 keep-alive, daemon threads
fake.stop()                    # also releases hangs
fake.ops                       # list[dict], append-only, see Recording
fake.fault(service, op="*", kind, *, match=None, count=None, after=0, status=None, code=None,
           retry_after=None, delay_ms=None, at_byte=None) -> fault_id
fake.clear_faults(); fake.release_hangs(); fake.reset()      # reset = faults+objects+params+ops+uploads
fake.objects  # {key: Obj(data_path,size,sha256,etag,meta,content_type,created)}   (bucket is implied: one bucket namespace per name, key = "bucket/key")
fake.object_bytes(key); fake.put_object(bucket, key, data, meta=None); fake.params  # {name: Param(value,type,tier,version)}
fake.put_parameter(name, value); fake.uploads  # open multiparts {upload_id: Upload(parts, meta, key)}
fake.stats() -> {max_inflight_parts, max_part_size, bytes_in, ssm_throttled}
```
CLI for non-Python checks: `python3 fake_aws.py [--bucket B ...] [--forbidden B] [--ssm-rps N]` prints `LISTENING http://127.0.0.1:{port}` on stdout (flushed). The same port serves a control API under `/__fake/` (S3 bucket names cannot start with `_`, so no clash): `GET ops?since=N`, `GET state`, `POST fault` (JSON = `fault()` kwargs), `POST clear`, `POST release`, `POST reset`, `POST seed` (`{"object":{...}}|{"param":{...}}`). The Python API and the control API are the same code path.

## Modules and ownership

| file | item | content |
|---|---|---|
| `fake_aws.py` | gap-fake-aws-core | server, `Req`/`Reply`, router (`X-Amz-Target` present ⇒ SSM, else S3), recorder, fault engine, SSM service, control API, CLI |
| `fake_aws_s3.py` | gap-fake-aws-s3 | `S3Service`: `classify(req) -> (op, params)`, `handle(req, op, params) -> Reply`, body decoding, storage |

Seam between them (fixed so both can start at once): `Req` has `method, path` (unquoted), `query` (dict, first value), `headers` (lower-case dict), `body(chunk=65536)` (generator after HTTP `Content-Length` / `Transfer-Encoding: chunked` framing is decoded; it leaves `Content-Encoding: aws-chunked` bytes for `S3Service` to decode, and answers `Expect: 100-continue` on first read). `Reply(status, headers, body=b"" | iterator, length=None)`. `fake_aws.py` records `classify`'s result, runs faults, calls `handle`, writes the reply, records status. S3 `handle` never touches faults or recording.

## Non-obvious behaviour (decisions)

- **Request body decoding (S3).** The AWS SDK may send `x-amz-content-sha256: STREAMING-*` with `Content-Encoding: aws-chunked` (`{hex};chunk-signature=..\r\n data \r\n`, optional trailer `x-amz-checksum-*`). Decode it (strip signatures, honour `x-amz-decoded-content-length`), so stored sizes and SHA-256 equal the real payload. Also decode plain `Transfer-Encoding: chunked`. Verify `Content-MD5` / `x-amz-checksum-sha256` / `-crc32` if present? No: record them, do not verify.
- **Bodies go to disk, never RAM.** Each part/object streams to a temp file while hashing (md5 for ETag, sha256 for `Obj.sha256`); a 1 GB upload costs the fake kilobytes, so the binary's 128 MiB RSS check measures the binary. `Complete` concatenates part files (`shutil.copyfileobj`). `GetObject` streams from disk in 64 KiB chunks with `Content-Length`, `ETag`, `Accept-Ranges`, `Last-Modified`, `x-amz-meta-*`, `Content-Type`; `Range: bytes=a-b|a-|-n` → 206 + `Content-Range`; `a >= size` → 416 `InvalidRange` (`Content-Range: bytes */size`).
- **Real-S3 strictness that the store must survive:** a non-final part under `min_part_size` → `EntityTooSmall` at Complete; parts not ascending → `InvalidPartOrder`; wrong part ETag → `InvalidPart`; unknown upload id → `NoSuchUpload` (404); multipart ETag = `md5(concat(md5 parts))-N`; `PutObject` with `If-None-Match: *` on an existing key → 412 `PreconditionFailed`; unknown bucket → 404 `NoSuchBucket` (HEAD answers the status with no body); `forbidden_buckets` → 403 `AccessDenied`. User metadata (`x-amz-meta-*`, case-folded to lower) is set at Create/Put, kept by Complete, returned by Get/Head. Part/Complete/Abort responses: 200/200/204; Complete returns 200 + XML.
- **Concurrency gauge.** `max_inflight_parts` = the highest number of `UploadPart` requests being read at the same moment (counted from header receipt to body end), `max_part_size` the largest part: lets a check prove store's "≤ 4 in flight, 8 MiB parts".
- **SSM** (JSON 1.1, `X-Amz-Target: AmazonSSM.<Op>`): `GetParameter` (`ParameterNotFound`, 400), `PutParameter` (`Overwrite=false` on existing → `ParameterAlreadyExists`; the recorded `Type`/`Tier`/`Tags`/`Description` are returned by `fake.params` and `ops[i].params` so checks can assert String/Standard/no tags; names must start with `/`, value ≤ 4096 bytes, else `ValidationException`; `Version` increments), `GetParametersByPath` (`Path`, `Recursive`, `MaxResults` ≤ 10, `NextToken` = last name; a path with no parameters is an empty success, not an error; `Parameters[].Value` returned, `WithDecryption` ignored). Unknown targets → 400 `UnknownOperationException`.
- **SSM rate throttle.** A sliding 1 s window (`time.monotonic`, `deque`) over **all** SSM calls: the 41st call inside a second → 400 `ThrottlingException` ("Rate exceeded"); the throttled call is recorded (`throttled: true`) and changes no state. `ssm_rps=None` disables. S3 has no rate throttle.
- **Errors.** S3: `application/xml` `<Error><Code>..</Code><Message>..</Message><RequestId>..</RequestId></Error>`. SSM: `{"__type": code, "message": ..}` plus `x-amzn-ErrorType: code`. Both set `x-amz-request-id`. A throttle fault is S3 503 `SlowDown` / SSM 400 `ThrottlingException`; `http500` is 500 `InternalError` / `InternalServerError`; `status` takes explicit `status`+`code` (404 `NoSuchBucket`, 403 `AccessDenied`, …); `retry_after` adds a `Retry-After` header.
- **Fault engine.** A fault is `{service, op ("*" or exact op name e.g. UploadPart, HeadBucket, GetParameter), match (substring of bucket/key/SSM Name), kind, after, count}`. Evaluated **before** `handle`, so a faulted `PutParameter` leaves state untouched. `after=N` lets the first N matching calls through; `count=N` fires N times then disappears (`None` = forever); first matching fault wins. Kinds: `throttle`, `http500`, `status`, `hang` (hold the request, send nothing, until `delay_ms` or `release_hangs()`/`stop()`: proves the binary's own timeouts), `delay` (sleep `delay_ms`, then answer normally), `truncate` (GetObject only: send the headers and `at_byte` body bytes, then close the socket: proves "S3 body ends early ⇒ stream error, not counted").
- **Signing.** Signatures are NOT verified, but every request must carry `Authorization: AWS4-HMAC-SHA256 Credential=AK/date/REGION/SERVICE/aws4_request, ...`; missing ⇒ 403 `MissingAuthenticationToken` (S3 `AccessDenied`). Region and service are parsed from the scope and recorded, so a check can assert `AWS_REGION` reached the wire. The fake never writes an `Authorization` or `x-amz-security-token` value to its own stdout/stderr (it logs nothing per request, only `LISTENING`), so a binary-secret sweep over the fake's output is clean.

## Recording

`ops[i] = {seq, t (monotonic), service: "s3"|"ssm", op, method, path, bucket, key, query, headers (lower-case, all of them), params (SSM: parsed JSON request; S3: upload_id, part_number, content_length, metadata, if_none_match, range), body_len, body_sha256 (S3 bodies), region, status, error_code, fault (id or None), throttled}`. `ops` is also `GET /__fake/ops?since=seq`. Keys and values in `params` are kept as sent, in clear: the point is that a check can scan them for plaintext secrets.

## Items

- `gap-fake-aws-core`: `fake_aws.py` (server, router, recorder, faults, SSM, control API, CLI) and checks `gap-fake-aws-ssm`, `gap-fake-aws-control`.
- `gap-fake-aws-s3`: `fake_aws_s3.py` and checks `gap-fake-aws-s3-objects`, `gap-fake-aws-s3-multipart`, `gap-fake-aws-s3-faults`.

The two start together against the `Req`/`Reply` seam above; the s3 checks need core merged to run, but not to be written. Checks use only `http.client`/`urllib` and hand-rolled SigV4-looking `Authorization` headers; none needs boto or the Rust binary.
