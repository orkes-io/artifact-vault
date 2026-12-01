#!/bin/sh
# admin-upload-contract: POST /files contract, driven over HTTP against av-testserver (build_router + MemStore).
set -eu
cd "$(git rev-parse --show-toplevel)"
cargo build --release -p av-testkit --bin av-testserver >&2 || { echo "FAIL: cargo build of av-testserver failed"; exit 1; }
BIN="$(pwd)/target/release/av-testserver"
[ -x "$BIN" ] || { echo "FAIL: $BIN missing"; exit 1; }
command -v python3 >/dev/null || { echo "FAIL: python3 missing"; exit 1; }
AV_BIN="$BIN" exec python3 -I - <<'PY'
import os, sys, subprocess, threading, queue, json, re, hashlib, socket, http.client, time, random
from datetime import datetime, timezone
from urllib.parse import urlparse

ADMIN = "admin-key-0123456789abcdef"
def fail(msg):
    print("FAIL: " + msg); sys.stdout.flush(); cleanup(); os._exit(1)

env = dict(os.environ, ADMIN_KEY=ADMIN, AV_SEED="none")
proc = subprocess.Popen([os.environ["AV_BIN"]], stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, env=env, text=True)
def cleanup():
    try: proc.kill()
    except Exception: pass
q = queue.Queue()
def rd():
    for line in proc.stdout: q.put(line)
threading.Thread(target=rd, daemon=True).start()
base = None
dl = time.time() + 20
while time.time() < dl:
    try: line = q.get(timeout=0.5)
    except queue.Empty:
        if proc.poll() is not None: fail("av-testserver exited early")
        continue
    m = re.search(r"LISTENING (http://\S+)", line)
    if m: base = m.group(1); break
if not base: fail("av-testserver never printed LISTENING")
u = urlparse(base); HOST, PORT = u.hostname, u.port

def req(method, path, headers=None, body=None, timeout=60):
    c = http.client.HTTPConnection(HOST, PORT, timeout=timeout)
    try:
        c.request(method, path, body=body, headers=headers or {})
        r = c.getresponse(); data = r.read()
        return r.status, {k.lower(): v for k, v in r.getheaders()}, data
    finally: c.close()

def find(d, key):
    if isinstance(d, dict):
        if key in d: return d[key]
        for v in d.values():
            r = find(v, key)
            if r is not None: return r
    return None
def stats():
    s, _, b = req("GET", "/__test/stats")
    if s != 200: fail("/__test/stats gave %d" % s)
    d = json.loads(b)
    return {k: (d[k] if k in d else find(d, k)) for k in ("uploads_begun", "uploads_finished", "uploads_aborted", "links", "objects", "facts")}
def settle():
    time.sleep(0.5)
    return stats()

B = "----avboundary7"
def part(name, value, filename=None):
    h = 'Content-Disposition: form-data; name="%s"' % name
    if filename is not None: h += '; filename="%s"' % filename
    if isinstance(value, str): value = value.encode()
    return ("--%s\r\n%s\r\n\r\n" % (B, h)).encode() + value + b"\r\n"
def multipart(parts): return b"".join(parts) + ("--%s--\r\n" % B).encode()
CT = {"Content-Type": "multipart/form-data; boundary=" + B}
def post(query, parts, key=ADMIN, extra=None):
    h = dict(CT)
    if key is not None: h["X-Admin-Key"] = key
    h.update(extra or {})
    return req("POST", "/files" + query, h, multipart(parts))

def check_err(r, status, what, words=()):
    s, h, b = r
    if s != status: fail("%s: expected %d got %d (%r)" % (what, status, s, b[:120]))
    if not h.get("content-type", "").startswith("text/plain"): fail(what + ": body not text/plain")
    t = b.decode("utf-8", "replace")
    if not t.strip() or t.count("\n") > 1: fail(what + ": body not one sentence: %r" % t)
    for w in words:
        if w.lower() not in t.lower(): fail("%s: body lacks %r: %r" % (what, w, t))
    return t

def iso(s): return datetime.strptime(s, "%Y-%m-%dT%H:%M:%SZ").replace(tzinfo=timezone.utc)
small = b"hello artifact"

# 1. admin key
s0 = stats()
t1 = check_err(post("", [part("file", small, "a.bin")], key=None), 401, "no admin key")
t2 = check_err(post("", [part("file", small, "a.bin")], key="wrong-admin-key-xxxxxxxx"), 401, "wrong admin key")
if t1 == t2: fail("missing and wrong admin key bodies are identical")
s1 = settle()
if (s1["uploads_begun"], s1["links"], s1["objects"]) != (s0["uploads_begun"], s0["links"], s0["objects"]): fail("rejected admin-key requests stored something")

# 2/3. bad ttl
for ttl in ("0", "59s", "366", "abc"):
    words = ("60s", "365d") if ttl != "abc" else ()
    check_err(post("?ttl=" + ttl, [part("file", small, "a.bin")]), 400, "ttl=" + ttl, words)
s1 = settle()
if s1["uploads_begun"] != s0["uploads_begun"] or s1["links"] != s0["links"]: fail("bad ttl reached begin_upload or created a link")

# 4. invalid name / note
check_err(post("?name=a%2Fb", [part("file", small, "a.bin")]), 400, "name with slash", ("name",))
check_err(post("?name=..", [part("file", small, "a.bin")]), 400, "name ..", ("name",))
check_err(post("?note=" + "x" * 201, [part("file", small, "a.bin")]), 400, "long note", ("note",))
s1 = settle()
if s1["uploads_begun"] != s0["uploads_begun"] or s1["links"] != s0["links"]: fail("invalid name/note reached begin_upload")

# 5. success shape, ttl forms
B58 = re.compile(r"^[1-9A-HJ-NP-Za-km-z]{8}$")
def ok_upload(query, parts, what):
    s, h, b = post(query, parts)
    if s != 201: fail("%s: expected 201 got %d %r" % (what, s, b[:150]))
    d = json.loads(b); d["_h"] = h; d["_t"] = time.time(); return d
def expect_ttl(d, secs, what):
    exp = iso(d["expires_at"]).timestamp()
    if abs(exp - (d["_t"] + secs)) > 30: fail("%s: expires_at off (%s)" % (what, d["expires_at"]))
    if d.get("expires") != d["expires_at"]: fail(what + ": expires != expires_at")
for q, secs in (("?ttl=30", 30 * 86400), ("?ttl=90m", 5400), ("?ttl=12h", 43200), ("?ttl=60s", 60), ("", 30 * 86400)):
    d = ok_upload(q, [part("file", small, "a.bin")], "ttl " + q)
    expect_ttl(d, secs, "ttl " + q)

# 6. form fields before the file
d = ok_upload("", [part("ttl", "90m"), part("name", "custom.bin"), part("note", "form note"), part("file", small, "orig.bin")], "form fields")
expect_ttl(d, 5400, "form ttl")
if d["name"] != "custom.bin" or d.get("note") != "form note": fail("form name/note not used")
sb = stats()
check_err(post("", [part("ttl", "abc"), part("file", small, "a.bin")]), 400, "bad form ttl")
sa = settle()
if sa["uploads_begun"] != sb["uploads_begun"] or sa["links"] != sb["links"]: fail("bad form ttl stored something")

# 7. ~20 MiB irregular chunks, note with semicolon, utf-8 filename-less check first
rnd = random.Random(7)
data = rnd.randbytes(20 * 1024 * 1024 + 12345)
note = "Helios Bank prod; ticket SUP-4812"
head = part("note", note)
pre = head + ("--%s\r\nContent-Disposition: form-data; name=\"file\"; filename=\"big.zip\"\r\nContent-Type: application/zip\r\n\r\n" % B).encode()
post_ = ("\r\n--%s--\r\n" % B).encode()
total = len(pre) + len(data) + len(post_)
c = http.client.HTTPConnection(HOST, PORT, timeout=120)
c.putrequest("POST", "/files?ttl=30d"); c.putheader("X-Admin-Key", ADMIN)
c.putheader("Content-Type", CT["Content-Type"]); c.putheader("Content-Length", str(total)); c.endheaders()
c.send(pre); i = 0
while i < len(data):
    n = rnd.choice((1, 7, 4096, 65537, 300001, 1048576)); c.send(data[i:i + n]); i += n
c.send(post_)
r = c.getresponse(); b = r.read(); c.close()
if r.status != 201: fail("big upload: %d %r" % (r.status, b[:150]))
d = json.loads(b)
if not B58.match(d["id"]): fail("id not 8-char base58: " + d["id"])
if not (d["api_key"].startswith("ak_") and len(d["api_key"]) == 46): fail("api_key shape")
if d["size"] != len(data): fail("size %s != %d" % (d["size"], len(data)))
if d["sha256"] != hashlib.sha256(data).hexdigest(): fail("sha256 mismatch on multi-chunk upload")
if not d["url"].endswith("/f/%s/big.zip" % d["id"]): fail("url shape: " + d["url"])
if r.getheader("Location") != d["url"]: fail("Location != url")
if d.get("expires") != d.get("expires_at"): fail("expires != expires_at")
if d.get("note") != note: fail("note altered: %r" % d.get("note"))
for k in ("size_human", "uploaded_at", "commands", "handoff", "short_url", "name"):
    if k not in d: fail("201 lacks " + k)
# 8. immediate download
path = urlparse(d["url"]).path
s, h, body = req("GET", path, {"X-Api-Key": d["api_key"]}, timeout=120)
if s != 200: fail("immediate download gave %d" % s)
if hashlib.sha256(body).hexdigest() != d["sha256"]: fail("downloaded bytes differ from uploaded")

# 9. UTF-8 filename
d = ok_upload("", [part("file", small, "my build ü.zip")], "utf8 name")
if d["name"] != "my build ü.zip": fail("name: %r" % d["name"])
if not d["url"].endswith("/my%20build%20%C3%BC.zip"): fail("url not percent-encoded: " + d["url"])

# 10. malformed
s0 = stats()
check_err(post("", [part("file", b"", "e.bin")]), 400, "empty file", ("empty",))
check_err(post("", [part("file", small, "a.bin"), part("ttl", "30d")]), 400, "field after file", ("ttl",))
check_err(post("", [part("ttl", "30d")]), 400, "missing file", ("file",))
check_err(req("POST", "/files", {"X-Admin-Key": ADMIN, "Content-Type": "application/json"}, b'{"a":1}'), 400, "non-multipart", ("multipart",))
s1 = settle()
if s1["links"] != s0["links"]: fail("a malformed upload created a link")
if s1["objects"] != s0["objects"]: fail("a malformed upload left an object")
if s1["uploads_begun"] != s0["uploads_begun"] and s1["uploads_finished"] != s0["uploads_finished"]: fail("a malformed upload finished a stored upload")
if s1["uploads_finished"] != s0["uploads_finished"]: fail("a malformed upload was finished")

# 11. over 5 GiB announced
sk = socket.create_connection((HOST, PORT), timeout=10)
sk.sendall(("POST /files HTTP/1.1\r\nHost: x\r\nX-Admin-Key: %s\r\nContent-Type: multipart/form-data; boundary=%s\r\nContent-Length: %d\r\n\r\n" % (ADMIN, B, 6 * 1024 ** 3)).encode())
buf = b""
try:
    while b"\r\n\r\n" not in buf:
        x = sk.recv(4096)
        if not x: break
        buf += x
except socket.timeout: fail("no answer to a 6 GiB Content-Length within 10 s")
sk.close()
if not buf.startswith(b"HTTP/1.1 413"): fail("6 GiB upload: expected 413, got %r" % buf[:40])
s2 = settle()
if s2["uploads_begun"] != s1["uploads_begun"] or s2["links"] != s1["links"]: fail("oversize request stored something")

print("OK admin-upload-contract")
cleanup(); os._exit(0)
PY
