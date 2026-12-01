import os, re, socket, subprocess, sys, threading, time, http.server, socketserver, json, urllib.request

ROOT = os.getcwd()
BIN = os.path.join(ROOT, "target", "release", "artifact-vault")
BUCKET = "av-probe-bucket"
PREFIX = "/av-probe/prefix"


def fail(msg):
    print("FAIL: " + msg)
    sys.exit(1)


def free_port():
    s = socket.socket()
    s.bind(("127.0.0.1", 0))
    p = s.getsockname()[1]
    s.close()
    return p


class Fake(http.server.BaseHTTPRequestHandler):
    mode = "nobucket"
    protocol_version = "HTTP/1.1"

    def log_message(self, *a):
        pass

    def _send(self, code, body=b"", ctype="application/xml", extra=None):
        self.send_response(code)
        self.send_header("Content-Type", ctype)
        self.send_header("Content-Length", str(len(body)) if self.command != "HEAD" else str(len(body)))
        for k, v in (extra or {}).items():
            self.send_header(k, v)
        self.end_headers()
        if self.command != "HEAD":
            self.wfile.write(body)

    def _handle(self):
        n = int(self.headers.get("Content-Length") or 0)
        if n:
            self.rfile.read(n)
        target = self.headers.get("X-Amz-Target", "")
        if target.startswith("AmazonSSM"):
            if self.mode == "denyssm":
                b = json.dumps({"__type": "AccessDeniedException", "message": "not allowed"}).encode()
                self._send(400, b, "application/x-amz-json-1.1", {"X-Amzn-ErrorType": "AccessDeniedException"})
            else:
                self._send(200, b'{"Parameters":[],"Parameter":{}}', "application/x-amz-json-1.1")
            return
        # S3
        if self.mode == "nobucket":
            b = b'<?xml version="1.0" encoding="UTF-8"?><Error><Code>NoSuchBucket</Code><Message>The specified bucket does not exist</Message></Error>'
            self._send(404, b, "application/xml", {"x-amz-error-code": "NoSuchBucket"})
        else:
            if self.command == "GET":
                b = b'<?xml version="1.0" encoding="UTF-8"?><ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><Name>x</Name><Prefix></Prefix><KeyCount>0</KeyCount><MaxKeys>1</MaxKeys><IsTruncated>false</IsTruncated></ListBucketResult>'
                self._send(200, b)
            else:
                self._send(200, b"")

    do_GET = do_HEAD = do_POST = do_PUT = do_DELETE = _handle


class TS(socketserver.ThreadingMixIn, http.server.HTTPServer):
    daemon_threads = True


def run_case(name, endpoint, must, extra_any=None):
    port = free_port()
    env = {
        "PATH": os.environ.get("PATH", ""),
        "HOME": os.environ.get("TMPDIR", "/tmp"),
        "AWS_REGION": "us-east-1",
        "S3_BUCKET": BUCKET,
        "SSM_PREFIX": PREFIX,
        "ADMIN_KEY": "probe-admin-key-0123456789abcdef",
        "AWS_ENDPOINT_URL": endpoint,
        "AWS_ACCESS_KEY_ID": "AKIAFAKEFAKEFAKE",
        "AWS_SECRET_ACCESS_KEY": "fakefakefakefakefakefakefakefakefakefake",
        "AWS_EC2_METADATA_DISABLED": "true",
        "PORT": str(port),
    }
    start = time.time()
    p = subprocess.Popen([BIN], env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    listened = []
    stop = threading.Event()

    def watch():
        while not stop.is_set():
            try:
                with socket.create_connection(("127.0.0.1", port), timeout=0.2):
                    listened.append(1)
                    return
            except OSError:
                time.sleep(0.05)

    t = threading.Thread(target=watch, daemon=True)
    t.start()
    try:
        out, err = p.communicate(timeout=14)
    except subprocess.TimeoutExpired:
        p.kill()
        p.communicate()
        stop.set()
        fail(f"{name}: process still running after 14s")
    stop.set()
    elapsed = time.time() - start
    if p.returncode == 0:
        fail(f"{name}: exited 0")
    if elapsed > 10.5:
        fail(f"{name}: took {elapsed:.1f}s, over 10s")
    if listened:
        fail(f"{name}: process listened on its port before failing")
    text = out + err
    if re.search(r"listening on|listening at", text, re.I):
        fail(f"{name}: output claims it is listening")
    for m in must:
        if m not in text:
            fail(f"{name}: output lacks {m!r}: {text.strip()[:200]!r}")
    if extra_any and not re.search(extra_any, text, re.I):
        fail(f"{name}: output lacks a timeout code matching {extra_any!r}: {text.strip()[:200]!r}")
    for k in ("probe-admin-key-0123456789abcdef", "probe-admin-ke"):
        if k in text:
            fail(f"{name}: output leaks the admin key")


if not os.path.isfile(BIN):
    fail("target/release/artifact-vault not built")

servers = []
try:
    for mode, must in (("nobucket", [BUCKET, "NoSuchBucket"]), ("denyssm", [PREFIX, "AccessDeniedException"])):
        Fake.mode = mode
        srv = TS(("127.0.0.1", 0), type("H" + mode, (Fake,), {"mode": mode}))
        servers.append(srv)
        threading.Thread(target=srv.serve_forever, daemon=True).start()
        run_case(mode, f"http://127.0.0.1:{srv.server_address[1]}", must)

    hang = socket.socket()
    hang.bind(("127.0.0.1", 0))
    hang.listen(64)
    conns = []

    def acc():
        while True:
            try:
                c, _ = hang.accept()
                conns.append(c)
            except OSError:
                return

    threading.Thread(target=acc, daemon=True).start()
    run_case("hang", f"http://127.0.0.1:{hang.getsockname()[1]}", [BUCKET],
             r"timeout|timed out|TimedOut|DispatchFailure|RequestTimeout")
    hang.close()
finally:
    for s in servers:
        s.shutdown()
print("OK")
