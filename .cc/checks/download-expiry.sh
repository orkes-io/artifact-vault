#!/usr/bin/env bash
# download-expiry: expired and revoked links answer 410 with the right words; expiry is checked on every request.
set -eu
cd "$(git rev-parse --show-toplevel)"

cargo build --release -p av-testkit --bin av-testserver >&2 || { echo "FAIL: cannot build av-testserver"; exit 1; }
BIN="$PWD/target/release/av-testserver"
[ -x "$BIN" ] || { echo "FAIL: $BIN missing after build"; exit 1; }

exec python3 -I - "$BIN" "$PWD/product/ux/data/links.json" <<'PY'
import sys, os, json, re, subprocess, threading, time, http.client, tempfile, uuid

BIN, LINKS = sys.argv[1], sys.argv[2]
ADMIN = "adm_" + uuid.uuid4().hex + uuid.uuid4().hex
ISO = re.compile(r"\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:Z|[+-]\d{2}:\d{2})")

def fail(msg):
    print("FAIL: " + msg)
    sys.exit(1)

seed = {l["id"]: l for l in json.load(open(LINKS))["links"]}
exp, rev = seed["EdgEexp1"], seed["EdgErev1"]

env = dict(os.environ, ADMIN_KEY=ADMIN, AV_SEED="named", AV_SEED_CAP="65536", AV_SEED_BIG_CAP="65536")
proc = subprocess.Popen([BIN], env=env, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
port = [None]
def reader():
    for line in proc.stdout:
        m = re.match(r"LISTENING http://127\.0\.0\.1:(\d+)", line.strip())
        if m and port[0] is None:
            port[0] = int(m.group(1))
threading.Thread(target=reader, daemon=True).start()

def main():
    t0 = time.time()
    while port[0] is None:
        if proc.poll() is not None:
            fail("av-testserver exited before LISTENING")
        if time.time() - t0 > 60:
            fail("av-testserver never printed LISTENING within 60s")
        time.sleep(0.05)

    def req(method, path, headers=None, body=None):
        c = http.client.HTTPConnection("127.0.0.1", port[0], timeout=20)
        try:
            c.request(method, path, body=body, headers=headers or {})
            r = c.getresponse()
            data = r.read()
            return r.status, {k.lower(): v for k, v in r.getheaders()}, data
        except Exception as e:
            fail("%s %s raised %r" % (method, path.split("?")[0], e))
        finally:
            c.close()

    def check_410(label, status, hdrs, body, must):
        if status != 410:
            fail("%s: expected 410, got %d (%r)" % (label, status, body[:120]))
        if not hdrs.get("content-type", "").startswith("text/plain"):
            fail("%s: content-type not text/plain: %r" % (label, hdrs.get("content-type")))
        text = body.decode("utf-8", "replace")
        if len(text.strip()) > 200 or len(text.strip()) == 0:
            fail("%s: body length %d not in 1..200" % (label, len(text.strip())))
        if len(text.strip().splitlines()) != 1:
            fail("%s: body is not one line: %r" % (label, text))
        low = text.lower()
        if "new link" not in low or "ask" not in low:
            fail("%s: body does not tell the client to ask for a new link: %r" % (label, text))
        if len(body) > 400:
            fail("%s: file bytes in a 410" % label)
        must(text)

    def exp_must(text):
        if not ISO.search(text):
            fail("expired body has no ISO-8601 time: %r" % text)
        if "expire" not in text.lower():
            fail("expired body does not say it expired: %r" % text)

    def rev_must(text):
        low = text.lower()
        if "revok" not in low or "sender" not in low:
            fail("revoked body does not say the sender revoked it: %r" % text)

    # 1) seeded expired link, right key
    st, h, b = req("GET", "/f/%s/%s" % (exp["id"], exp["name"]), {"X-Api-Key": exp["api_key"]})
    check_410("seeded expired", st, h, b, exp_must)
    # ... also via the short form and Basic auth
    import base64
    st, h, b = req("GET", "/f/%s" % exp["id"], {"Authorization": "Basic " + base64.b64encode(b"x:" + exp["api_key"].encode()).decode()})
    check_410("seeded expired (basic, /f/id)", st, h, b, exp_must)

    # 2) seeded revoked link, right key
    st, h, b = req("GET", "/f/%s/%s" % (rev["id"], rev["name"]), {"X-Api-Key": rev["api_key"]})
    check_410("seeded revoked", st, h, b, rev_must)

    # 3) wrong key on dead links is 401, not 410
    for l in (exp, rev):
        st, h, b = req("GET", "/f/%s/%s" % (l["id"], l["name"]), {"X-Api-Key": l["api_key"][:-1]})
        if st != 401:
            fail("wrong key on %s: expected 401, got %d" % (l["id"], st))

    # 4) upload with ttl=60s, download while live, advance clock, request again
    boundary = "----avb" + uuid.uuid4().hex
    content = os.urandom(4096)
    parts = (
        ("--%s\r\nContent-Disposition: form-data; name=\"file\"; filename=\"live.bin\"\r\n"
         "Content-Type: application/octet-stream\r\n\r\n" % boundary).encode()
        + content + ("\r\n--%s--\r\n" % boundary).encode()
    )
    st, h, b = req("POST", "/files?ttl=60s&note=live", {
        "X-Admin-Key": ADMIN,
        "Content-Type": "multipart/form-data; boundary=" + boundary,
    }, parts)
    if st != 201:
        fail("upload expected 201, got %d (%r)" % (st, b[:150]))
    up = json.loads(b)
    key, lid, expires = up["api_key"], up["id"], up["expires"]
    path = "/f/%s/live.bin" % lid
    st, h, b = req("GET", path, {"X-Api-Key": key})
    if st != 200 or b != content:
        fail("live link before expiry: expected 200 with the bytes, got %d" % st)

    st, _, b = req("POST", "/__test/advance?secs=61")
    if st // 100 != 2:
        fail("/__test/advance answered %d" % st)

    def live_exp_must(text):
        exp_must(text)
        if expires[:19] not in text:
            fail("expired body does not state the link's expiry %s: %r" % (expires, text))
    st, h, b = req("GET", path, {"X-Api-Key": key})
    check_410("live link after clock passes expiry", st, h, b, live_exp_must)

    # 5) revoke a live link then request it again
    boundary2 = "----avb" + uuid.uuid4().hex
    parts2 = parts.replace(boundary.encode(), boundary2.encode())
    st, h, b = req("POST", "/files?ttl=30d", {
        "X-Admin-Key": ADMIN,
        "Content-Type": "multipart/form-data; boundary=" + boundary2,
    }, parts2)
    if st != 201:
        fail("second upload expected 201, got %d" % st)
    up2 = json.loads(b)
    p2 = "/f/%s/live.bin" % up2["id"]
    st, _, b = req("GET", p2, {"X-Api-Key": up2["api_key"]})
    if st != 200:
        fail("second link before revoke: expected 200, got %d" % st)
    st, _, b = req("DELETE", "/files/%s" % up2["id"], {"X-Admin-Key": ADMIN})
    if st // 100 != 2:
        fail("revoke answered %d" % st)
    st, h, b = req("GET", p2, {"X-Api-Key": up2["api_key"]})
    check_410("live link right after revoke", st, h, b, rev_must)

    print("OK download-expiry")

try:
    main()
finally:
    proc.terminate()
    try:
        proc.wait(5)
    except Exception:
        proc.kill()
PY
