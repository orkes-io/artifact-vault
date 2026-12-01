#!/usr/bin/env python3
"""gap-fake-aws: S3 fault injection (throttle, 500, explicit 404/403, after/count, truncate).

Drives .cc/checks/lib/fake_aws.py through its Python API with hand-signed raw requests.
Exits 0 on success; non-zero with a one-line reason otherwise.
"""
import http.client
import os
import re
import socket
import sys
import threading

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "lib"))

# Hard ceiling: the check can never hang.
_wd = threading.Timer(90, lambda: (sys.stderr.write("FAIL: check exceeded 90s\n"), os._exit(1)))
_wd.daemon = True
_wd.start()

AUTH = ("AWS4-HMAC-SHA256 Credential=AKTESTKEY/20260101/us-east-1/s3/aws4_request, "
        "SignedHeaders=host;x-amz-date, Signature=" + "0" * 64)


def fail(msg):
    sys.stderr.write("FAIL: " + msg + "\n")
    sys.stderr.flush()
    os._exit(1)


def expect(cond, msg):
    if not cond:
        fail(msg)


try:
    from fake_aws import FakeAws
except Exception as e:  # noqa
    fail("cannot import FakeAws from .cc/checks/lib/fake_aws.py: %r" % (e,))


def hostport(url):
    m = re.match(r"https?://([^:/]+):(\d+)", url)
    return m.group(1), int(m.group(2))


def req(url, method, path, body=None, headers=None):
    host, port = hostport(url)
    h = {"Authorization": AUTH, "x-amz-date": "20260101T000000Z"}
    h.update(headers or {})
    c = http.client.HTTPConnection(host, port, timeout=10)
    try:
        c.request(method, path, body=body, headers=h)
        r = c.getresponse()
        data = r.read() if method != "HEAD" else b""
        return r.status, {k.lower(): v for k, v in r.getheaders()}, data
    except Exception as e:  # noqa
        fail("%s %s raised %r" % (method, path, e))
    finally:
        c.close()


def new_upload(url, bucket, key):
    st, _, data = req(url, "POST", "/%s/%s?uploads" % (bucket, key), b"",
                      {"x-amz-meta-av-name": "n"})
    expect(st == 200, "CreateMultipartUpload answered %s, want 200" % st)
    m = re.search(rb"<UploadId>([^<]+)</UploadId>", data)
    expect(m is not None, "CreateMultipartUpload body has no UploadId")
    return m.group(1).decode()


def put_part(url, bucket, key, uid, n, payload=b"x" * 100):
    return req(url, "PUT", "/%s/%s?partNumber=%d&uploadId=%s" % (bucket, key, n, uid), payload)


def error_code(data):
    m = re.search(rb"<Code>([^<]+)</Code>", data)
    return m.group(1).decode() if m else None


def ops_named(fake, op):
    return [o for o in list(fake.ops) if o.get("op") == op]


fake = FakeAws(buckets={"b", "b1", "b2", "b3"}, forbidden_buckets=())
try:
    url = fake.start()

    # ---- Scenario: s3 throttle and 500 ------------------------------------
    tid = fake.fault("s3", op="UploadPart", kind="throttle")
    hid = fake.fault("s3", op="GetObject", kind="http500")
    fake.put_object("b", "obj", b"hello world")

    uid = new_upload(url, "b", "up1")  # CreateMultipartUpload must not be faulted
    st, hd, data = put_part(url, "b", "up1", uid, 1)
    expect(st == 503, "throttled UploadPart answered %s, want 503" % st)
    expect(error_code(data) == "SlowDown", "throttled UploadPart code %r, want SlowDown" % error_code(data))

    st, hd, data = req(url, "GET", "/b/obj")
    expect(st == 500, "http500 GetObject answered %s, want 500" % st)
    expect(error_code(data) == "InternalError", "http500 GetObject code %r, want InternalError" % error_code(data))

    up_ops = ops_named(fake, "UploadPart")
    expect(up_ops and up_ops[-1].get("fault") == tid and up_ops[-1].get("status") == 503,
           "UploadPart op not recorded with fault id %r and status 503: %r" % (tid, up_ops[-1:] ))
    go_ops = ops_named(fake, "GetObject")
    expect(go_ops and go_ops[-1].get("fault") == hid and go_ops[-1].get("status") == 500,
           "GetObject op not recorded with fault id %r and status 500: %r" % (hid, go_ops[-1:]))

    fake.clear_faults()
    st, _, data = req(url, "GET", "/b/obj")
    expect(st == 200 and data == b"hello world", "GetObject after clear_faults answered %s %r" % (st, data))

    # ---- Scenario: explicit 404 and 403 for a named bucket ------------------
    fake.reset()
    fake.fault("s3", op="HeadBucket", kind="status", match="b2", status=404, code="NoSuchBucket")
    fake.fault("s3", op="HeadBucket", kind="status", match="b3", status=403, code="AccessDenied")
    st1, _, _ = req(url, "HEAD", "/b1")
    st2, _, _ = req(url, "HEAD", "/b2")
    st3, _, _ = req(url, "HEAD", "/b3")
    expect(st1 == 200, "HEAD b1 (no fault) answered %s, want 200" % st1)
    expect(st2 == 404, "HEAD b2 answered %s, want faulted 404" % st2)
    expect(st3 == 403, "HEAD b3 answered %s, want faulted 403" % st3)
    hb = ops_named(fake, "HeadBucket")
    expect(len(hb) >= 3, "HeadBucket calls not all recorded: %d" % len(hb))
    expect(hb[0].get("fault") is None, "unfaulted HEAD b1 recorded a fault id")
    expect(hb[1].get("fault") is not None and hb[2].get("fault") is not None,
           "faulted HEADs not recorded with fault ids")

    # ---- Scenario: fault count and skip ---------------------------------------
    fake.reset()
    uid = new_upload(url, "b", "up2")
    fid = fake.fault("s3", op="UploadPart", kind="throttle", after=2, count=1)
    statuses = [put_part(url, "b", "up2", uid, n)[0] for n in range(1, 6)]
    expect(statuses == [200, 200, 503, 200, 200],
           "after=2,count=1 gave part statuses %r, want [200,200,503,200,200]" % (statuses,))
    faulted = [o for o in ops_named(fake, "UploadPart") if o.get("fault") == fid]
    expect(len(faulted) == 1, "fault fired %d times, want exactly 1" % len(faulted))
    st, _, _ = put_part(url, "b", "up2", uid, 6)
    expect(st == 200, "fault still active after count exhausted: part 6 answered %s" % st)

    # ---- Scenario: truncated get ------------------------------------------------
    fake.reset()
    fake.put_object("b", "big", bytes(range(256)) * 20)  # 5120 bytes
    size = 5120
    fake.fault("s3", op="GetObject", kind="truncate", at_byte=1000)
    host, port = hostport(url)
    s = socket.create_connection((host, port), timeout=10)
    s.settimeout(10)
    try:
        s.sendall(("GET /b/big HTTP/1.1\r\nHost: %s:%d\r\nAuthorization: %s\r\n"
                   "x-amz-date: 20260101T000000Z\r\n\r\n" % (host, port, AUTH)).encode())
        buf = b""
        while True:
            try:
                chunk = s.recv(65536)
            except socket.timeout:
                fail("truncated GetObject: connection not closed after the cut (timeout)")
            except ConnectionError:
                break
            if not chunk:
                break
            buf += chunk
    finally:
        s.close()
    expect(b"\r\n\r\n" in buf, "truncated GetObject: no complete headers received")
    head, body = buf.split(b"\r\n\r\n", 1)
    expect(head.startswith(b"HTTP/1.1 200"), "truncated GetObject status line %r" % head.split(b"\r\n")[0])
    m = re.search(rb"(?i)\r\ncontent-length:\s*(\d+)", head)
    expect(m and int(m.group(1)) == size,
           "truncated GetObject Content-Length %r, want %d" % (m and m.group(1), size))
    expect(len(body) == 1000, "truncated GetObject delivered %d body bytes, want exactly 1000" % len(body))

    print("OK gap-fake-aws s3 faults")
finally:
    try:
        fake.stop()
    except Exception:
        pass
    os._exit(0)
