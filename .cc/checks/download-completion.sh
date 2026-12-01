#!/usr/bin/env bash
# download-completion: completed downloads are recorded exactly once, never for partial/HEAD/refused requests.
set -eu
cd "$(git rev-parse --show-toplevel)"
command -v python3 >/dev/null || { echo "FAIL: python3 missing"; exit 1; }
cargo build --release -p av-testkit --bin av-testserver >/dev/null 2>&1 || { echo "FAIL: cargo build av-testserver failed"; exit 1; }
BIN="$PWD/target/release/av-testserver"
[ -x "$BIN" ] || { echo "FAIL: $BIN not built"; exit 1; }
exec python3 -I - "$BIN" <<'PY'
import sys, os, subprocess, threading, time, json, socket, hashlib, urllib.request, urllib.error, urllib.parse

BIN = sys.argv[1]
ADMIN = "adminkey-0123456789abcdef"
def fail(m):
    print("FAIL: " + m); sys.stdout.flush(); os._exit(1)

env = dict(os.environ, ADMIN_KEY=ADMIN, AV_SEED="none")
p = subprocess.Popen([BIN], env=env, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
base = [None]
def rd():
    for line in p.stdout:
        if line.startswith("LISTENING "):
            base[0] = line.split(None, 1)[1].strip()
threading.Thread(target=rd, daemon=True).start()
dl = time.time() + 15
while base[0] is None and time.time() < dl:
    if p.poll() is not None: fail("test server exited early")
    time.sleep(0.05)
if base[0] is None: fail("test server never printed LISTENING")
B = base[0]
host, port = B.split("//")[1].split(":"); port = int(port)

def req(method, path, headers=None, data=None, timeout=20):
    r = urllib.request.Request(B + path, method=method, headers=headers or {}, data=data)
    try:
        with urllib.request.urlopen(r, timeout=timeout) as f:
            return f.status, dict(f.headers), f.read()
    except urllib.error.HTTPError as e:
        return e.code, dict(e.headers), e.read()

def records():
    s, _, b = req("GET", "/__test/stats")
    if s != 200: fail("stats endpoint status %d" % s)
    v = json.loads(b)["download_records"]
    return len(v) if isinstance(v, (list, dict)) else int(v)

def upload(size, ttl="30d"):
    data = os.urandom(1024) * (size // 1024)
    bd = "----avboundary7x"
    body = (("--%s\r\nContent-Disposition: form-data; name=\"file\"; filename=\"rel.bin\"\r\nContent-Type: application/octet-stream\r\n\r\n" % bd).encode()
            + data + ("\r\n--%s--\r\n" % bd).encode())
    s, _, b = req("POST", "/files?ttl=" + ttl, {"X-Admin-Key": ADMIN, "Content-Type": "multipart/form-data; boundary=" + bd}, body, 60)
    if s != 201: fail("upload status %d" % s)
    j = json.loads(b)
    return j["id"], j["api_key"], len(data)

def wait_count(n, what):
    dl = time.time() + 5
    while time.time() < dl:
        if records() == n: break
        time.sleep(0.1)
    time.sleep(1.0)  # settle: catch a late extra record
    c = records()
    if c != n: fail("%s: expected %d download records, found %d" % (what, n, c))

def raw(path, key, rng=None, read_limit=None, until_close=True):
    s = socket.create_connection((host, port), timeout=15)
    h = "GET %s HTTP/1.1\r\nHost: x\r\nX-Api-Key: %s\r\nConnection: close\r\n" % (path, key)
    if rng: h += "Range: %s\r\n" % rng
    s.sendall((h + "\r\n").encode())
    buf = b""
    while b"\r\n\r\n" not in buf:
        c = s.recv(65536)
        if not c: break
        buf += c
    head, _, rest = buf.partition(b"\r\n\r\n")
    status = int(head.split(b"\r\n")[0].split()[1])
    got = len(rest)
    while read_limit is None or got < read_limit:
        c = s.recv(65536)
        if not c: break
        got += len(c)
    s.close()
    return status, got

try:
    SIZE = 64 * 1024 * 1024
    id1, k1, n = upload(SIZE)
    path = "/f/%s/rel.bin" % id1
    base_n = records()

    # full transfer counts once
    s, h, b = req("GET", path, {"X-Api-Key": k1}, timeout=60)
    if s != 200 or len(b) != n: fail("full download status %d len %d" % (s, len(b)))
    wait_count(base_n + 1, "full transfer")

    # abandoned transfer counts zero
    st, got = raw(path, k1, read_limit=1024 * 1024)
    if st != 200: fail("partial read status %d" % st)
    wait_count(base_n + 1, "abandoned transfer")

    # resumed: partial read, abandon, then Range to the end => exactly +1 for the sequence
    st, got = raw(path, k1, read_limit=1024 * 1024)
    wait_count(base_n + 1, "partial before resume")
    start = 40 * 1024 * 1024
    st, got = raw(path, k1, rng="bytes=%d-" % start)
    if st != 206 or got != n - start: fail("resume status %d bytes %d (want 206, %d)" % (st, got, n - start))
    wait_count(base_n + 2, "resumed transfer")

    # HEAD counts zero
    s, h, b = req("HEAD", path, {"X-Api-Key": k1})
    if s != 200: fail("HEAD status %d" % s)
    wait_count(base_n + 2, "HEAD")

    # wrong key, no key
    s, _, _ = req("GET", path, {"X-Api-Key": k1[:-1]})
    if s != 401: fail("wrong key status %d" % s)
    s, _, _ = req("GET", path)
    if s != 401: fail("no key status %d" % s)
    wait_count(base_n + 2, "wrong/missing key")

    # range past the end
    s, h, _ = req("GET", path, {"X-Api-Key": k1, "Range": "bytes=%d-" % n})
    if s != 416: fail("range past end status %d" % s)
    wait_count(base_n + 2, "416")

    # expired link
    id2, k2, _ = upload(1024 * 1024, "60s")
    s, _, _ = req("POST", "/__test/advance?secs=61")
    if s // 100 != 2: fail("advance status %d" % s)
    before = records()
    s, _, _ = req("GET", "/f/%s/rel.bin" % id2, {"X-Api-Key": k2})
    if s != 410: fail("expired link status %d" % s)
    wait_count(before, "expired link")
    print("OK download-completion")
finally:
    p.kill()
PY
