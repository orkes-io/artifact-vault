#!/usr/bin/env python3
"""store-no-plaintext-keys: no upload key, admin key or 12-char prefix of either in SSM,
S3 (bodies, keys, metadata), AWS wire records, or the binary's stdout/stderr."""
import base64, hashlib, http.client, json, os, secrets, signal, socket, subprocess, sys, tempfile, time, urllib.parse

ROOT = os.getcwd()
FAKE = os.path.join(ROOT, ".cc/checks/lib/fake_aws.py")
BIN = os.path.join(ROOT, "target/release/artifact-vault")
procs = []


def fail(msg):
    print("FAIL: " + msg.replace("\n", " ")[:400])
    cleanup()
    sys.exit(1)


def cleanup():
    for p in procs:
        try:
            if p.poll() is None:
                p.send_signal(signal.SIGTERM)
                try:
                    p.wait(5)
                except Exception:
                    p.kill()
        except Exception:
            pass


def free_port():
    s = socket.socket()
    s.bind(("127.0.0.1", 0))
    p = s.getsockname()[1]
    s.close()
    return p


def req(port, method, path, headers=None, body=None, timeout=20):
    c = http.client.HTTPConnection("127.0.0.1", port, timeout=timeout)
    try:
        c.request(method, path, body=body, headers=headers or {})
        r = c.getresponse()
        data = r.read()
        return r.status, dict((k.lower(), v) for k, v in r.getheaders()), data
    finally:
        c.close()


def multipart(name, content):
    b = "----av" + secrets.token_hex(8)
    body = (f'--{b}\r\nContent-Disposition: form-data; name="file"; filename="{name}"\r\n'
            f'Content-Type: application/octet-stream\r\n\r\n').encode() + content + f"\r\n--{b}--\r\n".encode()
    return {"Content-Type": "multipart/form-data; boundary=" + b}, body


try:
    b = subprocess.run(["cargo", "build", "--release", "-p", "av-app"], capture_output=True, text=True, timeout=900)
    if b.returncode != 0:
        fail("cargo build failed: " + b.stderr[-300:])
except subprocess.TimeoutExpired:
    fail("cargo build timed out")
if not os.path.exists(BIN):
    fail("binary missing: target/release/artifact-vault")

tmp = tempfile.mkdtemp()
fake = subprocess.Popen([sys.executable, "-I", FAKE, "--bucket", "vault-b"], stdout=subprocess.PIPE,
                        stderr=open(os.path.join(tmp, "fake.err"), "w"), text=True)
procs.append(fake)
line = fake.stdout.readline()
if not line.startswith("LISTENING "):
    fail("fake AWS did not start: " + line)
fake_url = line.split()[1].strip()
fake_port = int(fake_url.rsplit(":", 1)[1])

admin_key = "adm" + secrets.token_urlsafe(30)
out_path, err_path = os.path.join(tmp, "out"), os.path.join(tmp, "err")
port = free_port()
env = dict(os.environ, AWS_REGION="us-east-1", S3_BUCKET="vault-b", SSM_PREFIX="/avtest/" + secrets.token_hex(3),
           ADMIN_KEY=admin_key, PORT=str(port), AWS_ENDPOINT_URL=fake_url, AWS_ACCESS_KEY_ID="AKIADUMMY",
           AWS_SECRET_ACCESS_KEY="dummysecret", AWS_EC2_METADATA_DISABLED="true", BASE_URL=f"http://127.0.0.1:{port}")
env.pop("AWS_PROFILE", None)
app = subprocess.Popen([BIN], env=env, stdout=open(out_path, "w"), stderr=open(err_path, "w"))
procs.append(app)

secrets_list = [admin_key]
wrong_admin = "wrongadm" + secrets.token_urlsafe(24)
secrets_list.append(wrong_admin)

# wait until ready (uploads stop answering 503 'starting')
deadline = time.time() + 20
ready = False
while time.time() < deadline:
    if app.poll() is not None:
        fail(f"binary exited early with {app.returncode}: " + open(err_path).read()[-300:])
    try:
        st, _, _ = req(port, "GET", "/health", timeout=2)
        if st == 200:
            ready = True
            break
    except Exception:
        time.sleep(0.2)
if not ready:
    fail("binary never answered /health 200")

uploads = []
for i in range(3):
    content = os.urandom(3000 + i)
    h, body = multipart(f"rel-{i}.zip", content)
    h["X-Admin-Key"] = admin_key
    st, _, data = (0, {}, b"")
    for _ in range(50):
        st, _, data = req(port, "POST", f"/files?ttl=30d&note=cust{i}", h, body)
        if st != 503:
            break
        time.sleep(0.2)
    if st != 201:
        fail(f"upload {i} got {st}: {data[:100]!r}")
    j = json.loads(data)
    uploads.append((j["id"], j["api_key"], content))
    secrets_list.append(j["api_key"])
    if j["api_key"] not in json.dumps(j):
        fail("response lacks api_key")

# failing upload: wrong admin key
h, body = multipart("x.zip", b"abc")
h["X-Admin-Key"] = wrong_admin
st, _, _ = req(port, "POST", "/files", h, body)
if st != 401:
    fail(f"wrong admin key upload expected 401 got {st}")

# downloads, three key forms
(id0, k0, c0), (id1, k1, c1), (id2, k2, c2) = uploads
st, _, d = req(port, "GET", f"/f/{id0}/rel-0.zip", {"X-Api-Key": k0})
if st != 200 or d != c0:
    fail(f"header-key download got {st}")
basic = base64.b64encode(("vault:" + k1).encode()).decode()
st, _, d = req(port, "GET", f"/f/{id1}/rel-1.zip", {"Authorization": "Basic " + basic})
if st != 200 or d != c1:
    fail(f"basic-key download got {st}")
st, _, d = req(port, "GET", f"/f/{id2}/rel-2.zip?api_key=" + urllib.parse.quote(k2))
if st != 200 or d != c2:
    fail(f"query-key download got {st}")
st, _, _ = req(port, "GET", f"/f/{id0}", {"X-Api-Key": k0, "Range": "bytes=10-"})
if st != 206:
    fail(f"range download got {st}")

# wrong keys (also scanned)
wk = "ak_" + secrets.token_urlsafe(32)
secrets_list.append(wk)
st, _, _ = req(port, "GET", f"/f/{id0}/rel-0.zip?api_key=" + wk)
if st != 401:
    fail(f"wrong key expected 401 got {st}")
st, _, _ = req(port, "GET", f"/f/{id0}/rel-0.zip", {"X-Api-Key": k0[:-1]})
if st != 401:
    fail(f"truncated key expected 401 got {st}")

# revoke link 1, then request with query key
st, _, _ = req(port, "DELETE", f"/files/{id1}", {"X-Admin-Key": admin_key})
if st != 200:
    fail(f"revoke got {st}")
st, _, _ = req(port, "GET", f"/f/{id1}/rel-1.zip?api_key=" + urllib.parse.quote(k1))
if st != 410:
    fail(f"revoked link expected 410 got {st}")

# throttled SSM: unknown id (not cached) must be 503, never 401
ctl = lambda path, obj: req(fake_port, "POST", "/__fake/" + path, {"Content-Type": "application/json"},
                            json.dumps(obj).encode())
st, _, _ = ctl("fault", {"service": "ssm", "op": "GetParameter", "kind": "throttle"})
if st >= 300:
    fail(f"could not set fault: {st}")
tk = "ak_" + secrets.token_urlsafe(32)
secrets_list.append(tk)
st, hd, _ = req(port, "GET", "/f/3333333a/x.zip?api_key=" + tk)
if st != 503 or "retry-after" not in hd:
    fail(f"throttled SSM expected 503 with Retry-After got {st}")
ctl("clear", {})

time.sleep(1)
app.send_signal(signal.SIGTERM)
try:
    app.wait(10)
except Exception:
    app.kill()
time.sleep(0.3)

# ---- gather everything that AWS stored or saw
needles = {}
for s in secrets_list:
    needles[s] = "key"
    needles[s[:12]] = "12-char prefix"

_, _, ops_raw = req(fake_port, "GET", "/__fake/ops?since=0")
_, _, state_raw = req(fake_port, "GET", "/__fake/state")
haystacks = {"aws ops record": ops_raw, "fake state": state_raw}

# SSM values via GetParametersByPath
ssm_hdr = {"X-Amz-Target": "AmazonSSM.GetParametersByPath", "Content-Type": "application/x-amz-json-1.1",
           "Authorization": "AWS4-HMAC-SHA256 Credential=AKIADUMMY/20260101/us-east-1/ssm/aws4_request, SignedHeaders=host, Signature=00"}
prefix = env["SSM_PREFIX"]
st, _, sd = req(fake_port, "POST", "/", ssm_hdr, json.dumps({"Path": prefix, "Recursive": True, "MaxResults": 10}).encode())
if st != 200:
    fail(f"cannot read SSM from fake: {st}")
params = json.loads(sd).get("Parameters", [])
if len(params) < 3:
    fail(f"expected >=3 SSM link records, found {len(params)}")
haystacks["ssm values"] = sd

# S3 keys and bodies written by the binary
ops = json.loads(ops_raw)
ops = ops.get("ops", ops) if isinstance(ops, dict) else ops
keys = sorted({o["key"] for o in ops if o.get("service") == "s3" and o.get("key") and o.get("method") in ("PUT", "POST")})
if not any(k.startswith("facts/") or k.startswith("objects/") for k in keys):
    fail("no S3 objects were written")
s3auth = {"Authorization": "AWS4-HMAC-SHA256 Credential=AKIADUMMY/20260101/us-east-1/s3/aws4_request, SignedHeaders=host, Signature=00"}
for k in keys:
    st, hd, body = req(fake_port, "GET", "/vault-b/" + urllib.parse.quote(k), s3auth)
    if st == 200:
        haystacks["s3 object " + k] = body + json.dumps(hd).encode()
    haystacks["s3 key " + k] = k.encode()

haystacks["binary stdout"] = open(out_path, "rb").read()
haystacks["binary stderr"] = open(err_path, "rb").read()

# positive control: the hash of an upload key must be what SSM holds
if hashlib.sha256(k0.encode()).hexdigest().encode() not in sd:
    fail("SSM records do not hold the SHA-256 hash of the key (scan would be vacuous)")

for where, blob in haystacks.items():
    for n, what in needles.items():
        if n.encode() in blob:
            fail(f"plaintext {what} found in {where}")
    # base64/urlencoded variants of the full keys
    for s in secrets_list:
        for v in (urllib.parse.quote(s, safe="").encode(), base64.b64encode(s.encode())):
            if v != s.encode() and len(v) > 12 and v in blob:
                fail(f"encoded key found in {where}")

cleanup()
print("OK: no plaintext key in SSM, S3 or output")
