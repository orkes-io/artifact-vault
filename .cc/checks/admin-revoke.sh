#!/bin/sh
# admin-revoke: DELETE /files/{id} behaviour against av-testserver.
set -eu
cd "$(git rev-parse --show-toplevel)"
command -v python3 >/dev/null 2>&1 || { echo "FAIL: python3 missing"; exit 1; }
cargo build --release -p av-testkit --bin av-testserver >/dev/null 2>&1 || { echo "FAIL: cargo build av-testserver failed"; exit 1; }
BIN="$(pwd)/target/release/av-testserver"
[ -x "$BIN" ] || { echo "FAIL: $BIN not built"; exit 1; }
exec python3 -I - "$BIN" <<'PY'
import sys, os, subprocess, threading, time, json, uuid, urllib.request, urllib.error

BIN = sys.argv[1]
ADMIN = "adm-" + uuid.uuid4().hex + "-xxxx"
def fail(msg):
    print("FAIL: " + msg); sys.stdout.flush(); os._exit(1)

env = dict(os.environ, ADMIN_KEY=ADMIN, AV_SEED="none")
p = subprocess.Popen([BIN], env=env, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
base = [None]
def rd():
    for line in p.stdout:
        if line.startswith("LISTENING ") and base[0] is None:
            base[0] = line.split(None, 1)[1].strip()
threading.Thread(target=rd, daemon=True).start()
t0 = time.time()
while base[0] is None and time.time() - t0 < 15 and p.poll() is None:
    time.sleep(0.05)
if base[0] is None:
    p.kill(); fail("av-testserver did not print LISTENING within 15s")
B = base[0].rstrip("/")

def req(method, path, headers=None, data=None):
    r = urllib.request.Request(B + path, data=data, method=method, headers=headers or {})
    try:
        with urllib.request.urlopen(r, timeout=15) as resp:
            return resp.status, dict(resp.headers), resp.read()
    except urllib.error.HTTPError as e:
        return e.code, dict(e.headers), e.read()

def upload(content=b"hello revoke world", name="rel.zip", ttl="30d", note="for acme; ok"):
    bd = "----b" + uuid.uuid4().hex
    body = (f'--{bd}\r\nContent-Disposition: form-data; name="file"; filename="{name}"\r\n'
            f'Content-Type: application/octet-stream\r\n\r\n').encode() + content + f"\r\n--{bd}--\r\n".encode()
    from urllib.parse import quote
    q = f"?ttl={quote(ttl)}&note={quote(note)}"
    s, h, b = req("POST", "/files" + q, {"X-Admin-Key": ADMIN, "Content-Type": "multipart/form-data; boundary=" + bd}, body)
    if s != 201: fail(f"upload got {s}: {b[:200]!r}")
    return json.loads(b), content

def dl(j, key=None):
    return req("GET", "/f/" + j["id"] + "/" + j["name"], {"X-Api-Key": key if key is not None else j["api_key"]})

try:
    # 1. no key / wrong key
    j, content = upload()
    for hdr, label in (({}, "no key"), ({"X-Admin-Key": "wrong-" + ADMIN}, "wrong key")):
        s, h, b = req("DELETE", "/files/" + j["id"], hdr)
        if s != 401: fail(f"revoke with {label} answered {s}, want 401")
    s, h, b = dl(j)
    if s != 200 or b != content: fail(f"link no longer downloads after refused revokes (status {s})")

    # 2. live revoke
    s, h, b = req("DELETE", "/files/" + j["id"], {"X-Admin-Key": ADMIN})
    if s != 200: fail(f"revoke answered {s}, want 200: {b[:200]!r}")
    r1 = json.loads(b)
    for k in ("id", "name", "revoked_at"):
        if not r1.get(k): fail(f"revoke body lacks {k}: {r1}")
    if r1["id"] != j["id"]: fail("revoke body id mismatch")
    if r1.get("note") != "for acme; ok": fail(f"revoke note wrong: {r1.get('note')!r}")
    if "api_key" in r1 or j["api_key"] in b.decode(): fail("revoke body leaks api_key")
    s, h, b = dl(j)
    if s != 410: fail(f"download after revoke answered {s}, want 410")
    if b"revoked" not in b.lower(): fail(f"410 body does not say revoked: {b!r}")
    if content in b: fail("410 body contains file bytes")

    # 3. second revoke same revoked_at
    s, h, b = req("DELETE", "/files/" + j["id"], {"X-Admin-Key": ADMIN})
    if s != 200: fail(f"second revoke answered {s}")
    if json.loads(b).get("revoked_at") != r1["revoked_at"]: fail("second revoke changed revoked_at")

    # 4. unknown / malformed ids
    for bad in ("zzzzzzzz", "x", "0OIl0OIl", "../etc"):
        s, h, b = req("DELETE", "/files/" + bad, {"X-Admin-Key": ADMIN})
        if s != 404: fail(f"revoke of {bad!r} answered {s}, want 404")
        if not b.strip(): fail("404 has empty body")

    # 5. throttled link store
    j2, content2 = upload(name="two.zip")
    s, h, b = req("POST", "/__test/fault?target=links&kind=throttle&count=1")
    if s // 100 != 2: fail(f"fault injection failed: {s} {b[:100]!r}")
    s, h, b = req("DELETE", "/files/" + j2["id"], {"X-Admin-Key": ADMIN})
    lower = {k.lower(): v for k, v in h.items()}
    if s != 503: fail(f"throttled revoke answered {s}, want 503")
    if "retry-after" not in lower: fail("503 lacks Retry-After")
    req("POST", "/__test/fault?target=links&kind=off")
    s, h, b = dl(j2)
    if s != 200 or b != content2: fail(f"link changed by failed revoke (download {s})")

    # 6. expired link revoke
    j3, _ = upload(name="three.zip", ttl="60s")
    s, h, b = req("POST", "/__test/advance?secs=61")
    if s // 100 != 2: fail(f"advance failed {s}")
    s, h, b = dl(j3)
    if s != 410: fail(f"expired link answered {s}, want 410")
    s, h, b = req("DELETE", "/files/" + j3["id"], {"X-Admin-Key": ADMIN})
    if s != 200: fail(f"revoke of expired link answered {s}, want 200")
    if not json.loads(b).get("revoked_at"): fail("expired revoke lacks revoked_at")
    s, h, b = dl(j3)
    if s != 410 or b"revoked" not in b.lower(): fail(f"expired+revoked link not in revoked state: {s} {b!r}")
    print("OK")
finally:
    p.kill()
PY
