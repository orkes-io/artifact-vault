#!/usr/bin/env python3
"""fake_aws: a check-local fake of AWS S3 (path-style) and SSM (JSON 1.1) behind one endpoint.

Python 3 standard library only. Used by the store/app/admin checks through
AWS_ENDPOINT_URL, either in-process (``FakeAws``) or as a process (CLI mode, with the
control API under ``/__fake/``). See design/gap-fake-aws.md.

    fake = FakeAws(buckets={"b"}, forbidden_buckets=(), ssm_rps=40, min_part_size=5*1024*1024)
    url = fake.start(); ...; fake.stop()

Signatures are NOT verified, but every request must carry an AWS4-HMAC-SHA256 Authorization
header (or a presigned X-Amz-Credential query); otherwise 403. The fake logs nothing per
request: its stdout/stderr hold only the LISTENING line, so no credential can reach them.
"""
import argparse
import base64
import collections
import email.utils
import hashlib
import itertools
import json
import os
import re
import shutil
import signal
import socket
import sys
import tempfile
import threading
import time
import uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qsl, unquote, urlsplit
from xml.sax.saxutils import escape as _xesc, unescape as _xunesc

MIB = 1024 * 1024
MAX_SSM_BODY = 4 * MIB
SHA_BODY_CAP = 16 * MIB  # body_sha256 in the op record is computed only for bodies up to this size


# --------------------------------------------------------------------------- data classes

class AwsError(Exception):
    """An AWS-style error; rendered as XML (S3) or JSON 1.1 (SSM) by the dispatcher."""

    def __init__(self, status, code, message="", headers=None, extra=""):
        Exception.__init__(self, code)
        self.status, self.code, self.message = status, code, message
        self.headers, self.extra = dict(headers or {}), extra


class Reply:
    def __init__(self, status=200, headers=None, body=b"", length=None, error_code=None):
        self.status = status
        self.headers = dict(headers or {})
        self.body = body
        self.length = length
        self.error_code = error_code
        self.truncate_at = None


class Obj:
    """A stored S3 object; the bytes live in a file, never in memory."""

    def __init__(self, data_path, size, etag, meta, content_type, created, sha256=None):
        self.data_path, self.size, self.etag = data_path, size, etag
        self.meta, self.content_type, self.created = dict(meta or {}), content_type, created
        self._sha256 = sha256

    @property
    def sha256(self):
        if self._sha256 is None:
            h = hashlib.sha256()
            with open(self.data_path, "rb") as f:
                while True:
                    b = f.read(MIB)
                    if not b:
                        break
                    h.update(b)
            self._sha256 = h.hexdigest()
        return self._sha256

    def info(self):
        return {"size": self.size, "etag": self.etag, "sha256": self._sha256, "meta": self.meta,
                "content_type": self.content_type, "created": self.created}


class Part:
    def __init__(self, path, size, md5):
        self.path, self.size, self.md5 = path, size, md5

    @property
    def etag(self):
        return self.md5.hexdigest() if hasattr(self.md5, "hexdigest") else self.md5


class Upload:
    def __init__(self, upload_id, bucket, key, meta, content_type):
        self.upload_id, self.bucket, self.key = upload_id, bucket, key
        self.meta, self.content_type = dict(meta or {}), content_type
        self.parts = {}
        self.created = time.time()


class Param:
    def __init__(self, name, value, type="String", tier="Standard", version=1, tags=None, description=None):
        self.name, self.value, self.type, self.tier, self.version = name, value, type, tier, version
        self.tags, self.description = tags, description
        self.modified = time.time()

    def info(self):
        return {"name": self.name, "value": self.value, "type": self.type, "tier": self.tier,
                "version": self.version, "tags": self.tags, "description": self.description}


# --------------------------------------------------------------------------- request

class _Buf:
    """Pull parser over an iterator of byte chunks (for aws-chunked decoding)."""

    def __init__(self, it):
        self.it, self.b = iter(it), bytearray()

    def _fill(self):
        try:
            self.b += next(self.it)
            return True
        except StopIteration:
            return False

    def readline(self):
        while True:
            i = self.b.find(b"\r\n")
            if i >= 0:
                line = bytes(self.b[:i])
                del self.b[:i + 2]
                return line
            if not self._fill():
                line = bytes(self.b)
                self.b.clear()
                return line

    def read_upto(self, n):
        """Yield exactly n bytes (fewer on EOF)."""
        while n > 0:
            if not self.b and not self._fill():
                return
            take = bytes(self.b[:n])
            del self.b[:len(take)]
            n -= len(take)
            yield take

    def skip_crlf(self):
        while len(self.b) < 2 and self._fill():
            pass
        if self.b[:2] == b"\r\n":
            del self.b[:2]


def decode_aws_chunked(raw):
    """`{hex};chunk-signature=..\\r\\n data \\r\\n ... 0;chunk-signature=..\\r\\n trailers \\r\\n` -> payload."""
    buf = _Buf(raw)
    while True:
        line = buf.readline()
        if not line:
            return
        try:
            size = int(line.split(b";", 1)[0].strip(), 16)
        except ValueError:
            return
        if size == 0:
            return  # trailer (checksum, trailer signature) is ignored
        for piece in buf.read_upto(size):
            yield piece
        buf.skip_crlf()


class Req:
    """One HTTP request. `body()` yields the HTTP-framed payload (Content-Length or chunked);
    an `aws-chunked` Content-Encoding is left for the S3 code to decode."""

    def __init__(self, handler, method, path, query, headers, fake):
        self.h, self.method, self.path, self.query, self.headers = handler, method, path, query, headers
        self.fake = fake
        self.info = {}
        self._it = None
        self.done = False
        self.abandon = False

    def _send_continue(self):
        if getattr(self.h, "_expect", False):
            self.h._expect = False
            self.h.wfile.write(b"HTTP/1.1 100 Continue\r\n\r\n")
            self.h.wfile.flush()

    def _frames(self, chunk):
        rfile = self.h.rfile
        te = self.headers.get("transfer-encoding", "").lower()
        if "chunked" in te:
            while True:
                line = rfile.readline(65537)
                if not line:
                    raise ConnectionError("client closed during chunked body")
                try:
                    n = int(line.split(b";", 1)[0].strip(), 16)
                except ValueError:
                    raise ConnectionError("bad chunk size")
                if n == 0:
                    while True:
                        t = rfile.readline(65537)
                        if t in (b"\r\n", b"\n", b""):
                            break
                    break
                left = n
                while left > 0:
                    d = rfile.read1(min(chunk, left))
                    if not d:
                        raise ConnectionError("client closed during chunk")
                    left -= len(d)
                    self.fake._count_in(len(d))
                    yield d
                rfile.readline(65537)
        else:
            try:
                left = int(self.headers.get("content-length", "0") or 0)
            except ValueError:
                left = 0
            while left > 0:
                d = rfile.read1(min(chunk, left))
                if not d:
                    raise ConnectionError("client closed during body")
                left -= len(d)
                self.fake._count_in(len(d))
                yield d
        self.done = True

    def body(self, chunk=65536):
        if self._it is None:
            self._send_continue()
            self._it = self._frames(chunk)
        return self._it

    def has_body(self):
        return ("chunked" in self.headers.get("transfer-encoding", "").lower()
                or int(self.headers.get("content-length", "0") or 0) > 0)

    def finish(self):
        """Consume what the handler left unread so the keep-alive connection stays framed."""
        if self.done or self.abandon or not self.has_body():
            return
        if getattr(self.h, "_expect", False):  # client waits for 100-continue: never sent, so just close
            self.h.close_connection = True
            return
        try:
            for _ in self.body(1 << 20):
                pass
        except Exception:  # noqa: BLE001
            self.h.close_connection = True


# --------------------------------------------------------------------------- HTTP server

class _Server(ThreadingHTTPServer):
    daemon_threads = True
    allow_reuse_address = True
    request_queue_size = 512

    def handle_error(self, request, client_address):  # silent: nothing may reach stderr
        pass


class _Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    server_version = "FakeAws/1"
    sys_version = ""

    def log_message(self, *a, **k):  # the fake logs nothing per request
        pass

    def log_error(self, *a, **k):
        pass

    def setup(self):
        BaseHTTPRequestHandler.setup(self)
        self._expect = False
        self.server.conns.add(self.connection)

    def finish(self):
        try:
            BaseHTTPRequestHandler.finish(self)
        finally:
            self.server.conns.discard(self.connection)

    def handle_expect_100(self):  # answered on the first body read instead (see Req.body)
        self._expect = True
        return True

    def _serve(self):
        try:
            self.server.fake._handle_http(self)
        except Exception:  # noqa: BLE001
            self.close_connection = True

    do_GET = do_HEAD = do_PUT = do_POST = do_DELETE = do_OPTIONS = do_PATCH = _serve

    def write_reply(self, reply, rid, head):
        hdrs = dict(reply.headers)
        hdrs.setdefault("x-amz-request-id", rid)
        body = reply.body
        is_bytes = isinstance(body, (bytes, bytearray))
        length = reply.length if reply.length is not None else (len(body) if is_bytes else None)
        self.send_response(reply.status)
        no_body = reply.status in (204, 304)
        if not no_body and length is not None:
            hdrs["Content-Length"] = str(length)
        elif not no_body and not head:
            hdrs["Connection"] = "close"
        for k, v in hdrs.items():
            self.send_header(k, v)
        self.end_headers()
        if head or no_body:
            if not is_bytes and hasattr(body, "close"):
                body.close()
            return
        if is_bytes:
            self.wfile.write(bytes(body))
            return
        trunc = reply.truncate_at if reply.status in (200, 206) else None
        sent = 0
        try:
            for chunk in body:
                if trunc is not None:
                    room = trunc - sent
                    if room <= 0:
                        break
                    chunk = chunk[:room]
                self.wfile.write(chunk)
                sent += len(chunk)
                if trunc is not None and sent >= trunc:
                    break
        finally:
            if hasattr(body, "close"):
                body.close()
        if trunc is not None and (length is None or sent < length):
            self.close_connection = True
            try:
                self.wfile.flush()
                self.connection.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass


# --------------------------------------------------------------------------- helpers

_CRED = re.compile(r"Credential=([^/,\s]+)/(\d{8})/([^/,\s]+)/([^/,\s]+)/aws4_request")


def _parse_scope(headers, query):
    auth = headers.get("authorization")
    if auth:
        if not auth.startswith("AWS4-HMAC-SHA256"):
            return "malformed", None, None
        m = _CRED.search(auth)
        if not m:
            return "malformed", None, None
        return "ok", m.group(3), m.group(4)
    cred = query.get("X-Amz-Credential")
    if cred:
        parts = cred.split("/")
        if len(parts) >= 4:
            return "ok", parts[2], parts[3]
        return "malformed", None, None
    return "missing", None, None


def _norm_etag(s):
    return _xunesc(s.strip()).strip('"').lstrip("W/").strip('"')


def _http_date(ts):
    return email.utils.formatdate(ts, usegmt=True)


def _iso(ts):
    return time.strftime("%Y-%m-%dT%H:%M:%S.000Z", time.gmtime(ts))


def s3_classify(req):
    """-> (op, params) for a path-style S3 request."""
    q, m, hd = req.query, req.method, req.headers
    segs = req.path.lstrip("/").split("/", 1)
    bucket = segs[0]
    key = segs[1] if len(segs) > 1 else ""
    uid = q.get("uploadId")
    if not bucket:
        op = "ListBuckets" if m == "GET" else "Unknown"
    elif not key:
        if m == "HEAD":
            op = "HeadBucket"
        elif m == "GET":
            op = "ListMultipartUploads" if "uploads" in q else "ListObjectsV2"
        elif m == "PUT":
            op = "CreateBucket"
        elif m == "DELETE":
            op = "DeleteBucket"
        elif m == "POST" and "delete" in q:
            op = "DeleteObjects"
        else:
            op = "Unknown"
    elif m == "PUT":
        if "partNumber" in q and uid:
            op = "UploadPart"
        elif "x-amz-copy-source" in hd:
            op = "CopyObject"
        else:
            op = "PutObject"
    elif m == "POST":
        op = "CreateMultipartUpload" if "uploads" in q else ("CompleteMultipartUpload" if uid else "Unknown")
    elif m == "DELETE":
        op = "AbortMultipartUpload" if uid else "DeleteObject"
    elif m == "GET":
        op = "ListParts" if uid else "GetObject"
    elif m == "HEAD":
        op = "HeadObject"
    else:
        op = "Unknown"
    meta = {k[len("x-amz-meta-"):]: v for k, v in hd.items() if k.startswith("x-amz-meta-")}
    try:
        pn = int(q["partNumber"]) if "partNumber" in q else None
    except ValueError:
        pn = q["partNumber"]
    try:
        cl = int(hd["content-length"]) if "content-length" in hd else None
    except ValueError:
        cl = None
    params = {"upload_id": uid, "part_number": pn, "content_length": cl, "metadata": meta,
              "if_none_match": hd.get("if-none-match"), "range": hd.get("range")}
    if "x-amz-copy-source" in hd:
        params["copy_source"] = hd["x-amz-copy-source"]
    for qk, pk in (("prefix", "prefix"), ("continuation-token", "continuation_token"),
                   ("max-keys", "max_keys"), ("delimiter", "delimiter")):
        if qk in q:
            params[pk] = q[qk]
    return op, params, bucket, key


# --------------------------------------------------------------------------- the fake

class FakeAws:
    def __init__(self, buckets=None, forbidden_buckets=(), ssm_rps=40, min_part_size=5 * 1024 * 1024):
        self.buckets = set(buckets or ())
        self.forbidden = set(forbidden_buckets or ())
        self.ssm_rps = ssm_rps
        self.min_part_size = int(min_part_size)
        self.ops = []
        self.objects = {}   # "bucket/key" -> Obj
        self.params = {}    # name -> Param
        self.uploads = {}   # upload id -> Upload
        self._faults = []
        self._lock = threading.RLock()
        self._seq = 0
        self._fault_seq = 0
        self._files = itertools.count(1)
        self._window = collections.deque()
        self._inflight = 0
        self._stats = {"max_inflight_parts": 0, "max_part_size": 0, "bytes_in": 0, "ssm_throttled": 0}
        self._hang = threading.Condition()
        self._hang_gen = 0
        self._stopped = False
        self._tmp = tempfile.mkdtemp(prefix="fake-aws-")
        self._server = None
        self._thread = None
        self.url = None

    # ---- lifecycle
    def start(self, port=0, host="127.0.0.1"):
        srv = _Server((host, port), _Handler)
        srv.fake = self
        srv.conns = set()
        self._server = srv
        self.url = "http://127.0.0.1:%d" % srv.server_address[1]
        self._thread = threading.Thread(target=srv.serve_forever, kwargs={"poll_interval": 0.05}, daemon=True)
        self._thread.start()
        return self.url

    def serve_forever(self, port=0):
        self.start(port)
        self._thread.join()

    def stop(self):
        self._stopped = True
        self.release_hangs()
        srv, self._server = self._server, None
        if srv is not None:
            try:
                srv.shutdown()
            except Exception:  # noqa: BLE001
                pass
            for c in list(srv.conns):
                try:
                    c.shutdown(socket.SHUT_RDWR)
                except OSError:
                    pass
            try:
                srv.server_close()
            except Exception:  # noqa: BLE001
                pass
        shutil.rmtree(self._tmp, ignore_errors=True)

    # ---- state API
    def fault(self, service, op="*", kind="throttle", *, match=None, count=None, after=0, status=None,
              code=None, retry_after=None, delay_ms=None, at_byte=None):
        kind = {"500": "http500", "error": "http500", "slowdown": "throttle", "throttling": "throttle"}.get(kind, kind)
        if kind not in ("throttle", "http500", "status", "hang", "delay", "truncate"):
            raise ValueError("unknown fault kind %r" % (kind,))
        if service not in ("s3", "ssm", "*"):
            raise ValueError("unknown service %r" % (service,))
        if kind == "status" and status is None:
            raise ValueError("kind=status needs status")
        with self._lock:
            self._fault_seq += 1
            fid = "fault-%d" % self._fault_seq
            self._faults.append({"id": fid, "service": service, "op": op or "*", "match": match, "kind": kind,
                                 "count": count, "after": int(after or 0), "status": status, "code": code,
                                 "retry_after": retry_after, "delay_ms": delay_ms, "at_byte": at_byte,
                                 "skipped": 0, "fired": 0})
        return fid

    def clear_faults(self):
        with self._lock:
            self._faults.clear()

    def release_hangs(self):
        with self._hang:
            self._hang_gen += 1
            self._hang.notify_all()

    def reset(self):
        self.release_hangs()
        with self._lock:
            self._faults.clear()
            self.ops.clear()
            self.params.clear()
            self.uploads.clear()
            self.objects.clear()
            self._window.clear()
            self._inflight = 0
            self._stats.update(max_inflight_parts=0, max_part_size=0, bytes_in=0, ssm_throttled=0)
        shutil.rmtree(self._tmp, ignore_errors=True)
        os.makedirs(self._tmp, exist_ok=True)

    def stats(self):
        with self._lock:
            s = dict(self._stats)
            s["inflight_parts"] = self._inflight
            return s

    def _count_in(self, n):
        with self._lock:
            self._stats["bytes_in"] += n

    def _newpath(self):
        return os.path.join(self._tmp, "f%d" % next(self._files))

    def object_bytes(self, key):
        with self._lock:
            o = self.objects[key]
        with open(o.data_path, "rb") as f:
            return f.read()

    def put_object(self, bucket, key, data, meta=None, content_type="binary/octet-stream"):
        if isinstance(data, str):
            data = data.encode()
        path = self._newpath()
        with open(path, "wb") as f:
            f.write(data)
        md5 = hashlib.md5(data).hexdigest()
        obj = Obj(path, len(data), md5, meta, content_type, time.time(), hashlib.sha256(data).hexdigest())
        with self._lock:
            self.buckets.add(bucket)
            old = self.objects.get("%s/%s" % (bucket, key))
            self.objects["%s/%s" % (bucket, key)] = obj
        if old:
            self._unlink(old.data_path)
        return obj

    def put_parameter(self, name, value, type="String", tier="Standard", overwrite=True):
        with self._lock:
            cur = self.params.get(name)
            if cur is not None and not overwrite:
                raise KeyError(name)
            p = Param(name, value, type, tier, (cur.version + 1) if cur else 1)
            self.params[name] = p
            return p

    @staticmethod
    def _unlink(path):
        try:
            os.unlink(path)
        except OSError:
            pass

    # ---- fault engine
    def _match_fault(self, service, op, target):
        with self._lock:
            for f in list(self._faults):
                if f["service"] not in (service, "*") or f["op"] not in (op, "*"):
                    continue
                if f["match"] and f["match"] not in (target or ""):
                    continue
                if f["skipped"] < f["after"]:
                    f["skipped"] += 1
                    continue
                f["fired"] += 1
                if f["count"] is not None and f["fired"] >= f["count"]:
                    self._faults.remove(f)
                return dict(f)
        return None

    def _hang_wait(self, secs):
        end = None if not secs else time.monotonic() + secs
        with self._hang:
            gen = self._hang_gen
            while self._hang_gen == gen and not self._stopped:
                left = None if end is None else end - time.monotonic()
                if left is not None and left <= 0:
                    break
                self._hang.wait(left)

    # ---- HTTP entry
    def _handle_http(self, h):
        sp = urlsplit(h.path)
        path = unquote(sp.path)
        query = {}
        for k, v in parse_qsl(sp.query, keep_blank_values=True):
            query.setdefault(k, v)
        headers = {}
        for k, v in h.headers.items():
            lk = k.lower()
            headers[lk] = headers[lk] + ", " + v if lk in headers else v
        if path == "/__fake" or path.startswith("/__fake/"):
            return self._control(h, path[len("/__fake"):].strip("/"), query)
        req = Req(h, h.command, path, query, headers, self)
        service = "ssm" if "x-amz-target" in headers else "s3"
        rid = uuid.uuid4().hex[:16].upper()
        rec = {"seq": 0, "t": time.monotonic(), "service": service, "op": None, "method": h.command,
               "path": path, "bucket": None, "key": None, "query": dict(query), "headers": dict(headers),
               "params": None, "body_len": 0, "body_sha256": None, "region": None, "status": None,
               "error_code": None, "fault": None, "throttled": False}
        with self._lock:
            self._seq += 1
            rec["seq"] = self._seq
            self.ops.append(rec)
        try:
            reply = self._process(h, req, rec, service)
        except AwsError as e:
            reply = self._render_error(service, e, h.command == "HEAD", rid)
        except (ConnectionError, socket.timeout, OSError):
            rec["status"] = 0
            rec["error_code"] = "ClientDisconnect"
            h.close_connection = True
            return
        except Exception:  # noqa: BLE001
            reply = self._render_error(service, AwsError(500, "InternalError" if service == "s3"
                                                         else "InternalServerError", "internal error"),
                                       h.command == "HEAD", rid)
        if reply is None:  # hang: no response, connection dropped
            h.close_connection = True
            return
        rec["status"] = reply.status
        rec["error_code"] = reply.error_code
        rec["body_len"] = req.info.get("body_len", rec["body_len"])
        rec["body_sha256"] = req.info.get("body_sha256")
        try:
            h.write_reply(reply, rid, h.command == "HEAD")
        finally:
            req.finish()

    # ---- errors
    def _render_error(self, service, e, head, rid):
        hdrs = dict(e.headers)
        if service == "ssm":
            hdrs["Content-Type"] = "application/x-amz-json-1.1"
            hdrs["x-amzn-ErrorType"] = e.code
            body = json.dumps({"__type": e.code, "message": e.message}).encode()
        else:
            hdrs["Content-Type"] = "application/xml"
            body = ('<?xml version="1.0" encoding="UTF-8"?>\n<Error><Code>%s</Code><Message>%s</Message>%s'
                    '<RequestId>%s</RequestId><HostId>fake</HostId></Error>'
                    % (_xesc(e.code), _xesc(e.message), e.extra, rid)).encode()
        return Reply(e.status, hdrs, body, error_code=e.code)

    @staticmethod
    def _fault_error(service, f):
        kind = f["kind"]
        hdrs = {}
        if f.get("retry_after") is not None:
            hdrs["Retry-After"] = str(f["retry_after"])
        if kind == "throttle":
            return (AwsError(503, "SlowDown", "Please reduce your request rate.", hdrs) if service == "s3"
                    else AwsError(400, "ThrottlingException", "Rate exceeded", hdrs))
        if kind == "http500":
            return (AwsError(500, "InternalError", "We encountered an internal error. Please try again.", hdrs)
                    if service == "s3" else AwsError(500, "InternalServerError", "Internal server error", hdrs))
        code = f.get("code") or ("AccessDenied" if f["status"] == 403 else "Error")
        return AwsError(int(f["status"]), code, "Injected fault", hdrs)

    # ---- request processing
    def _process(self, h, req, rec, service):
        hd, q = req.headers, req.query
        if service == "ssm":
            tgt = hd.get("x-amz-target", "")
            op = tgt.split(".", 1)[1] if "." in tgt else tgt
            params, bucket, key = None, None, None
        else:
            op, params, bucket, key = s3_classify(req)
        rec.update(op=op, bucket=bucket, key=key, params=params)
        state, region, _svc = _parse_scope(hd, q)
        if state == "missing":
            raise AwsError(403, "MissingAuthenticationToken" if service == "ssm" else "AccessDenied",
                           "Missing Authentication Token" if service == "ssm" else "Access Denied")
        if state == "malformed":
            raise AwsError(403 if service == "ssm" else 400,
                           "IncompleteSignature" if service == "ssm" else "AuthorizationHeaderMalformed",
                           "The authorization header is malformed.")
        rec["region"] = region
        target = None
        if service == "ssm":
            raw = b"".join(req.body())
            if len(raw) > MAX_SSM_BODY:
                raise AwsError(400, "ValidationException", "request too large")
            rec["body_len"] = len(raw)
            try:
                params = json.loads(raw.decode("utf-8") or "{}")
                if not isinstance(params, dict):
                    raise ValueError
            except ValueError:
                raise AwsError(400, "SerializationException", "Start of structure or map found where not expected.")
            rec["params"] = params
            target = params.get("Name") or params.get("Path") or " ".join(
                n for n in (params.get("Names") or []) if isinstance(n, str))
        else:
            target = "%s/%s" % (bucket, key)
        truncate = None
        f = self._match_fault(service, op, target)
        if f:
            rec["fault"] = f["id"]
            k = f["kind"]
            if k == "hang":
                req.abandon = True
                self._hang_wait((f["delay_ms"] or 0) / 1000.0)
                rec["status"] = 0
                rec["error_code"] = "Hang"
                return None
            if k == "delay":
                time.sleep((f["delay_ms"] or 0) / 1000.0)
            elif k == "truncate":
                truncate = int(f["at_byte"] or 0)
            else:
                raise self._fault_error(service, f)
        if service == "ssm":
            if self.ssm_rps:
                now = time.monotonic()
                limited = False
                with self._lock:
                    w = self._window
                    while w and now - w[0] >= 1.0:
                        w.popleft()
                    if len(w) >= self.ssm_rps:
                        limited = True
                        self._stats["ssm_throttled"] += 1
                    else:
                        w.append(now)
                if limited:
                    rec["throttled"] = True
                    raise AwsError(400, "ThrottlingException", "Rate exceeded")
            return self._ssm_handle(rec, op, params, region)
        if op == "UploadPart":
            with self._lock:
                self._inflight += 1
                self._stats["max_inflight_parts"] = max(self._stats["max_inflight_parts"], self._inflight)
            try:
                reply = self._s3_handle(req, rec, op, params, bucket, key, region)
            finally:
                with self._lock:
                    self._inflight -= 1
        else:
            reply = self._s3_handle(req, rec, op, params, bucket, key, region)
        reply.truncate_at = truncate
        return reply

    # ---- S3
    def _s3_handle(self, req, rec, op, p, bucket, key, region):
        if bucket:
            if bucket in self.forbidden:
                raise AwsError(403, "AccessDenied", "Access Denied")
            if bucket not in self.buckets and op != "CreateBucket":
                raise AwsError(404, "NoSuchBucket", "The specified bucket does not exist",
                               extra="<BucketName>%s</BucketName>" % _xesc(bucket))
        fn = getattr(self, "_s3_" + op, None)
        if fn is None:
            raise AwsError(501, "NotImplemented", "A header you provided implies functionality that is not implemented")
        return fn(req, rec, p, bucket, key, region)

    def _xml(self, body, status=200, headers=None):
        h = {"Content-Type": "application/xml"}
        h.update(headers or {})
        return Reply(status, h, ('<?xml version="1.0" encoding="UTF-8"?>\n' + body).encode())

    def _decoded_body(self, req):
        enc = req.headers.get("content-encoding", "").lower()
        raw = req.body(256 * 1024)
        if "aws-chunked" in enc or req.headers.get("x-amz-content-sha256", "").startswith("STREAMING-"):
            return decode_aws_chunked(raw)
        return raw

    def _spool(self, req):
        """Stream the (decoded) body to a temp file, hashing on the way. -> (path, size, md5, sha|None)"""
        declared = req.headers.get("x-amz-decoded-content-length") or req.headers.get("content-length")
        try:
            declared = int(declared) if declared is not None else None
        except ValueError:
            declared = None
        sha = hashlib.sha256() if (declared is None or declared <= SHA_BODY_CAP) else None
        md5 = hashlib.md5()
        path = self._newpath()
        size = 0
        try:
            with open(path, "wb") as f:
                for chunk in self._decoded_body(req):
                    f.write(chunk)
                    md5.update(chunk)
                    if sha is not None:
                        sha.update(chunk)
                    size += len(chunk)
        except BaseException:
            self._unlink(path)
            raise
        req.info["body_len"] = size
        if sha is not None:
            req.info["body_sha256"] = sha.hexdigest()
        return path, size, md5, sha

    def _s3_HeadBucket(self, req, rec, p, bucket, key, region):
        return Reply(200, {"x-amz-bucket-region": region or "us-east-1"})

    def _s3_CreateBucket(self, req, rec, p, bucket, key, region):
        with self._lock:
            self.buckets.add(bucket)
        return Reply(200, {"Location": "/" + bucket})

    def _s3_ListBuckets(self, req, rec, p, bucket, key, region):
        items = "".join("<Bucket><Name>%s</Name></Bucket>" % _xesc(b) for b in sorted(self.buckets))
        return self._xml("<ListAllMyBucketsResult><Buckets>%s</Buckets></ListAllMyBucketsResult>" % items)

    def _s3_ListObjectsV2(self, req, rec, p, bucket, key, region):
        q = req.query
        prefix = q.get("prefix", "")
        delim = q.get("delimiter", "")
        try:
            maxk = max(1, min(1000, int(q.get("max-keys", "1000"))))
        except ValueError:
            maxk = 1000
        after = q.get("continuation-token") or q.get("start-after") or ""
        pre = bucket + "/"
        with self._lock:
            keys = sorted(k[len(pre):] for k in self.objects if k.startswith(pre + prefix))
            infos = {k: self.objects[pre + k] for k in keys}
        contents, commons, truncated, last = [], [], False, None
        seen_common = set()
        for k in keys:
            if after and k <= after:
                continue
            if delim:
                rest = k[len(prefix):]
                i = rest.find(delim)
                if i >= 0:
                    cp = prefix + rest[:i + len(delim)]
                    if cp in seen_common:
                        continue
                    seen_common.add(cp)
                    commons.append(cp)
                    last = k
                    continue
            if len(contents) + len(commons) >= maxk:
                truncated = True
                break
            o = infos[k]
            contents.append("<Contents><Key>%s</Key><LastModified>%s</LastModified><ETag>&quot;%s&quot;</ETag>"
                            "<Size>%d</Size><StorageClass>STANDARD</StorageClass></Contents>"
                            % (_xesc(k), _iso(o.created), o.etag, o.size))
            last = k
        out = ("<ListBucketResult><Name>%s</Name><Prefix>%s</Prefix><KeyCount>%d</KeyCount><MaxKeys>%d</MaxKeys>"
               "<IsTruncated>%s</IsTruncated>%s%s%s</ListBucketResult>"
               % (_xesc(bucket), _xesc(prefix), len(contents) + len(commons), maxk, "true" if truncated else "false",
                  ("<NextContinuationToken>%s</NextContinuationToken>" % _xesc(last)) if truncated and last else "",
                  "".join(contents),
                  "".join("<CommonPrefixes><Prefix>%s</Prefix></CommonPrefixes>" % _xesc(c) for c in commons)))
        return self._xml(out)

    def _s3_PutObject(self, req, rec, p, bucket, key, region):
        full = "%s/%s" % (bucket, key)
        inm = req.headers.get("if-none-match")
        im = req.headers.get("if-match")

        def check(cur):
            if inm is not None:
                if inm.strip() == "*":
                    if cur is not None:
                        raise AwsError(412, "PreconditionFailed",
                                       "At least one of the pre-conditions you specified did not hold",
                                       extra="<Condition>If-None-Match</Condition>")
                elif cur is not None and _norm_etag(inm) == cur.etag:
                    raise AwsError(412, "PreconditionFailed",
                                   "At least one of the pre-conditions you specified did not hold")
            if im is not None:
                if cur is None or (im.strip() != "*" and _norm_etag(im) != cur.etag):
                    raise AwsError(412, "PreconditionFailed",
                                   "At least one of the pre-conditions you specified did not hold")

        with self._lock:
            check(self.objects.get(full))
        path, size, md5, sha = self._spool(req)
        etag = md5.hexdigest()
        obj = Obj(path, size, etag, p["metadata"], req.headers.get("content-type", "binary/octet-stream"),
                  time.time(), sha.hexdigest() if sha is not None else None)
        with self._lock:
            try:
                check(self.objects.get(full))
            except AwsError:
                self._unlink(path)
                raise
            old = self.objects.get(full)
            self.objects[full] = obj
        if old:
            self._unlink(old.data_path)
        return Reply(200, {"ETag": '"%s"' % etag})

    def _s3_DeleteObject(self, req, rec, p, bucket, key, region):
        with self._lock:
            old = self.objects.pop("%s/%s" % (bucket, key), None)
        if old:
            self._unlink(old.data_path)
        return Reply(204)

    def _s3_CreateMultipartUpload(self, req, rec, p, bucket, key, region):
        uid = uuid.uuid4().hex + uuid.uuid4().hex[:8]
        up = Upload(uid, bucket, key, p["metadata"], req.headers.get("content-type", "binary/octet-stream"))
        with self._lock:
            self.uploads[uid] = up
        return self._xml("<InitiateMultipartUploadResult><Bucket>%s</Bucket><Key>%s</Key><UploadId>%s</UploadId>"
                         "</InitiateMultipartUploadResult>" % (_xesc(bucket), _xesc(key), uid))

    def _upload(self, p, bucket, key):
        with self._lock:
            up = self.uploads.get(p.get("upload_id"))
        if up is None or up.bucket != bucket or up.key != key:
            raise AwsError(404, "NoSuchUpload", "The specified multipart upload does not exist. The upload ID might "
                           "be invalid, or the multipart upload might have been aborted or completed.",
                           extra="<UploadId>%s</UploadId>" % _xesc(str(p.get("upload_id"))))
        return up

    def _s3_UploadPart(self, req, rec, p, bucket, key, region):
        up = self._upload(p, bucket, key)
        n = p["part_number"]
        if not isinstance(n, int) or not 1 <= n <= 10000:
            raise AwsError(400, "InvalidArgument", "Part number must be an integer between 1 and 10000, inclusive")
        path, size, md5, _sha = self._spool(req)
        with self._lock:
            self._stats["max_part_size"] = max(self._stats["max_part_size"], size)
            if up.upload_id not in self.uploads:  # aborted or completed while the body was in flight
                self._unlink(path)
                raise AwsError(404, "NoSuchUpload", "The specified multipart upload does not exist.")
            old = up.parts.get(n)
            up.parts[n] = Part(path, size, md5)
        if old:
            self._unlink(old.path)
        return Reply(200, {"ETag": '"%s"' % md5.hexdigest()})

    def _s3_AbortMultipartUpload(self, req, rec, p, bucket, key, region):
        up = self._upload(p, bucket, key)
        with self._lock:
            self.uploads.pop(up.upload_id, None)
            parts = list(up.parts.values())
            up.parts = {}
        for pt in parts:
            self._unlink(pt.path)
        return Reply(204)

    def _s3_ListParts(self, req, rec, p, bucket, key, region):
        up = self._upload(p, bucket, key)
        with self._lock:
            items = sorted(up.parts.items())
        body = "".join("<Part><PartNumber>%d</PartNumber><ETag>&quot;%s&quot;</ETag><Size>%d</Size></Part>"
                       % (n, pt.etag, pt.size) for n, pt in items)
        return self._xml("<ListPartsResult><Bucket>%s</Bucket><Key>%s</Key><UploadId>%s</UploadId>%s"
                         "<IsTruncated>false</IsTruncated></ListPartsResult>"
                         % (_xesc(bucket), _xesc(key), up.upload_id, body))

    def _s3_CompleteMultipartUpload(self, req, rec, p, bucket, key, region):
        up = self._upload(p, bucket, key)
        raw = b"".join(self._decoded_body(req))
        req.info["body_len"] = len(raw)
        req.info["body_sha256"] = hashlib.sha256(raw).hexdigest()
        listed = []
        for blk in re.findall(rb"<Part>(.*?)</Part>", raw, re.S):
            mn = re.search(rb"<PartNumber>\s*(\d+)\s*</PartNumber>", blk)
            me = re.search(rb"<ETag>(.*?)</ETag>", blk, re.S)
            if not mn:
                raise AwsError(400, "MalformedXML", "The XML you provided was not well-formed or did not validate "
                               "against our published schema")
            listed.append((int(mn.group(1)), _norm_etag(me.group(1).decode("utf-8", "replace")) if me else ""))
        if not listed:
            raise AwsError(400, "MalformedXML", "The XML you provided was not well-formed or did not validate "
                           "against our published schema")
        nums = [n for n, _ in listed]
        if nums != sorted(set(nums)):
            raise AwsError(400, "InvalidPartOrder", "The list of parts was not in ascending order. Parts must be "
                           "ordered by part number.")
        with self._lock:
            parts = []
            for n, et in listed:
                pt = up.parts.get(n)
                if pt is None or pt.etag != et:
                    raise AwsError(400, "InvalidPart", "One or more of the specified parts could not be found. The "
                                   "part might not have been uploaded, or the specified entity tag might not have "
                                   "matched the part's entity tag.")
                parts.append(pt)
            for pt in parts[:-1]:
                if pt.size < self.min_part_size:
                    raise AwsError(400, "EntityTooSmall", "Your proposed upload is smaller than the minimum allowed "
                                   "object size.", extra="<ProposedSize>%d</ProposedSize><MinSizeAllowed>%d"
                                   "</MinSizeAllowed>" % (pt.size, self.min_part_size))
            if self.uploads.get(up.upload_id) is not up:
                raise AwsError(404, "NoSuchUpload", "The specified multipart upload does not exist.")
            del self.uploads[up.upload_id]
            up.parts = {}
        dst = self._newpath()
        if len(parts) == 1:
            os.replace(parts[0].path, dst)
        else:
            with open(dst, "wb") as out:
                for pt in parts:
                    with open(pt.path, "rb") as f:
                        shutil.copyfileobj(f, out, 8 * MIB)
                    self._unlink(pt.path)
        md = hashlib.md5(b"".join(bytes.fromhex(pt.etag) for pt in parts)).hexdigest()
        etag = "%s-%d" % (md, len(parts))
        obj = Obj(dst, sum(pt.size for pt in parts), etag, up.meta, up.content_type, time.time())  # sha256 is lazy
        full = "%s/%s" % (bucket, key)
        with self._lock:
            old = self.objects.get(full)
            self.objects[full] = obj
        if old:
            self._unlink(old.data_path)
        return self._xml("<CompleteMultipartUploadResult><Location>%s/%s/%s</Location><Bucket>%s</Bucket>"
                         "<Key>%s</Key><ETag>&quot;%s&quot;</ETag></CompleteMultipartUploadResult>"
                         % (self.url or "", _xesc(bucket), _xesc(key), _xesc(bucket), _xesc(key), etag))

    def _obj_headers(self, o):
        h = {"ETag": '"%s"' % o.etag, "Accept-Ranges": "bytes", "Last-Modified": _http_date(o.created),
             "Content-Type": o.content_type}
        for k, v in o.meta.items():
            h["x-amz-meta-" + k] = v
        return h

    def _s3_GetObject(self, req, rec, p, bucket, key, region):
        full = "%s/%s" % (bucket, key)
        with self._lock:
            o = self.objects.get(full)
        if o is None:
            raise AwsError(404, "NoSuchKey", "The specified key does not exist.",
                           extra="<Key>%s</Key>" % _xesc(key))
        hd = req.headers
        inm, im = hd.get("if-none-match"), hd.get("if-match")
        if im is not None and im.strip() != "*" and _norm_etag(im) != o.etag:
            raise AwsError(412, "PreconditionFailed", "At least one of the pre-conditions you specified did not hold")
        h = self._obj_headers(o)
        if inm is not None and (inm.strip() == "*" or _norm_etag(inm) == o.etag):
            return Reply(304, h)
        size = o.size
        start, end, status = 0, size - 1, 200
        rng = hd.get("range")
        if rng:
            m = re.match(r"^\s*bytes\s*=\s*(\d*)\s*-\s*(\d*)\s*$", rng)
            if m and (m.group(1) or m.group(2)):
                a, b = m.group(1), m.group(2)
                if a == "":
                    n = int(b)
                    if n == 0 or size == 0:
                        start = None
                    else:
                        start, end = max(0, size - n), size - 1
                else:
                    start = int(a)
                    end = min(int(b), size - 1) if b else size - 1
                    if start >= size or (b and int(b) < start):
                        start = None
                if start is None:
                    raise AwsError(416, "InvalidRange", "The requested range is not satisfiable",
                                   {"Content-Range": "bytes */%d" % size},
                                   extra="<ActualObjectSize>%d</ActualObjectSize><RangeRequested>%s</RangeRequested>"
                                   % (size, _xesc(rng)))
                status = 206
                h["Content-Range"] = "bytes %d-%d/%d" % (start, end, size)
        length = (end - start + 1) if size else 0
        f = open(o.data_path, "rb")  # pinned now, so a concurrent overwrite cannot change what this response sends

        def stream():
            try:
                f.seek(start)
                left = length
                while left > 0:
                    b = f.read(min(65536, left))
                    if not b:
                        break
                    left -= len(b)
                    yield b
            finally:
                f.close()

        if req.method == "HEAD":
            f.close()
            return Reply(status, h, b"", length=length)
        return Reply(status, h, stream(), length=length)

    _s3_HeadObject = _s3_GetObject


    # ---- SSM
    def _ssm_err(self, code, msg, status=400):
        return AwsError(status, code, msg)

    def _param_json(self, p, region):
        return {"Name": p.name, "Type": p.type, "Value": p.value, "Version": p.version,
                "LastModifiedDate": p.modified, "ARN": "arn:aws:ssm:%s:000000000000:parameter%s"
                % (region or "us-east-1", p.name), "DataType": "text"}

    def _ssm_reply(self, obj):
        return Reply(200, {"Content-Type": "application/x-amz-json-1.1"}, json.dumps(obj).encode())

    def _ssm_handle(self, rec, op, b, region):
        fn = getattr(self, "_ssm_" + op, None) if op and re.match(r"^[A-Za-z]+$", op) else None
        if fn is None:
            raise self._ssm_err("UnknownOperationException", "The requested operation is not supported.")
        return fn(b, region)

    def _ssm_name(self, b, field="Name"):
        n = b.get(field)
        if not isinstance(n, str) or not n:
            raise self._ssm_err("ValidationException", "%s is required." % field)
        return n

    def _ssm_PutParameter(self, b, region):
        name = self._ssm_name(b)
        if len(name) > 2048 or not name.startswith("/") or name.endswith("/") or "//" in name:
            raise self._ssm_err("ValidationException", "Parameter name is invalid: it must start with / and be a "
                                "valid hierarchy path.")
        value = b.get("Value")
        if not isinstance(value, str) or value == "":
            raise self._ssm_err("ValidationException", "Value is required.")
        typ = b.get("Type", "String")
        if typ not in ("String", "StringList", "SecureString"):
            raise self._ssm_err("ValidationException", "Type must be String, StringList or SecureString.")
        tier = b.get("Tier") or "Standard"
        if tier not in ("Standard", "Advanced", "Intelligent-Tiering"):
            raise self._ssm_err("ValidationException", "Invalid Tier.")
        limit = 4096 if tier == "Standard" else 8192
        if len(value.encode("utf-8")) > limit:
            raise self._ssm_err("ValidationException", "Standard tier parameters support a maximum parameter value "
                                "of 4096 characters." if limit == 4096 else "Value is too long.")
        overwrite = bool(b.get("Overwrite", False))
        with self._lock:
            cur = self.params.get(name)
            if cur is not None and not overwrite:
                raise self._ssm_err("ParameterAlreadyExists", "The parameter already exists. To overwrite this "
                                    "value, set the overwrite option in the request to true.")
            p = Param(name, value, typ, tier if cur is None else (tier if b.get("Tier") else cur.tier),
                      (cur.version + 1) if cur else 1, b.get("Tags"), b.get("Description"))
            self.params[name] = p
        return self._ssm_reply({"Version": p.version, "Tier": p.tier})

    def _ssm_GetParameter(self, b, region):
        name = self._ssm_name(b)
        with self._lock:
            p = self.params.get(name)
        if p is None:
            raise self._ssm_err("ParameterNotFound", "Parameter %s not found." % name)
        return self._ssm_reply({"Parameter": self._param_json(p, region)})

    def _ssm_GetParameters(self, b, region):
        names = b.get("Names")
        if not isinstance(names, list) or not names:
            raise self._ssm_err("ValidationException", "Names is required.")
        found, bad = [], []
        with self._lock:
            for n in names:
                p = self.params.get(n)
                (found if p else bad).append(self._param_json(p, region) if p else n)
        return self._ssm_reply({"Parameters": found, "InvalidParameters": bad})

    def _ssm_GetParametersByPath(self, b, region):
        path = self._ssm_name(b, "Path")
        if not path.startswith("/"):
            raise self._ssm_err("ValidationException", "The parameter path must start with /.")
        mx = b.get("MaxResults", 10)
        if not isinstance(mx, int) or not 1 <= mx <= 10:
            raise self._ssm_err("ValidationException", "MaxResults must be between 1 and 10.")
        recursive = bool(b.get("Recursive", False))
        pre = path.rstrip("/") + "/"
        token = b.get("NextToken")
        with self._lock:
            names = sorted(n for n in self.params if n.startswith(pre)
                           and (recursive or "/" not in n[len(pre):]))
            if token is not None:
                names = [n for n in names if n > str(token)]
            page, more = names[:mx], len(names) > mx
            out = {"Parameters": [self._param_json(self.params[n], region) for n in page]}
        if more:
            out["NextToken"] = page[-1]
        return self._ssm_reply(out)

    def _ssm_DeleteParameter(self, b, region):
        name = self._ssm_name(b)
        with self._lock:
            if self.params.pop(name, None) is None:
                raise self._ssm_err("ParameterNotFound", "Parameter %s not found." % name)
        return self._ssm_reply({})

    def _ssm_DeleteParameters(self, b, region):
        names = b.get("Names")
        if not isinstance(names, list) or not names:
            raise self._ssm_err("ValidationException", "Names is required.")
        done, bad = [], []
        with self._lock:
            for n in names:
                (done if self.params.pop(n, None) is not None else bad).append(n)
        return self._ssm_reply({"DeletedParameters": done, "InvalidParameters": bad})

    # ---- control API (/__fake/...), not recorded
    def _control(self, h, what, query):
        def send(status, obj):
            body = json.dumps(obj, default=str).encode()
            h.send_response(status)
            h.send_header("Content-Type", "application/json")
            h.send_header("Content-Length", str(len(body)))
            h.end_headers()
            if h.command != "HEAD":
                h.wfile.write(body)

        try:
            n = int(h.headers.get("Content-Length") or 0)
            raw = h.rfile.read(n) if n else b""
            body = json.loads(raw.decode("utf-8")) if raw.strip() else {}
        except Exception:  # noqa: BLE001
            return send(400, {"error": "body is not JSON"})
        if not isinstance(body, dict):
            return send(400, {"error": "body must be a JSON object"})
        m = h.command
        try:
            if what == "ops" and m == "GET":
                try:
                    since = int(query.get("since", "0"))
                except ValueError:
                    since = 0
                with self._lock:
                    return send(200, {"ops": [dict(o) for o in self.ops if o["seq"] > since]})
            if what == "state" and m == "GET":
                with self._lock:
                    return send(200, {
                        "buckets": sorted(self.buckets), "forbidden_buckets": sorted(self.forbidden),
                        "objects": {k: o.info() for k, o in self.objects.items()},
                        "params": {k: p.info() for k, p in self.params.items()},
                        "uploads": {u.upload_id: {"bucket": u.bucket, "key": u.key, "meta": u.meta,
                                                  "parts": {str(n): pt.size for n, pt in u.parts.items()}}
                                    for u in self.uploads.values()},
                        "faults": [dict(f) for f in self._faults],
                        "op_count": len(self.ops), "stats": self.stats()})
            if what == "stats" and m == "GET":
                return send(200, self.stats())
            if what == "fault" and m == "POST":
                return send(200, {"id": self.fault(**body)})
            if what == "clear" and m == "POST":
                self.clear_faults()
                return send(200, {"ok": True})
            if what == "release" and m == "POST":
                self.release_hangs()
                return send(200, {"ok": True})
            if what == "reset" and m == "POST":
                self.reset()
                return send(200, {"ok": True})
            if what == "seed" and m == "POST":
                return send(200, self._seed(body))
        except (TypeError, ValueError, KeyError) as e:
            return send(400, {"error": "%s: %s" % (type(e).__name__, e)})
        return send(404, {"error": "unknown control call %s /__fake/%s" % (m, what)})

    def _seed(self, body):
        out = {}
        o = body.get("object")
        if o is not None:
            bucket, key = o.get("bucket"), o.get("key")
            if not bucket and isinstance(key, str) and "/" in key:
                bucket, key = key.split("/", 1)
            if not bucket or not key:
                raise ValueError("object needs bucket and key")
            if "data_b64" in o:
                data = base64.b64decode(o["data_b64"])
            else:
                val = next((o[k] for k in ("data", "body", "content") if k in o), None)
                if val is None:
                    raise ValueError("object needs data, data_b64, body or content")
                data = base64.b64decode(val) if o.get("base64") else str(val).encode("utf-8")
            meta = {k.lower()[len("x-amz-meta-"):] if k.lower().startswith("x-amz-meta-") else k.lower(): v
                    for k, v in (o.get("meta") or o.get("metadata") or {}).items()}
            ob = self.put_object(bucket, key, data, meta, o.get("content_type") or "binary/octet-stream")
            out["object"] = {"key": "%s/%s" % (bucket, key), "size": ob.size, "etag": ob.etag}
        pm = body.get("param")
        if pm is not None:
            name = pm.get("name") or pm.get("Name")
            val = pm.get("value", pm.get("Value"))
            if not name or val is None:
                raise ValueError("param needs name and value")
            p = self.put_parameter(name, val, pm.get("type") or pm.get("Type") or "String",
                                   pm.get("tier") or pm.get("Tier") or "Standard")
            out["param"] = {"name": name, "version": p.version}
        if not out:
            raise ValueError("seed needs object or param")
        return out


# --------------------------------------------------------------------------- CLI

def _announce(line, gap=0.02, last_gap=0.2):
    """Write the LISTENING line to stdout one byte per pipe write, paced.

    Some readers select() on the pipe fd and then call read(1) on a *buffered* reader: the first
    read(1) would pull the whole line into the reader's buffer, the fd then stops polling readable
    and the reader waits forever for a newline it already holds. Pacing the bytes (and waiting
    longer before the final newline) makes every raw read return exactly one byte, so select()
    sees each byte arrive. stdout still carries exactly this one line; readline() readers are
    unaffected apart from well under a second of latency.
    """
    data = line.encode("ascii")
    try:
        sys.stdout.flush()
    except Exception:  # noqa: BLE001
        pass
    fd = sys.stdout.fileno()
    for i in range(len(data)):
        if i:
            time.sleep(last_gap if i == len(data) - 1 else gap)
        view = data[i:i + 1]
        while view:
            n = os.write(fd, view)
            view = view[n:]


def main(argv=None):
    ap = argparse.ArgumentParser(description="Fake AWS (S3 + SSM) for the checks")
    ap.add_argument("--bucket", action="append", default=[], help="bucket that exists (repeatable)")
    ap.add_argument("--forbidden", action="append", default=[], help="bucket that answers 403 (repeatable)")
    ap.add_argument("--ssm-rps", type=int, default=40, help="SSM calls per second before ThrottlingException (0 = off)")
    ap.add_argument("--min-part-size", type=int, default=5 * 1024 * 1024)
    ap.add_argument("--port", type=int, default=0)
    a = ap.parse_args(argv)
    fake = FakeAws(buckets=set(a.bucket), forbidden_buckets=set(a.forbidden),
                   ssm_rps=a.ssm_rps or None, min_part_size=a.min_part_size)
    url = fake.start(a.port)
    done = threading.Event()
    signal.signal(signal.SIGTERM, lambda *_: done.set())
    signal.signal(signal.SIGINT, lambda *_: done.set())
    _announce("LISTENING %s\n" % url)
    try:
        while not done.wait(0.5):
            pass
    finally:
        fake.stop()
    sys.stdout.flush()
    os._exit(0)


if __name__ == "__main__":
    main()
