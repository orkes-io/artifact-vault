#!/usr/bin/env bash
# download-auth: key extraction, 401/404/410/503 ordering, no key echo.
set -u
cd "$(git rev-parse --show-toplevel)" || exit 1
command -v python3 >/dev/null || { echo "FAIL: python3 missing"; exit 1; }
cargo build --release -p av-testkit --bin av-testserver >/dev/null 2>&1 \
  || { echo "FAIL: cargo build of av-testserver failed"; exit 1; }
BIN="$(pwd)/target/release/av-testserver"
[ -x "$BIN" ] || { echo "FAIL: $BIN not built"; exit 1; }
exec python3 -I - "$BIN" <<'PY'
import sys, os, subprocess, threading, time, http.client, base64, json, re, queue

BIN = sys.argv[1]
ADMIN = "admin-key-for-download-auth-check-0123456789"
def fail(msg):
    print("FAIL: " + msg); cleanup(); os._exit(1)

env = dict(os.environ, ADMIN_KEY=ADMIN, AV_SEED="none")
proc = subprocess.Popen([BIN], env=env, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
def cleanup():
    try: proc.kill()
    except Exception: pass
q = queue.Queue()
def rd():
    for line in proc.stdout: q.put(line)
threading.Thread(target=rd, daemon=True).start()
host = port = None
end = time.time() + 20
while time.time() < end and port is None:
    try: line = q.get(timeout=1)
    except queue.Empty:
        if proc.poll() is not None: fail("av-testserver exited early")
        continue
    m = re.search(r"LISTENING http://([\d.]+):(\d+)", line)
    if m: host, port = m.group(1), int(m.group(2))
if port is None: fail("av-testserver never printed LISTENING")

def req(method, path, headers=None, body=None):
    c = http.client.HTTPConnection(host, port, timeout=15)
    try:
        c.request(method, path, body=body, headers=headers or {})
        r = c.getresponse(); data = r.read()
        return r.status, r.reason, {k.lower(): v for k, v in r.getheaders()}, data, r.getheaders()
    except Exception as e:
        fail("%s %s: %s" % (method, path.split("?")[0], e))
    finally:
        c.close()

def upload(content, name, ttl):
    b = "----avb%d" % time.time_ns()
    body = (("--%s\r\nContent-Disposition: form-data; name=\"file\"; filename=\"%s\"\r\n"
             "Content-Type: application/octet-stream\r\n\r\n" % (b, name)).encode()
            + content + ("\r\n--%s--\r\n" % b).encode())
    s, _, h, d, _ = req("POST", "/files?ttl=" + ttl,
        {"X-Admin-Key": ADMIN, "Content-Type": "multipart/form-data; boundary=" + b}, body)
    if s != 201: fail("upload got %d: %r" % (s, d[:200]))
    j = json.loads(d)
    return j["id"], j["api_key"], j["url"]

CA = b"CONTENT-OF-LINK-A-" + b"a" * 2000
CB = b"CONTENT-OF-LINK-B-" + b"b" * 2000
idA, keyA, urlA = upload(CA, "a.bin", "1h")
idB, keyB, urlB = upload(CB, "b.bin", "1h")
pathA = "/f/%s/a.bin" % idA

def basic(pw): return {"Authorization": "Basic " + base64.b64encode(b"anyuser:" + pw.encode()).decode()}

# key forms
for label, path, hd in [("header", pathA, {"X-Api-Key": keyA}), ("basic", pathA, basic(keyA)),
                        ("query", pathA + "?api_key=" + keyA, {}),
                        ("header on /f/id", "/f/" + idA, {"X-Api-Key": keyA})]:
    s, _, _, d, _ = req("GET", path, hd)
    if s != 200 or d != CA: fail("key via %s: status %d, body match %s" % (label, s, d == CA))

# first present wins
s, _, _, d, _ = req("GET", pathA + "?api_key=" + keyA, {"X-Api-Key": keyA[:-1]})
if s != 401 or CA in d: fail("wrong header + right query should be 401, got %d" % s)

# 404
s, _, h, d, _ = req("GET", "/f/AAAAAAAA/x.bin", {"X-Api-Key": keyA})
if s != 404: fail("unknown id gave %d" % s)
if not h.get("content-type", "").startswith("text/plain") or not d.strip() or b"\n" in d.strip() or len(d) > 201:
    fail("404 body not one-sentence text/plain: %r" % d)

# missing vs wrong
s1, _, h1, d1, _ = req("GET", pathA)
if s1 != 401: fail("missing key gave %d" % s1)
if "basic" not in h1.get("www-authenticate", "").lower(): fail("missing key: no Basic WWW-Authenticate")
if not h1.get("content-type", "").startswith("text/plain") or len(d1) > 201 or not d1.strip() or CA in d1:
    fail("missing-key body bad: %r" % d1)
s2, _, h2, d2, _ = req("GET", pathA, {"X-Api-Key": keyA[:-1]})
if s2 != 401: fail("truncated key gave %d" % s2)
if "www-authenticate" not in h2: fail("wrong key: no WWW-Authenticate")
if len(d2) > 201 or not d2.strip() or CA in d2: fail("wrong-key body bad: %r" % d2)
if d1 == d2: fail("missing-key and wrong-key bodies are identical")

# never echo
wrong = "ak_WRONGKEYWRONGKEYWRONGKEYWRONGKEYWRONGKEY123"
for label, path, hd in [("header", pathA, {"X-Api-Key": wrong}), ("basic", pathA, basic(wrong)),
                        ("query", pathA + "?api_key=" + wrong, {})]:
    s, _, _, d, allh = req("GET", path, hd)
    if s != 401: fail("wrong key via %s gave %d" % (label, s))
    blob = d.decode("utf8", "replace") + " ".join(k + ": " + v for k, v in allh)
    if wrong in blob or wrong[:12] in blob: fail("401 echoes key sent via " + label)

# another link's key
s, _, _, d, _ = req("GET", pathA, {"X-Api-Key": keyB})
if s != 401 or CA in d or CB in d: fail("link B key on link A gave %d" % s)

# wrong key on expired link: 401; right key 410
idE, keyE, _ = upload(b"expiring-bytes", "e.bin", "60s")
s, _, _, _, _ = req("POST", "/__test/advance?secs=61")
if s // 100 != 2: fail("advance clock gave %d" % s)
pathE = "/f/%s/e.bin" % idE
s, _, _, d, _ = req("GET", pathE, {"X-Api-Key": keyE[:-1]})
if s != 401: fail("wrong key on expired link gave %d (want 401)" % s)
s, _, _, d, _ = req("GET", pathE, {"X-Api-Key": keyE})
if s != 410: fail("right key on expired link gave %d (want 410)" % s)

# throttling / unavailable: link store; use ids not yet cached by the instance
for kind in ("throttle", "unavailable"):
    s, _, _, _, _ = req("POST", "/__test/fault?target=links&kind=" + kind)
    if s // 100 != 2: fail("fault %s gave %d" % (kind, s))
    for label, path, hd in [("right key", "/f/BBBBBBBB/x.bin", {"X-Api-Key": keyA}),
                            ("wrong key", "/f/CCCCCCCC/x.bin", {"X-Api-Key": wrong}),
                            ("no key", "/f/DDDDDDDD/x.bin", {})]:
        s, _, h, d, _ = req("GET", path, hd)
        if s == 401: fail("%s with %s answered 401" % (kind, label))
        if s != 503: fail("%s with %s answered %d (want 503)" % (kind, label, s))
        if "retry-after" not in h: fail("%s 503 lacks Retry-After" % kind)
    req("POST", "/__test/fault?target=links&kind=off")

cleanup()
print("OK download-auth")
PY
