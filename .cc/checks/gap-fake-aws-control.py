#!/usr/bin/env python3
"""gap-fake-aws-control: operation recording, unsigned refusal, CLI control API, reset,
and no credentials in the fake's own output. Self-contained; stdlib only.

Starts `.cc/checks/lib/fake_aws.py` as a process on a port the OS chose, drives it over HTTP.
"""
import base64
import http.client
import json
import os
import subprocess
import sys
import tempfile
import threading
import time
import urllib.parse

HERE = os.path.dirname(os.path.abspath(__file__))
FAKE = os.path.join(HERE, "lib", "fake_aws.py")

BUCKET = "ctl-bucket"
SEED_KEY = "seeded.txt"
SEED_BYTES = b"hello-seeded-bytes"
ACCESS_KEY = "AKIAFAKECHECK7QX2ZL"
SIGNATURE = "5d41402abc4b2a76b9719d911017c592f0e1d2c3b4a5968778695a4b3c2d1e0f"
TOKEN = "IQoJb3JpZ2luX2Vj-TOKENSECRET-8f3a1c9d77e2b0"


class CheckFail(Exception):
    pass


def fail(msg):
    raise CheckFail(msg)


def auth(region, service):
    return ("AWS4-HMAC-SHA256 Credential=%s/20261201/%s/%s/aws4_request, "
            "SignedHeaders=host;x-amz-date, Signature=%s" % (ACCESS_KEY, region, service, SIGNATURE))


class Fake:
    def __init__(self):
        self.errfile = tempfile.TemporaryFile()
        self.out_lines = []
        self.proc = subprocess.Popen(
            [sys.executable, FAKE, "--bucket", BUCKET],
            stdout=subprocess.PIPE, stderr=self.errfile, stdin=subprocess.DEVNULL,
            bufsize=0, cwd=tempfile.gettempdir())
        self.listen = threading.Event()
        self.url = None
        self.t = threading.Thread(target=self._read, daemon=True)
        self.t.start()
        if not self.listen.wait(15):
            fail("fake_aws.py printed no LISTENING line within 15 s")
        pu = urllib.parse.urlparse(self.url)
        self.host, self.port = pu.hostname, pu.port

    def _read(self):
        buf = b""
        while True:
            chunk = self.proc.stdout.read(1)
            if not chunk:
                break
            buf += chunk
            if chunk == b"\n":
                line = buf.decode("utf-8", "replace")
                buf = b""
                self.out_lines.append(line)
                if line.startswith("LISTENING ") and not self.listen.is_set():
                    self.url = line.split(None, 1)[1].strip()
                    self.listen.set()
        if buf:
            self.out_lines.append(buf.decode("utf-8", "replace"))

    def req(self, method, path, headers=None, body=None, timeout=10):
        c = http.client.HTTPConnection(self.host, self.port, timeout=timeout)
        try:
            c.request(method, path, body=body, headers=headers or {})
            r = c.getresponse()
            data = r.read() if method != "HEAD" else b""
            return r.status, {k.lower(): v for k, v in r.getheaders()}, data
        finally:
            c.close()

    def ctl(self, method, path, obj=None):
        body = json.dumps(obj).encode() if obj is not None else None
        h = {"Content-Type": "application/json"} if body is not None else {}
        return self.req(method, "/__fake/" + path, h, body)

    def s3(self, method, path, region="eu-west-3", marker=None, extra=None, body=None, signed=True):
        h = {"X-Amz-Date": "20261201T000000Z"}
        if signed:
            h["Authorization"] = auth(region, "s3")
            h["X-Amz-Security-Token"] = TOKEN
        if marker:
            h["X-Check-Marker"] = marker
            h["X-Check-Custom"] = "Custom-Value-" + marker
        h.update(extra or {})
        return self.req(method, path, h, body)

    def ssm(self, op, payload, region="ap-south-1", marker=None, signed=True):
        h = {"Content-Type": "application/x-amz-json-1.1",
             "X-Amz-Target": "AmazonSSM." + op, "X-Amz-Date": "20261201T000000Z"}
        if signed:
            h["Authorization"] = auth(region, "ssm")
            h["X-Amz-Security-Token"] = TOKEN
        if marker:
            h["X-Check-Marker"] = marker
            h["X-Check-Custom"] = "Custom-Value-" + marker
        return self.req("POST", "/", h, json.dumps(payload).encode())

    def ops(self):
        st, _, body = self.ctl("GET", "ops?since=0")
        if st != 200:
            fail("GET /__fake/ops answered %d" % st)
        try:
            j = json.loads(body)
        except Exception:
            fail("GET /__fake/ops body is not JSON")
        if isinstance(j, dict):
            for k in ("ops", "operations"):
                if isinstance(j.get(k), list):
                    return j[k]
            lists = [v for v in j.values() if isinstance(v, list)]
            if not lists:
                fail("GET /__fake/ops JSON has no operation list")
            return lists[0]
        if isinstance(j, list):
            return j
        fail("GET /__fake/ops JSON has unexpected shape")

    def stop(self):
        try:
            if self.proc.poll() is None:
                self.proc.terminate()
                try:
                    self.proc.wait(5)
                except subprocess.TimeoutExpired:
                    self.proc.kill()
                    self.proc.wait(5)
        finally:
            self.t.join(3)

    def output(self):
        self.errfile.seek(0)
        return "".join(self.out_lines) + self.errfile.read().decode("utf-8", "replace")


def by_marker(ops, marker):
    hits = [o for o in ops if isinstance(o.get("headers"), dict)
            and o["headers"].get("x-check-marker") == marker]
    if not hits:
        fail("no recorded operation carries marker %s" % marker)
    return hits[-1]


def seed_object(f):
    text = SEED_BYTES.decode()
    b64 = base64.b64encode(SEED_BYTES).decode()
    variants = [
        {"bucket": BUCKET, "key": SEED_KEY, "data": text},
        {"bucket": BUCKET, "key": SEED_KEY, "data_b64": b64},
        {"bucket": BUCKET, "key": SEED_KEY, "body": text},
        {"bucket": BUCKET, "key": SEED_KEY, "content": text},
        {"bucket": BUCKET, "key": SEED_KEY, "data": b64, "base64": True},
        {"key": BUCKET + "/" + SEED_KEY, "data": text},
    ]
    last = None
    for v in variants:
        st, _, _ = f.ctl("POST", "seed", {"object": v})
        last = st
        if not 200 <= st < 300:
            continue
        gst, _, gbody = f.s3("GET", "/%s/%s" % (BUCKET, SEED_KEY), marker="seedprobe")
        if gst == 200 and gbody == SEED_BYTES:
            return
    fail("POST /__fake/seed {object} did not make the object readable via S3 GET (last seed status %s)" % last)


def run(f):
    # ---- control API in CLI mode: seed, fault, ops
    seed_object(f)

    st, _, body = f.s3("GET", "/%s/%s" % (BUCKET, SEED_KEY), marker="f-0")
    if st != 200 or body != SEED_BYTES:
        fail("seeded object not served by normal S3 GET (status %d)" % st)

    st, _, _ = f.ctl("POST", "fault", {"service": "s3", "op": "GetObject", "kind": "http500", "count": 1})
    if not 200 <= st < 300:
        fail("POST /__fake/fault answered %d" % st)
    st, _, body = f.s3("GET", "/%s/%s" % (BUCKET, SEED_KEY), marker="f-1")
    if st != 500 or b"InternalError" not in body:
        fail("armed http500 fault did not hit GetObject (status %d)" % st)
    st, _, body = f.s3("GET", "/%s/%s" % (BUCKET, SEED_KEY), marker="f-2")
    if st != 200 or body != SEED_BYTES:
        fail("count=1 fault did not disappear after one hit (status %d)" % st)

    # ---- records every operation, in order, with details
    st, _, _ = f.s3("HEAD", "/" + BUCKET, region="eu-west-3", marker="m-1")
    if st != 200:
        fail("HeadBucket on configured bucket answered %d" % st)
    st, _, _ = f.ssm("PutParameter", {"Name": "/ctl/p1", "Value": "v1", "Type": "String", "Overwrite": True},
                     region="ap-south-1", marker="m-2")
    if st != 200:
        fail("PutParameter answered %d" % st)
    st, _, body = f.s3("GET", "/%s/%s" % (BUCKET, SEED_KEY), region="us-west-2", marker="m-3",
                       extra={"Range": "bytes=0-4"})
    if st != 206 or body != SEED_BYTES[:5]:
        fail("ranged GetObject answered %d" % st)
    st, _, body = f.s3("GET", "/%s/no-such-key" % BUCKET, region="eu-west-3", marker="m-4")
    if st != 404 or b"NoSuchKey" not in body:
        fail("missing key answered %d" % st)

    # ---- unsigned requests refused
    st, _, body = f.s3("GET", "/%s/%s" % (BUCKET, SEED_KEY), marker="u-1", signed=False)
    if st != 403 or SEED_BYTES in body:
        fail("unsigned S3 request answered %d instead of 403" % st)
    st, _, _ = f.ssm("GetParameter", {"Name": "/ctl/p1"}, marker="u-2", signed=False)
    if st != 403:
        fail("unsigned SSM request answered %d instead of 403" % st)

    ops = f.ops()
    # fault id recorded on the faulted call
    o = by_marker(ops, "f-1")
    if o.get("status") != 500 or not o.get("fault"):
        fail("faulted call not recorded with status 500 and a fault id")
    if by_marker(ops, "f-2").get("fault"):
        fail("call after the fault expired still shows a fault id")

    seq = [by_marker(ops, m) for m in ("m-1", "m-2", "m-3", "m-4")]
    idx = [ops.index(o) for o in seq]
    if idx != sorted(idx) or len(set(idx)) != 4:
        fail("recorded operations are not in call order")
    expect = [("s3", "HeadBucket", 200, "eu-west-3"), ("ssm", "PutParameter", 200, "ap-south-1"),
              ("s3", "GetObject", 206, "us-west-2"), ("s3", "GetObject", 404, "eu-west-3")]
    for m, o, (svc, op, status, region) in zip(("m-1", "m-2", "m-3", "m-4"), seq, expect):
        if o.get("service") != svc or o.get("op") != op:
            fail("%s recorded as %s/%s, want %s/%s" % (m, o.get("service"), o.get("op"), svc, op))
        if o.get("status") != status:
            fail("%s recorded status %s, want %s" % (m, o.get("status"), status))
        if o.get("region") != region:
            fail("%s recorded region %s, want %s (credential scope)" % (m, o.get("region"), region))
        hd = o["headers"]
        if any(k != k.lower() for k in hd):
            fail("%s headers are not all lower-cased" % m)
        if hd.get("x-check-custom") != "Custom-Value-" + m:
            fail("%s custom header not recorded with its value" % m)
    if seq[0].get("method") != "HEAD" or BUCKET not in str(seq[0].get("path", "")):
        fail("HeadBucket record lacks method/path")
    p = seq[1].get("params") or {}
    if p.get("Name") != "/ctl/p1" or p.get("Value") != "v1":
        fail("PutParameter params not recorded as sent")
    if "bytes=0-4" not in json.dumps(seq[2].get("params") or {}):
        fail("GetObject range parameter not recorded")

    for m, svc in (("u-1", "s3"), ("u-2", "ssm")):
        o = by_marker(ops, m)
        if o.get("status") != 403:
            fail("unsigned call %s recorded with status %s, want 403" % (m, o.get("status")))

    # ---- reset clears everything
    st, _, body = f.s3("POST", "/%s/mp.bin?uploads" % BUCKET, marker="r-1")
    if st != 200 or b"UploadId" not in body:
        fail("CreateMultipartUpload answered %d" % st)
    upload_id = body.split(b"<UploadId>")[1].split(b"</UploadId>")[0].decode()
    st, _, _ = f.ctl("POST", "fault", {"service": "s3", "op": "HeadBucket", "kind": "http500"})
    if not 200 <= st < 300:
        fail("arming forever-fault answered %d" % st)
    if f.s3("HEAD", "/" + BUCKET)[0] != 500:
        fail("forever http500 fault on HeadBucket not active before reset")

    st, _, _ = f.ctl("POST", "reset")
    if not 200 <= st < 300:
        fail("POST /__fake/reset answered %d" % st)

    st, _, sbody = f.ctl("GET", "state")
    if st != 200:
        fail("GET /__fake/state answered %d" % st)
    try:
        state = json.loads(sbody)
    except Exception:
        fail("GET /__fake/state body is not JSON")
    if isinstance(state, dict):
        for k, v in state.items():
            kl = k.lower()
            if any(w in kl for w in ("object", "param", "upload", "fault", "op")) and isinstance(v, (list, dict)) and v:
                fail("state key %r not empty after reset" % k)
    left = [o for o in f.ops() if not str(o.get("path", "")).startswith("/__fake/")]
    if left:
        fail("operation list not empty after reset (%d left)" % len(left))

    if f.s3("HEAD", "/" + BUCKET)[0] != 200:
        fail("endpoint does not answer HeadBucket 200 after reset (fault not cleared or bucket lost)")
    st, _, body = f.s3("GET", "/%s/%s" % (BUCKET, SEED_KEY))
    if st != 404 or b"NoSuchKey" not in body:
        fail("seeded object still present after reset (status %d)" % st)
    st, _, body = f.ssm("GetParameter", {"Name": "/ctl/p1"})
    if st != 400 or b"ParameterNotFound" not in body:
        fail("parameter still present after reset (status %d)" % st)
    st, _, body = f.s3("PUT", "/%s/mp.bin?partNumber=1&uploadId=%s" % (BUCKET, upload_id), body=b"x" * 10)
    if st != 404 or b"NoSuchUpload" not in body:
        fail("open upload survived reset (UploadPart answered %d)" % st)


def main():
    if not os.path.isfile(FAKE):
        print("FAIL: %s does not exist" % FAKE)
        return 1
    f = None
    try:
        f = Fake()
        run(f)
    except CheckFail as e:
        print("FAIL: %s" % e)
        if f:
            f.stop()
        return 1
    except Exception as e:  # unexpected: report as failure with one line
        print("FAIL: %s: %s" % (type(e).__name__, e))
        if f:
            f.stop()
        return 1
    f.stop()
    out = f.output()
    for name, val in (("access key id", ACCESS_KEY), ("signature", SIGNATURE), ("security token", TOKEN)):
        if val in out:
            print("FAIL: fake_aws.py output contains the %s" % name)
            return 1
    if "LISTENING" not in out:
        print("FAIL: fake_aws.py stdout lost its LISTENING line")
        return 1
    print("OK gap-fake-aws-control")
    return 0


if __name__ == "__main__":
    sys.exit(main())
