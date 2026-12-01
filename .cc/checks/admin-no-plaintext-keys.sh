#!/bin/sh
# admin-no-plaintext-keys: keys are stored only as hashes and never reach service output.
set -eu
cd "$(git rev-parse --show-toplevel)"
command -v python3 >/dev/null || { echo "FAIL: python3 missing"; exit 1; }
cargo build --release -p av-testkit --bin av-testserver >&2 || { echo "FAIL: cannot build av-testserver"; exit 1; }
BIN="$(pwd)/target/release/av-testserver"
[ -x "$BIN" ] || { echo "FAIL: $BIN not built"; exit 1; }
exec python3 -I - "$BIN" <<'PY'
import sys, os, subprocess, time, tempfile, hashlib, json, re, secrets, base64, http.client, urllib.parse, shutil

binp = sys.argv[1]
tmp = tempfile.mkdtemp()
admin = "adm" + secrets.token_hex(20)
out_p, err_p = os.path.join(tmp, "out"), os.path.join(tmp, "err")
env = dict(os.environ, ADMIN_KEY=admin, AV_SEED="none")
fo, fe = open(out_p, "wb"), open(err_p, "wb")
proc = subprocess.Popen([binp], stdout=fo, stderr=fe, env=env, cwd=tmp)

def fail(msg):
    print("FAIL: " + msg)
    cleanup()
    sys.exit(1)

def cleanup():
    if proc.poll() is None:
        proc.terminate()
        try: proc.wait(5)
        except Exception: proc.kill()
    fo.close(); fe.close()

def readf(p):
    with open(p, "rb") as f: return f.read().decode("utf-8", "replace")

base = None
deadline = time.time() + 20
while time.time() < deadline:
    m = re.search(r"LISTENING (http://[\d.]+:\d+)", readf(out_p))
    if m: base = m.group(1); break
    if proc.poll() is not None: fail("testserver exited early: " + readf(err_p)[:200])
    time.sleep(0.1)
if not base: fail("testserver did not print LISTENING within 20s")
host, port = urllib.parse.urlparse(base).hostname, urllib.parse.urlparse(base).port

def req(method, path, headers=None, body=None):
    c = http.client.HTTPConnection(host, port, timeout=20)
    c.request(method, path, body=body, headers=headers or {})
    r = c.getresponse(); data = r.read(); c.close()
    return r.status, data

content = os.urandom(300000)
bd = "----b" + secrets.token_hex(8)
body = (f"--{bd}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"rel.zip\"\r\n"
        f"Content-Type: application/octet-stream\r\n\r\n").encode() + content + f"\r\n--{bd}--\r\n".encode()
try:
    st, data = req("POST", "/files?ttl=30d&note=" + urllib.parse.quote("acme; test"),
                   {"X-Admin-Key": admin, "Content-Type": "multipart/form-data; boundary=" + bd}, body)
    if st != 201: fail(f"upload returned {st}: {data[:200]!r}")
    j = json.loads(data)
    key, lid = j["api_key"], j["id"]
    # download with each key form, then wrong keys, incl. ?api_key=
    st, d = req("GET", f"/f/{lid}/rel.zip?api_key=" + urllib.parse.quote(key))
    if st != 200 or d != content: fail(f"?api_key= download failed ({st})")
    st, _ = req("GET", f"/f/{lid}", {"X-Api-Key": key})
    if st != 200: fail(f"header download {st}")
    basic = base64.b64encode(b"x:" + key.encode()).decode()
    st, _ = req("GET", f"/f/{lid}/rel.zip", {"Authorization": "Basic " + basic})
    if st != 200: fail(f"basic download {st}")
    st, _ = req("GET", f"/f/{lid}/rel.zip?api_key=" + key[:-1])
    if st != 401: fail(f"wrong ?api_key= gave {st}")
    st, _ = req("GET", f"/f/{lid}/rel.zip?api_key=" + urllib.parse.quote(key))
    st, _ = req("DELETE", f"/files/{lid}", {"X-Admin-Key": admin})
    if st != 200: fail(f"revoke returned {st}")
    st, _ = req("GET", f"/f/{lid}/rel.zip?api_key=" + urllib.parse.quote(key))
    if st != 410: fail(f"revoked link gave {st}")
    st, _ = req("POST", "/files", {"X-Admin-Key": admin[:-1] + "!"}, b"")
    time.sleep(1.5)
    st, dump = req("GET", "/__test/dump")
    if st != 200: fail(f"/__test/dump returned {st}")
    dump = dump.decode("utf-8", "replace")
    outs = readf(out_p) + "\n" + readf(err_p)
    want = hashlib.sha256(key.encode()).hexdigest()
    m = re.findall(r'"key_sha256"\s*:\s*"([0-9a-f]{64})"', dump)
    if want not in m: fail("no stored LinkRecord has key_sha256 == sha256(api_key)")
    for label, secret in (("api_key", key), ("admin key", admin)):
        for what, hay in (("stored data", dump), ("service output", outs)):
            if secret in hay: fail(f"{label} appears in {what}")
            if secret[:12] in hay: fail(f"12-char prefix of {label} appears in {what}")
            b64 = base64.b64encode(secret.encode()).decode()
            if b64 in hay: fail(f"base64 of {label} appears in {what}")
    print("OK: key stored only as hash; no key or prefix in dump or service output")
finally:
    cleanup()
    shutil.rmtree(tmp, ignore_errors=True)
PY
