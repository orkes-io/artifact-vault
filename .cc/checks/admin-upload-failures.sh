#!/bin/sh
# admin-upload-failures: fault injection + dropped request future + concurrency gate, against av-testserver.
set -eu
cd "$(git rev-parse --show-toplevel)"
command -v python3 >/dev/null 2>&1 || { echo "FAIL: python3 missing"; exit 1; }
cargo build --release -p av-testkit --bin av-testserver >&2 || { echo "FAIL: cargo build of av-testserver failed"; exit 1; }
BIN="$(pwd)/target/release/av-testserver"
[ -x "$BIN" ] || { echo "FAIL: $BIN not built"; exit 1; }
AV_BIN="$BIN" exec python3 -I - <<'PY'
import os, sys, socket, subprocess, tempfile, time, json, re, select

def fail(msg):
    print("FAIL: " + msg)
    cleanup()
    sys.exit(1)

proc = None
def cleanup():
    if proc and proc.poll() is None:
        proc.kill()
        try: proc.wait(5)
        except Exception: pass

ADMIN = "admin-key-for-failure-check-0123456789"
tmp = tempfile.mkdtemp()
outf = open(os.path.join(tmp, "out"), "w+")
env = dict(os.environ, ADMIN_KEY=ADMIN, AV_SEED="none")
proc = subprocess.Popen([os.environ["AV_BIN"]], stdout=outf, stderr=subprocess.DEVNULL, env=env)
port = None
dl = time.time() + 30
while time.time() < dl:
    outf.seek(0)
    m = re.search(r"LISTENING http://127\.0\.0\.1:(\d+)", outf.read())
    if m:
        port = int(m.group(1)); break
    if proc.poll() is not None: fail("av-testserver exited at start")
    time.sleep(0.1)
if not port: fail("av-testserver never printed LISTENING")

def conn():
    s = socket.create_connection(("127.0.0.1", port), timeout=15)
    return s

def read_resp(s, timeout=15):
    s.settimeout(timeout)
    buf = b""
    while b"\r\n\r\n" not in buf:
        d = s.recv(65536)
        if not d: break
        buf += d
    head, _, rest = buf.partition(b"\r\n\r\n")
    lines = head.decode("latin-1").split("\r\n")
    try: status = int(lines[0].split()[1])
    except Exception: fail("unparseable response: %r" % head[:100])
    hdrs = {}
    for l in lines[1:]:
        if ":" in l:
            k, v = l.split(":", 1); hdrs[k.strip().lower()] = v.strip()
    n = int(hdrs.get("content-length", "0") or 0)
    while len(rest) < n:
        d = s.recv(65536)
        if not d: break
        rest += d
    return status, hdrs, rest

def http(method, path, headers=None, body=b""):
    s = conn()
    h = "%s %s HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\nContent-Length: %d\r\n" % (method, path, len(body))
    for k, v in (headers or {}).items(): h += "%s: %s\r\n" % (k, v)
    s.sendall(h.encode() + b"\r\n" + body)
    r = read_resp(s); s.close(); return r

def find(o, key):
    if isinstance(o, dict):
        if key in o and isinstance(o[key], (int, float)): return o[key]
        for v in o.values():
            r = find(v, key)
            if r is not None: return r
    elif isinstance(o, list):
        for v in o:
            r = find(v, key)
            if r is not None: return r
    return None

def stats():
    st, _, b = http("GET", "/__test/stats")
    if st != 200: fail("/__test/stats answered %d" % st)
    j = json.loads(b)
    out = {}
    for k in ("uploads_begun", "uploads_finished", "uploads_aborted", "links", "objects"):
        v = find(j, k)
        if v is None: fail("stats lacks %s" % k)
        out[k] = v
    return out

def poll(pred, secs, what):
    end = time.time() + secs
    while time.time() < end:
        s = stats()
        if pred(s): return s
        time.sleep(0.1)
    fail("timed out waiting for " + what + " (stats=%r)" % stats())

def fault(q):
    st, _, b = http("POST", "/__test/fault?" + q)
    if st >= 300: fail("fault %s answered %d" % (q, st))

BOUND = "----avfail7731"
def parts(data):
    pre = ("--%s\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.bin\"\r\nContent-Type: application/octet-stream\r\n\r\n" % BOUND).encode()
    post = ("\r\n--%s--\r\n" % BOUND).encode()
    return pre, data, post

def start_upload(data, declared_extra=0):
    pre, d, post = parts(data)
    total = len(pre) + len(d) + len(post) + declared_extra
    s = conn()
    h = ("POST /files HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\nX-Admin-Key: %s\r\n"
         "Content-Type: multipart/form-data; boundary=%s\r\nContent-Length: %d\r\n\r\n" % (ADMIN, BOUND, total))
    return s, h.encode() + pre, d, post

def full_upload(data=b"x" * 5000):
    s, head, d, post = start_upload(data)
    s.sendall(head + d + post)
    r = read_resp(s); s.close(); return r

# 1. finish() fails
b = stats()
fault("target=objects&method=finish&count=1&kind=unavailable")
st, h, body = full_upload()
if st != 503: fail("finish failure answered %d, not 503" % st)
if "retry-after" not in h: fail("finish failure 503 lacks Retry-After")
s = poll(lambda s: s["uploads_aborted"] >= b["uploads_aborted"] + 1, 5, "abort after failed finish")
if s["links"] != b["links"]: fail("link record exists after failed finish")
if s["uploads_begun"] != b["uploads_begun"] + 1: fail("expected one begun upload after failed finish")

# 2. links.create fails
b = stats()
fault("target=links&method=create&count=1&kind=unavailable")
st, h, body = full_upload()
if st != 503: fail("create failure answered %d, not 503" % st)
if "retry-after" not in h: fail("create failure 503 lacks Retry-After")
s = stats()
if s["links"] != b["links"]: fail("link record exists after failed create")

# 3. links.get throttled at upload start
b = stats()
fault("target=links&method=get&count=1&kind=throttle")
st, h, body = full_upload()
if st == 401: fail("throttled store answered 401")
if st != 503: fail("throttled link store answered %d, not 503" % st)
if "retry-after" not in h: fail("throttle 503 lacks Retry-After")
s = stats()
if s["uploads_begun"] != b["uploads_begun"] or s["objects"] != b["objects"] or s["links"] != b["links"]:
    fail("throttled upload stored something: %r -> %r" % (b, s))

# 4. client stalls then drops mid-body
b = stats()
sock, head, d, post = start_upload(b"y" * (256 * 1024), declared_extra=8 * 1024 * 1024)
sock.sendall(head + d)
poll(lambda s: s["uploads_begun"] >= b["uploads_begun"] + 1, 5, "upload to begin")
time.sleep(1)
sock.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, b"\x01\x00\x00\x00\x00\x00\x00\x00")
sock.close()
s = poll(lambda s: s["uploads_aborted"] >= b["uploads_aborted"] + 1, 10, "abort after client drop")
if s["links"] != b["links"]: fail("link record exists after client disconnect")
if s["uploads_finished"] != b["uploads_finished"]: fail("dropped upload was finished")

# 5. five concurrent uploads, four slots
b = stats()
ups = [start_upload(bytes([65 + i]) * (256 * 1024)) for i in range(5)]
first = 64 * 1024
for sock, head, d, post in ups:
    sock.sendall(head + d[:first])
    time.sleep(0.05)
def open_now(s): return s["uploads_begun"] - b["uploads_begun"] - (s["uploads_finished"] - b["uploads_finished"]) - (s["uploads_aborted"] - b["uploads_aborted"])
poll(lambda s: s["uploads_begun"] - b["uploads_begun"] >= 4, 5, "four uploads to begin")
for _ in range(15):
    s = stats()
    if open_now(s) > 4 or s["uploads_begun"] - b["uploads_begun"] > 4:
        fail("more than four uploads open at once: %r" % s)
    time.sleep(0.1)
r, _, _ = select.select([ups[4][0]], [], [], 0)
if r: fail("fifth upload was answered instead of waiting")
sock, head, d, post = ups[0]
sock.sendall(d[first:] + post)
st, _, _ = read_resp(sock)
if st != 201: fail("first upload answered %d, not 201" % st)
poll(lambda s: s["uploads_begun"] - b["uploads_begun"] >= 5, 10, "fifth upload to start once a slot freed")
for sock, head, d, post in ups[1:]:
    sock.sendall(d[first:] + post)
for i, (sock, _, _, _) in enumerate(ups[1:], 1):
    st, _, _ = read_resp(sock, 30)
    if st != 201: fail("upload %d answered %d, not 201" % (i, st))
    sock.close()
ups[0][0].close()
s = stats()
if s["links"] != b["links"] + 5: fail("expected five new links, got %d" % (s["links"] - b["links"]))

cleanup()
print("OK admin-upload-failures")
PY
