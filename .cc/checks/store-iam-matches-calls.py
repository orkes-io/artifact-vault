#!/usr/bin/env python3
"""store-iam-matches-calls: every AWS action the real binary uses is allowed by
deploy/iam-policy.json on the resources touched, and the policy grants nothing else."""
import fnmatch, http.client, json, os, re, socket, subprocess, sys, tempfile, time, hashlib, secrets

ROOT = subprocess.check_output(["git", "rev-parse", "--show-toplevel"], text=True).strip()
os.chdir(ROOT)
sys.path.insert(0, os.path.join(ROOT, ".cc", "checks", "lib"))


def fail(msg):
    print("FAIL: " + msg.replace("\n", " "))
    sys.exit(1)


try:
    from fake_aws import FakeAws
except Exception as e:  # noqa
    fail("cannot import fake_aws: %r" % (e,))

BUCKET, PREFIX, ACCOUNT, REGION = "av-iam-bucket", "/av-iam-test", "123456789012", "us-east-1"
ADMIN = "adm_" + secrets.token_hex(16)

S3_ACTION = {
    "HeadBucket": "s3:ListBucket", "ListObjectsV2": "s3:ListBucket", "ListObjects": "s3:ListBucket",
    "PutObject": "s3:PutObject", "CreateMultipartUpload": "s3:PutObject", "UploadPart": "s3:PutObject",
    "CompleteMultipartUpload": "s3:PutObject", "AbortMultipartUpload": "s3:AbortMultipartUpload",
    "GetObject": "s3:GetObject", "HeadObject": "s3:GetObject",
}
SSM_ACTION = {"GetParameter": "ssm:GetParameter", "PutParameter": "ssm:PutParameter",
              "GetParametersByPath": "ssm:GetParametersByPath", "GetParameters": "ssm:GetParameter"}

# ---- policy
pp = os.path.join(ROOT, "deploy", "iam-policy.json")
if not os.path.isfile(pp):
    fail("deploy/iam-policy.json missing")
try:
    policy = json.load(open(pp))
except Exception as e:
    fail("deploy/iam-policy.json is not JSON: %r" % (e,))
stmts = policy.get("Statement")
if isinstance(stmts, dict):
    stmts = [stmts]
if not stmts:
    fail("policy has no statements")
allows = []
granted = set()
for s in stmts:
    if s.get("Effect") != "Allow":
        fail("policy has a non-Allow statement")
    acts = s.get("Action", [])
    acts = [acts] if isinstance(acts, str) else acts
    ress = s.get("Resource", [])
    ress = [ress] if isinstance(ress, str) else ress
    for a in acts:
        if "*" in a or "?" in a:
            fail("policy uses wildcard action %s" % a)
        granted.add(a)
    res = []
    for r in ress:
        r = re.sub(r"(?<![A-Za-z0-9_])BUCKET(?![A-Za-z0-9_])", BUCKET, r)
        r = re.sub(r"(?<![A-Za-z0-9_])REGION(?![A-Za-z0-9_])", REGION, r)
        r = re.sub(r"(?<![A-Za-z0-9_])ACCOUNT(?![A-Za-z0-9_])", ACCOUNT, r)
        r = re.sub(r"(?<![A-Za-z0-9_])/?PREFIX(?![A-Za-z0-9_])", PREFIX, r) if "parameter" in r else r
        r = r.replace("parameter//", "parameter/")
        res.append(r)
    allows.append((set(acts), res))


def allowed(action, resource):
    for acts, res in allows:
        if action in acts and any(fnmatch.fnmatchcase(resource, p) for p in res):
            return True
    return False


# ---- build
r = subprocess.run(["cargo", "build", "--release", "-p", "av-app"], capture_output=True, text=True)
if r.returncode != 0:
    fail("cargo build failed: " + r.stderr.strip().splitlines()[-1] if r.stderr.strip() else "cargo build failed")
binp = os.path.join(ROOT, "target", "release", "artifact-vault")
if not os.path.isfile(binp):
    fail("target/release/artifact-vault missing")

fake = FakeAws(buckets={BUCKET})
url = fake.start()
s = socket.socket(); s.bind(("127.0.0.1", 0)); port = s.getsockname()[1]; s.close()
env = dict(os.environ, AWS_REGION=REGION, S3_BUCKET=BUCKET, SSM_PREFIX=PREFIX, ADMIN_KEY=ADMIN,
           PORT=str(port), AWS_ENDPOINT_URL=url, AWS_ACCESS_KEY_ID="AKIAFAKEFAKEFAKE",
           AWS_SECRET_ACCESS_KEY="fakesecretfakesecretfakesecret0000", BASE_URL="http://127.0.0.1:%d" % port)
for k in ("AWS_PROFILE", "AWS_SESSION_TOKEN", "AWS_ENDPOINT_URL_S3", "AWS_ENDPOINT_URL_SSM"):
    env.pop(k, None)
proc = subprocess.Popen([binp], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def conn():
    return http.client.HTTPConnection("127.0.0.1", port, timeout=60)


def req(method, path, headers=None, body=None):
    c = conn()
    try:
        c.request(method, path, body=body, headers=headers or {})
        resp = c.getresponse()
        data = resp.read()
        return resp.status, data
    finally:
        c.close()


def upload(name, size):
    b = "----iam" + secrets.token_hex(8)
    pre = "".join('--%s\r\nContent-Disposition: form-data; name="%s"\r\n\r\n%s\r\n' % (b, k, v)
                  for k, v in (("ttl", "30d"), ("name", name), ("note", "iam check")))
    pre += '--%s\r\nContent-Disposition: form-data; name="file"; filename="%s"\r\nContent-Type: application/octet-stream\r\n\r\n' % (b, name)
    post = "\r\n--%s--\r\n" % b
    data = (hashlib.sha256(name.encode()).digest() * (size // 32 + 1))[:size]
    body = pre.encode() + data + post.encode()
    return req("POST", "/files", {"X-Admin-Key": ADMIN,
               "Content-Type": "multipart/form-data; boundary=" + b}, body)


def wait_ops(pred, what, secs=8):
    end = time.time() + secs
    while time.time() < end:
        if any(pred(o) for o in list(fake.ops)):
            return
        time.sleep(0.1)
    fail("never saw " + what)


try:
    end = time.time() + 15
    up = False
    while time.time() < end:
        if proc.poll() is not None:
            fail("binary exited with %s during startup" % proc.returncode)
        try:
            st, _ = req("GET", "/f/11111111/x")
            if st != 503:
                up = True
                break
        except OSError:
            pass
        time.sleep(0.2)
    if not up:
        fail("binary never became ready")

    size = 12 * 1024 * 1024
    st, body = upload("iam-check.bin", size)
    if st != 201:
        fail("upload answered %s" % st)
    j = json.loads(body)
    lid, key = j["id"], j["api_key"]
    st, data = req("GET", "/f/%s/iam-check.bin" % lid, {"X-Api-Key": key})
    if st != 200 or len(data) != size:
        fail("download answered %s with %d bytes" % (st, len(data)))
    st, _ = req("GET", "/f/%s/iam-check.bin" % lid, {"X-Api-Key": "ak_wrong"})
    wait_ops(lambda o: o["op"] == "PutObject" and (o.get("key") or "").startswith("downloads/"),
             "download record PutObject")
    st, _ = req("DELETE", "/files/" + lid, {"X-Admin-Key": ADMIN})
    if st // 100 != 2:
        fail("revoke answered %s" % st)
    st, _ = req("GET", "/f/%s/iam-check.bin" % lid, {"X-Api-Key": key})
    if st != 410:
        fail("revoked link answered %s" % st)

    # failed upload -> multipart abort
    fake.fault("s3", op="UploadPart", kind="http500")
    try:
        st, _ = upload("iam-fail.bin", size)
    except OSError:
        st = 0
    fake.clear_faults()
    if st == 201:
        fail("upload succeeded despite UploadPart faults")
    wait_ops(lambda o: o["op"] == "AbortMultipartUpload", "AbortMultipartUpload after failed upload", 15)
finally:
    proc.terminate()
    try:
        proc.wait(5)
    except Exception:
        proc.kill()
    ops = list(fake.ops)
    fake.stop()

used = set()
for o in ops:
    if o.get("status") is None:
        continue
    if o["service"] == "s3":
        act = S3_ACTION.get(o["op"])
        if not act:
            fail("unmapped S3 operation " + str(o["op"]))
        b = o.get("bucket") or BUCKET
        res = "arn:aws:s3:::%s" % b if act == "s3:ListBucket" else "arn:aws:s3:::%s/%s" % (b, o.get("key") or "")
    elif o["service"] == "ssm":
        act = SSM_ACTION.get(o["op"])
        if not act:
            fail("unmapped SSM operation " + str(o["op"]))
        p = o.get("params") or {}
        name = p.get("Name") or p.get("Path") or ""
        res = "arn:aws:ssm:%s:%s:parameter%s" % (o.get("region") or REGION, ACCOUNT, name)
    else:
        fail("unknown service " + str(o["service"]))
    used.add(act)
    if not allowed(act, res):
        fail("policy does not allow %s on %s" % (act, res))

extra = granted - used
if extra:
    fail("policy grants unused actions: " + ", ".join(sorted(extra)))
for bad in ("s3:DeleteObject", "ssm:DeleteParameter"):
    if bad in granted:
        fail("policy grants " + bad)
if any(a.startswith(("kms:", "s3:PutObjectTagging", "s3:GetObjectTagging")) for a in granted):
    fail("policy grants tagging or KMS")
for need in ("s3:ListBucket", "s3:PutObject", "s3:GetObject", "s3:AbortMultipartUpload",
             "ssm:GetParameter", "ssm:PutParameter", "ssm:GetParametersByPath"):
    if need not in used:
        fail("flows never used " + need)
print("OK: %d actions used, all allowed, none extra" % len(used))
