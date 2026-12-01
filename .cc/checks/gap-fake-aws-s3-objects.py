#!/usr/bin/env python3
"""gap-fake-aws-s3-objects: HeadBucket 200/404/403, conditional PutObject, ranged GetObject, NoSuchKey.
Starts the fake AWS endpoint as a process (CLI mode), talks to it with signed-looking S3 requests."""
import http.client, json, os, re, select, subprocess, sys, time

ROOT = os.getcwd()
FAKE = os.path.join(ROOT, ".cc", "checks", "lib", "fake_aws.py")
TIMEOUT = 10


def fail(msg):
    print("FAIL: " + msg)
    sys.exit(1)


if not os.path.exists(FAKE):
    fail("missing .cc/checks/lib/fake_aws.py")

proc = subprocess.Popen(
    [sys.executable, FAKE, "--bucket", "av-ok", "--forbidden", "av-forbidden"],
    stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, cwd=ROOT)


def main():
    deadline = time.monotonic() + TIMEOUT
    line = b""
    while not line.endswith(b"\n"):
        left = deadline - time.monotonic()
        if left <= 0 or proc.poll() is not None and not select.select([proc.stdout], [], [], 0)[0]:
            fail("fake_aws.py printed no LISTENING line within %ds" % TIMEOUT)
        if select.select([proc.stdout], [], [], min(left, 0.5))[0]:
            ch = proc.stdout.read(1)
            if not ch:
                fail("fake_aws.py exited before LISTENING")
            line += ch
    m = re.match(rb"LISTENING http://127\.0\.0\.1:(\d+)", line)
    if not m:
        fail("unexpected first line from fake: %r" % line)
    port = int(m.group(1))

    auth = ("AWS4-HMAC-SHA256 Credential=AKIDTEST/20261201/us-east-1/s3/aws4_request, "
            "SignedHeaders=host, Signature=" + "0" * 64)

    def req(method, path, body=None, headers=None):
        h = {"Authorization": auth, "x-amz-date": "20261201T000000Z"}
        h.update(headers or {})
        c = http.client.HTTPConnection("127.0.0.1", port, timeout=TIMEOUT)
        try:
            c.request(method, path, body=body, headers=h)
            r = c.getresponse()
            data = r.read() if method != "HEAD" else b""
            return r.status, {k.lower(): v for k, v in r.getheaders()}, data
        finally:
            c.close()

    def code_of(body):
        mm = re.search(rb"<Code>([^<]+)</Code>", body)
        return mm.group(1).decode() if mm else None

    # HeadBucket
    s, _, _ = req("HEAD", "/av-ok")
    if s != 200:
        fail("HEAD existing bucket gave %s, want 200" % s)
    s, _, _ = req("HEAD", "/av-missing")
    if s != 404:
        fail("HEAD unknown bucket gave %s, want 404" % s)
    s, _, _ = req("HEAD", "/av-forbidden")
    if s != 403:
        fail("HEAD forbidden bucket gave %s, want 403" % s)

    # conditional put
    payload = bytes(range(256)) * 4  # 1024 bytes
    s, _, b = req("PUT", "/av-ok/facts/x.bin", payload,
                  {"If-None-Match": "*", "Content-Length": str(len(payload))})
    if s != 200:
        fail("first conditional PUT gave %s, want 200 (%r)" % (s, b[:100]))
    other = b"Z" * 512
    s, _, b = req("PUT", "/av-ok/facts/x.bin", other,
                  {"If-None-Match": "*", "Content-Length": str(len(other))})
    if s != 412:
        fail("second conditional PUT gave %s, want 412" % s)
    if code_of(b) != "PreconditionFailed":
        fail("second conditional PUT code %r, want PreconditionFailed" % code_of(b))
    s, _, b = req("GET", "/av-ok/facts/x.bin")
    if s != 200 or b != payload:
        fail("stored bytes changed after refused overwrite (status %s, %d bytes)" % (s, len(b)))

    # ranged get
    size = len(payload)
    s, h, b = req("GET", "/av-ok/facts/x.bin", headers={"Range": "bytes=10-19"})
    if s != 206 or b != payload[10:20]:
        fail("bytes=10-19 gave %s with %d bytes, want 206 exact 10 bytes" % (s, len(b)))
    if not h.get("content-range", "").startswith("bytes 10-19/%d" % size):
        fail("bytes=10-19 Content-Range %r" % h.get("content-range"))
    s, h, b = req("GET", "/av-ok/facts/x.bin", headers={"Range": "bytes=5-"})
    if s != 206 or b != payload[5:]:
        fail("bytes=5- gave %s with %d bytes, want 206 to the end" % (s, len(b)))
    if not h.get("content-range", "").startswith("bytes 5-%d/%d" % (size - 1, size)):
        fail("bytes=5- Content-Range %r" % h.get("content-range"))
    s, h, b = req("GET", "/av-ok/facts/x.bin", headers={"Range": "bytes=%d-" % size})
    if s != 416:
        fail("range at size gave %s, want 416" % s)
    if code_of(b) != "InvalidRange":
        fail("416 code %r, want InvalidRange" % code_of(b))
    if h.get("content-range") != "bytes */%d" % size:
        fail("416 Content-Range %r, want 'bytes */%d'" % (h.get("content-range"), size))

    # missing key
    s, h, b = req("GET", "/av-ok/no/such/key")
    if s != 404 or code_of(b) != "NoSuchKey":
        fail("missing key gave %s code %r, want 404 NoSuchKey" % (s, code_of(b)))

    # recorded operation names for the bucket probes
    c = http.client.HTTPConnection("127.0.0.1", port, timeout=TIMEOUT)
    c.request("GET", "/__fake/ops?since=0")
    r = c.getresponse()
    raw = r.read()
    c.close()
    try:
        ops = json.loads(raw)
    except ValueError:
        fail("/__fake/ops did not return JSON")
    if isinstance(ops, dict):
        ops = ops.get("ops", [])
    heads = [(o.get("bucket"), o.get("status")) for o in ops if o.get("op") == "HeadBucket"]
    for want in (("av-ok", 200), ("av-missing", 404), ("av-forbidden", 403)):
        if want not in heads:
            fail("HeadBucket %s not recorded with status %s (got %r)" % (want[0], want[1], heads))
    print("OK")


try:
    main()
except SystemExit:
    raise
except Exception as e:
    fail("%s: %s" % (type(e).__name__, e))
finally:
    proc.terminate()
    try:
        proc.wait(3)
    except Exception:
        proc.kill()
