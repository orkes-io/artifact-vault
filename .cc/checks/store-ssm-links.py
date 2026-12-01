#!/usr/bin/env python3
"""store-ssm-links: one SSM parameter per link, revoke propagation, unknown-id cost,
flood isolation, throttling/5xx -> 503 (never 401). Runs the real binary against a fake AWS."""
import base64, collections, hashlib, http.client, json, os, random, re, secrets, signal, socket
import subprocess, sys, tempfile, threading, time, urllib.parse
from concurrent.futures import ThreadPoolExecutor
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

BUCKET, PREFIX = "av-chk-bucket", "/av-chk"
B58 = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz"


class Fail(Exception):
    pass


def fail(msg):
    raise Fail(msg)


# ---------------------------------------------------------------- fake AWS
class Fake:
    def __init__(self):
        self.lock = threading.Lock()
        self.params = {}           # name -> dict(Value, Type, Tier)
        self.get_calls = collections.Counter()
        self.window = collections.deque()
        self.fault = None          # None | 'throttle' | '500'
        self.objects = {}          # key -> (bytes, meta)
        self.uploads = {}          # uploadId -> {key, meta, parts}


FAKE = Fake()


def read_body(h):
    te = h.headers.get("Transfer-Encoding", "").lower()
    if "chunked" in te:
        out = b""
        while True:
            line = h.rfile.readline().strip()
            n = int(line.split(b";")[0] or b"0", 16)
            if n == 0:
                while h.rfile.readline().strip():
                    pass
                break
            out += h.rfile.read(n)
            h.rfile.readline()
        body = out
    else:
        body = h.rfile.read(int(h.headers.get("Content-Length") or 0))
    sha = h.headers.get("x-amz-content-sha256", "")
    if sha.startswith("STREAMING") or "aws-chunked" in h.headers.get("Content-Encoding", ""):
        out, i = b"", 0
        while i < len(body):
            j = body.index(b"\r\n", i)
            n = int(body[i:j].split(b";")[0], 16)
            if n == 0:
                break
            out += body[j + 2:j + 2 + n]
            i = j + 2 + n + 2
        body = out
    return body


class H(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *a):
        pass

    def send(self, code, body=b"", headers=None, ctype=None):
        try:
            self.send_response(code)
            if ctype:
                self.send_header("Content-Type", ctype)
            for k, v in (headers or {}).items():
                self.send_header(k, v)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            if self.command != "HEAD":
                self.wfile.write(body)
        except (BrokenPipeError, ConnectionResetError):
            pass

    def s3err(self, code, status, msg="x"):
        self.send(status, ("<?xml version=\"1.0\"?><Error><Code>%s</Code><Message>%s</Message></Error>" % (code, msg)).encode(), ctype="application/xml")

    def handle_any(self):
        u = urllib.parse.urlsplit(self.path)
        if self.headers.get("X-Amz-Target", "").startswith("AmazonSSM."):
            return self.ssm(self.headers["X-Amz-Target"].split(".", 1)[1])
        parts = u.path.lstrip("/").split("/", 1)
        q = urllib.parse.parse_qs(u.query, keep_blank_values=True)
        key = urllib.parse.unquote(parts[1]) if len(parts) > 1 else ""
        if parts[0] != BUCKET:
            read_body(self)
            return self.s3err("NoSuchBucket", 404)
        m = self.command
        if not key:
            read_body(self)
            if m == "HEAD":
                return self.send(200)
            return self.send(200, ("<?xml version=\"1.0\"?><ListBucketResult><Name>%s</Name><KeyCount>0</KeyCount><IsTruncated>false</IsTruncated></ListBucketResult>" % BUCKET).encode(), ctype="application/xml")
        meta = {k.lower(): v for k, v in self.headers.items() if k.lower().startswith("x-amz-meta-")}
        if m == "POST" and "uploads" in q:
            read_body(self)
            uid = secrets.token_hex(8)
            with FAKE.lock:
                FAKE.uploads[uid] = {"key": key, "meta": meta, "parts": {}}
            return self.send(200, ("<?xml version=\"1.0\"?><InitiateMultipartUploadResult><Bucket>%s</Bucket><Key>%s</Key><UploadId>%s</UploadId></InitiateMultipartUploadResult>" % (BUCKET, key, uid)).encode(), ctype="application/xml")
        if m == "PUT" and "uploadId" in q:
            body = read_body(self)
            with FAKE.lock:
                FAKE.uploads[q["uploadId"][0]]["parts"][int(q["partNumber"][0])] = body
            return self.send(200, headers={"ETag": '"%s"' % hashlib.md5(body).hexdigest()})
        if m == "POST" and "uploadId" in q:
            read_body(self)
            with FAKE.lock:
                up = FAKE.uploads.pop(q["uploadId"][0], None)
                if not up:
                    return self.s3err("NoSuchUpload", 404)
                data = b"".join(up["parts"][i] for i in sorted(up["parts"]))
                FAKE.objects[up["key"]] = (data, up["meta"])
            return self.send(200, ("<?xml version=\"1.0\"?><CompleteMultipartUploadResult><Location>x</Location><Bucket>%s</Bucket><Key>%s</Key><ETag>\"abc\"</ETag></CompleteMultipartUploadResult>" % (BUCKET, key)).encode(), ctype="application/xml")
        if m == "DELETE" and "uploadId" in q:
            with FAKE.lock:
                FAKE.uploads.pop(q["uploadId"][0], None)
            return self.send(204)
        if m == "PUT":
            body = read_body(self)
            with FAKE.lock:
                if self.headers.get("If-None-Match") == "*" and key in FAKE.objects:
                    return self.s3err("PreconditionFailed", 412)
                FAKE.objects[key] = (body, meta)
            return self.send(200, headers={"ETag": '"%s"' % hashlib.md5(body).hexdigest()})
        if m == "DELETE":
            with FAKE.lock:
                FAKE.objects.pop(key, None)
            return self.send(204)
        if m in ("GET", "HEAD"):
            with FAKE.lock:
                o = FAKE.objects.get(key)
            if not o:
                return self.s3err("NoSuchKey", 404)
            data, meta = o
            hd = {"ETag": '"%s"' % hashlib.md5(data).hexdigest(), "Accept-Ranges": "bytes",
                  "Last-Modified": "Mon, 01 Jan 2024 00:00:00 GMT", "Content-Type": "application/octet-stream"}
            hd.update(meta)
            code = 200
            rg = self.headers.get("Range")
            if rg:
                mm = re.match(r"bytes=(\d*)-(\d*)$", rg)
                if mm:
                    a, b = mm.groups()
                    if a == "":
                        a, b = max(0, len(data) - int(b)), len(data) - 1
                    else:
                        a, b = int(a), min(int(b) if b else len(data) - 1, len(data) - 1)
                    if a >= len(data):
                        return self.s3err("InvalidRange", 416)
                    hd["Content-Range"] = "bytes %d-%d/%d" % (a, b, len(data))
                    data, code = data[a:b + 1], 206
            return self.send(code, data, hd)
        read_body(self)
        self.s3err("NotImplemented", 501)

    do_GET = do_PUT = do_POST = do_DELETE = do_HEAD = handle_any

    def ssm_err(self, typ, status=400, msg="x"):
        self.send(status, json.dumps({"__type": typ, "message": msg}).encode(), ctype="application/x-amz-json-1.1")

    def ssm(self, op):
        req = json.loads(read_body(self) or b"{}")
        ok = lambda o: self.send(200, json.dumps(o).encode(), ctype="application/x-amz-json-1.1")
        now = time.time()
        if op == "GetParameter":
            name = req.get("Name", "")
            with FAKE.lock:
                FAKE.get_calls[name] += 1
                FAKE.window.append(now)
                while FAKE.window and FAKE.window[0] < now - 1:
                    FAKE.window.popleft()
                over = len(FAKE.window) > 40
                fault = FAKE.fault
                p = FAKE.params.get(name)
            if over or fault == "throttle":
                return self.ssm_err("ThrottlingException", 400, "Rate exceeded")
            if fault == "500":
                return self.ssm_err("InternalServerError", 500)
            if not p:
                return self.ssm_err("ParameterNotFound")
            return ok({"Parameter": {"Name": name, "Type": p["Type"], "Value": p["Value"], "Version": 1,
                                     "LastModifiedDate": now, "DataType": "text",
                                     "ARN": "arn:aws:ssm:us-east-1:111122223333:parameter" + name}})
        if op == "PutParameter":
            name = req["Name"]
            with FAKE.lock:
                if name in FAKE.params and not req.get("Overwrite"):
                    return self.ssm_err("ParameterAlreadyExists")
                FAKE.params[name] = {"Value": req["Value"], "Type": req.get("Type", "String"), "Tier": req.get("Tier")}
            return ok({"Version": 1, "Tier": "Standard"})
        if op == "GetParametersByPath":
            path = req.get("Path", "").rstrip("/") + "/"
            with FAKE.lock:
                items = [{"Name": n, "Type": p["Type"], "Value": p["Value"], "Version": 1} for n, p in FAKE.params.items() if n.startswith(path)]
            return ok({"Parameters": items[:req.get("MaxResults") or 10]})
        if op == "DeleteParameter":
            with FAKE.lock:
                FAKE.params.pop(req.get("Name"), None)
            return ok({})
        self.ssm_err("UnknownOperationException", 400)


# ---------------------------------------------------------------- helpers
def free_port():
    s = socket.socket()
    s.bind(("127.0.0.1", 0))
    p = s.getsockname()[1]
    s.close()
    return p


def req(port, method, path, headers=None, body=None, timeout=30):
    c = http.client.HTTPConnection("127.0.0.1", port, timeout=timeout)
    try:
        c.request(method, path, body=body, headers=headers or {})
        r = c.getresponse()
        data = r.read()
        return r.status, {k.lower(): v for k, v in r.getheaders()}, data
    finally:
        c.close()


def upload(port, admin, data, name, ttl="30d"):
    bd = "----avchk" + secrets.token_hex(8)
    parts = b""
    for k, v in (("ttl", ttl), ("name", name), ("note", "chk")):
        parts += ('--%s\r\nContent-Disposition: form-data; name="%s"\r\n\r\n%s\r\n' % (bd, k, v)).encode()
    parts += ('--%s\r\nContent-Disposition: form-data; name="file"; filename="%s"\r\nContent-Type: application/octet-stream\r\n\r\n' % (bd, name)).encode() + data + ("\r\n--%s--\r\n" % bd).encode()
    st, h, b = req(port, "POST", "/files", {"X-Admin-Key": admin, "Content-Type": "multipart/form-data; boundary=" + bd}, parts)
    if st != 201:
        fail("upload expected 201, got %d: %r" % (st, b[:200]))
    j = json.loads(b)
    return j["id"], j["api_key"]


def get(port, lid, key, name="a.bin"):
    return req(port, "GET", "/f/%s/%s" % (lid, name), {"X-Api-Key": key})


def new_id():
    while True:
        i = "".join(random.choice(B58) for _ in range(8))
        if i not in "".join(FAKE.params):
            return i


class Inst:
    def __init__(self, tmp, tag, env):
        self.port = free_port()
        self.out = open(os.path.join(tmp, tag + ".log"), "wb")
        e = dict(env, PORT=str(self.port), BASE_URL="http://127.0.0.1:%d" % self.port)
        self.p = subprocess.Popen([BIN], env=e, stdout=self.out, stderr=subprocess.STDOUT, stdin=subprocess.DEVNULL)
        self.path = self.out.name

    def wait(self):
        end = time.time() + 25
        while time.time() < end:
            if self.p.poll() is not None:
                fail("binary exited early (%s): %s" % (self.p.returncode, open(self.path, "rb").read()[-300:]))
            try:
                # Health is intentionally live before AWS probes finish.  A download
                # route must stop returning the boot-time 503 before this instance
                # can exercise its link store.
                if req(self.port, "GET", "/f/11111111", timeout=2)[0] != 503:
                    return
            except OSError:
                time.sleep(0.2)
        fail("binary did not answer /health in 25 s")

    def stop(self):
        if self.p.poll() is None:
            self.p.terminate()
            try:
                self.p.wait(5)
            except subprocess.TimeoutExpired:
                self.p.kill()


# ---------------------------------------------------------------- the check
def run():
    global BIN
    r = subprocess.run(["cargo", "build", "--release", "-p", "av-app"], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=1500)
    if r.returncode:
        fail("cargo build failed: " + r.stdout.decode(errors="replace")[-300:])
    BIN = os.path.abspath("target/release/artifact-vault")
    if not os.path.exists(BIN):
        fail("target/release/artifact-vault missing")
    srv = ThreadingHTTPServer(("127.0.0.1", 0), H)
    srv.daemon_threads = True
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    admin = "admin-" + secrets.token_hex(12)
    env = dict(os.environ, AWS_REGION="us-east-1", S3_BUCKET=BUCKET, SSM_PREFIX=PREFIX, ADMIN_KEY=admin,
               AWS_ENDPOINT_URL="http://127.0.0.1:%d" % srv.server_address[1], AWS_ACCESS_KEY_ID="AKIDCHECK",
               AWS_SECRET_ACCESS_KEY="secretcheck", AWS_EC2_METADATA_DISABLED="true")
    for k in ("AWS_PROFILE", "AWS_SESSION_TOKEN", "AWS_ENDPOINT_URL_S3", "AWS_ENDPOINT_URL_SSM"):
        env.pop(k, None)
    tmp = tempfile.mkdtemp(prefix="avssm")
    A, B = Inst(tmp, "a", env), Inst(tmp, "b", env)
    try:
        A.wait(); B.wait()
        data = os.urandom(3000)

        # 1. one SSM parameter per link, hash only
        id1, key1 = upload(A.port, admin, data, "a.bin")
        names = [n for n in FAKE.params if n.startswith(PREFIX + "/links/")]
        if names != ["%s/links/%s" % (PREFIX, id1)] or len(FAKE.params) != 1:
            fail("expected exactly one SSM parameter %s/links/%s, found %s" % (PREFIX, id1, list(FAKE.params)))
        p = FAKE.params[names[0]]
        if p["Type"] != "String":
            fail("SSM parameter type is %r, want String" % p["Type"])
        if key1 in p["Value"] or admin in p["Value"] or key1[:12] in p["Value"]:
            fail("SSM value holds a plaintext key")
        if hashlib.sha256(key1.encode()).hexdigest() not in p["Value"]:
            fail("SSM value does not hold the SHA-256 of the key")
        st, _, b = get(A.port, id1, key1)
        if st != 200 or b != data:
            fail("download on A expected 200 with the bytes, got %d" % st)
        st, _, b = get(B.port, id1, key1)
        if st != 200 or b != data:
            fail("download on replica B expected 200, got %d" % st)

        id2, key2 = upload(A.port, admin, data, "a.bin")
        if get(A.port, id2, key2)[0] != 200:
            fail("second link not downloadable")
        t2 = time.time()

        # 2. revoke: same instance immediate, replica within 15 s
        st, _, b = req(A.port, "DELETE", "/files/" + id1, {"X-Admin-Key": admin})
        if st // 100 != 2:
            fail("revoke expected 2xx, got %d" % st)
        t0 = time.time()
        st = get(A.port, id1, key1)[0]
        if st != 410:
            fail("next request after revoke on same instance got %d, want 410" % st)
        seen = None
        while time.time() - t0 < 17:
            if get(B.port, id1, key1)[0] == 410:
                seen = time.time() - t0
                break
            time.sleep(0.4)
        if seen is None or seen > 15.5:
            fail("replica did not answer 410 within 15 s of revoke (%s)" % seen)

        # 3. repeated unknown id: at most 2 SSM reads
        uid = new_id()
        name = "%s/links/%s" % (PREFIX, uid)
        for i in range(20):
            st = get(A.port, uid, "ak_" + secrets.token_urlsafe(32))[0]
            if st != 404:
                fail("unknown id expected 404, got %d" % st)
        if FAKE.get_calls[name] > 2:
            fail("20 requests for one unknown id caused %d SSM reads, want <= 2" % FAKE.get_calls[name])

        # 4. flood of distinct unknown ids beside valid downloads
        wait = 10.8 - (time.time() - t2)
        if wait > 0:
            time.sleep(wait)  # let A's cache entry for id2 go stale, so it must refresh mid-flood
        stop = threading.Event()
        bad, n_ok = [], [0]

        def valid():
            while not stop.is_set():
                try:
                    st, _, b = get(A.port, id2, key2)
                except OSError as e:
                    bad.append(repr(e)); return
                if st != 200 or b != data:
                    bad.append(st)
                else:
                    n_ok[0] += 1
                time.sleep(0.05)

        vt = threading.Thread(target=valid, daemon=True)
        vt.start()
        ids = [new_id() for _ in range(200)]
        t_flood = time.time()

        def one(i):
            time.sleep(random.random() * 0.3)
            try:
                return get(A.port, i, "ak_" + secrets.token_urlsafe(32))[0]
            except OSError:
                return -1

        with ThreadPoolExecutor(16) as ex:
            sts = list(ex.map(one, ids))
        time.sleep(max(0, 3 - (time.time() - t_flood)))
        stop.set(); vt.join(10)
        if bad:
            fail("valid download failed during unknown-id flood: %s" % bad[:3])
        if n_ok[0] < 5:
            fail("too few valid downloads completed during flood (%d)" % n_ok[0])
        odd = [s for s in sts if s not in (404, 503)]
        if odd:
            fail("unknown-id flood got statuses other than 404/503: %s" % sorted(set(odd)))

        # 5. throttling and 5xx -> 503 + Retry-After, never 401
        for fault, label in (("throttle", "ThrottlingException"), ("500", "HTTP 500")):
            lid, lk = upload(A.port, admin, data, "a.bin")
            FAKE.fault = fault
            try:
                st, h, b = get(B.port, lid, lk)
            finally:
                FAKE.fault = None
            if st != 503:
                fail("%s on a valid link gave %d, want 503" % (label, st))
            if "retry-after" not in h:
                fail("%s 503 has no Retry-After" % label)
            if lk.encode() in b:
                fail("error body echoes the key")
            st = get(B.port, lid, lk)[0]
            if st != 200:
                fail("after %s cleared, valid link gave %d (error must not be cached)" % (label, st))
        for i in (A, B):
            if i.p.poll() is not None:
                fail("a binary died during the check")
        for i in (A, B):
            i.out.flush()
            log = open(i.path, "rb").read()
            for k in (key1, key2, admin, admin[:12]):
                if k.encode() in log:
                    fail("a key appears in service output")
    finally:
        A.stop(); B.stop()
        srv.shutdown()


if __name__ == "__main__":
    signal.alarm(1700)
    try:
        run()
    except Fail as e:
        print("FAIL: %s" % e, file=sys.stderr)
        sys.exit(1)
    except Exception as e:
        print("FAIL: unexpected %r" % e, file=sys.stderr)
        sys.exit(1)
    print("ok")
