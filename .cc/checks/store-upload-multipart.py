#!/usr/bin/env python3
"""store-upload-multipart: the real binary uploads through the recording fake S3.

Checks: bounded memory (512 MiB upload, RSS <= 128 MiB), 8 MiB ordered parts with
<= 4 in flight, 201 <= 3 s after the last request byte, a 1 KiB file uses one
PutObject and downloads back identical, a failing part or a client disconnect
aborts the multipart and leaves no links/{id} parameter, metadata set at
CreateMultipartUpload (no key), facts sidecar written once with If-None-Match: *.
Self-contained; stdlib only. Exits 0 on success, non-zero with a one-line reason.
"""
import hashlib, http.client, json, os, shutil, socket, struct, subprocess, sys
import tempfile, threading, time, urllib.parse

ROOT = os.getcwd()
sys.path.insert(0, os.path.join(ROOT, ".cc", "checks", "lib"))

MIB = 1024 * 1024
PART = 8 * MIB
BUCKET = "av-upload-bucket"
ADMIN = "adm_" + "Zq7Lm2Xp9Rt4Vb8N" * 2  # 36 chars
BIG_EXTRA = 1000
BIG = 512 * MIB + BIG_EXTRA
UTF_NAME = "reléase-ä€ 5.6.3.zip"
RSS_LIMIT_KB = 128 * 1024


def fail(msg):
    print("FAIL: " + msg)
    sys.exit(1)


def wait_until(fn, secs, step=0.1):
    end = time.monotonic() + secs
    while time.monotonic() < end:
        if fn():
            return True
        time.sleep(step)
    return fn()


def free_port():
    s = socket.socket()
    s.bind(("127.0.0.1", 0))
    p = s.getsockname()[1]
    s.close()
    return p


try:
    from fake_aws import FakeAws
except Exception as e:  # noqa
    fail("cannot import fake_aws from .cc/checks/lib: %r" % (e,))

# ---------------------------------------------------------------- build + start
r = subprocess.run(["cargo", "build", "--release", "-p", "av-app"], cwd=ROOT,
                   stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=1500)
if r.returncode != 0:
    fail("cargo build --release -p av-app failed: " + r.stdout.decode(errors="replace")[-200:].replace("\n", " "))
BIN = os.path.join(ROOT, "target", "release", "artifact-vault")
if not os.path.exists(BIN):
    fail("target/release/artifact-vault missing after build")

fake = FakeAws(buckets={BUCKET})
fake_url = fake.start()
tmp = tempfile.mkdtemp(prefix="av-up-")
port = free_port()
errlog = open(os.path.join(tmp, "stderr.log"), "wb")
env = {
    "PATH": os.environ.get("PATH", ""), "HOME": tmp,
    "AWS_REGION": "us-east-1", "S3_BUCKET": BUCKET, "SSM_PREFIX": "/av-up-test",
    "ADMIN_KEY": ADMIN, "PORT": str(port), "AWS_ENDPOINT_URL": fake_url,
    "AWS_ACCESS_KEY_ID": "AKIDUMMYDUMMY", "AWS_SECRET_ACCESS_KEY": "dummysecretdummysecret",
}
proc = subprocess.Popen([BIN], env=env, stdout=errlog, stderr=errlog, cwd=tmp)


def cleanup():
    try:
        proc.terminate()
        try:
            proc.wait(5)
        except Exception:
            proc.kill()
    except Exception:
        pass
    try:
        fake.stop()
    except Exception:
        pass
    shutil.rmtree(tmp, ignore_errors=True)


def die(msg):
    cleanup()
    fail(msg)


def req(method, path, headers=None, body=None, timeout=30):
    c = http.client.HTTPConnection("127.0.0.1", port, timeout=timeout)
    c.request(method, path, body=body, headers=headers or {})
    rs = c.getresponse()
    data = rs.read()
    h = {k.lower(): v for k, v in rs.getheaders()}
    c.close()
    return rs.status, h, data


def ready():
    try:
        st, _, _ =  req("GET", "/f/11111111", timeout=3)
        return st != 503
    except Exception:
        return False


if not wait_until(ready, 20, 0.2):
    die("binary did not become ready against the fake within 20 s (exit=%s)" % proc.poll())

# ---------------------------------------------------------------- upload helper
def gen_blocks(total, state):
    base = bytearray(os.urandom(MIB))
    done, n = 0, 0
    while done < total:
        n += 1
        struct.pack_into(">Q", base, 0, n)
        blk = bytes(base[: min(MIB, total - done)])
        state["sha"].update(blk)
        done += len(blk)
        yield blk


def upload(size, name=None, ttl="30d", note=None, cut_after=None, timeout=120, rss_pid=None):
    """Streams `size` file bytes. Returns dict(status, body, tail, sha, rss_kb)."""
    q = {"ttl": ttl}
    if name is not None:
        q["name"] = name
    if note is not None:
        q["note"] = note
    path = "/files?" + urllib.parse.urlencode(q, quote_via=urllib.parse.quote)
    bnd = "avbnd" + os.urandom(6).hex()
    pre = ('--%s\r\nContent-Disposition: form-data; name="file"; filename="upload.bin"\r\n'
           "Content-Type: application/octet-stream\r\n\r\n" % bnd).encode()
    post = ("\r\n--%s--\r\n" % bnd).encode()
    total = len(pre) + size + len(post)
    state = {"sha": hashlib.sha256()}
    peak = [0]
    stop = threading.Event()

    def sample():
        while not stop.is_set():
            try:
                out = subprocess.run(["ps", "-o", "rss=", "-p", str(rss_pid)],
                                     stdout=subprocess.PIPE, timeout=5).stdout.strip()
                if out:
                    peak[0] = max(peak[0], int(out))
            except Exception:
                pass
            time.sleep(0.1)

    th = None
    if rss_pid:
        th = threading.Thread(target=sample, daemon=True)
        th.start()
    c = http.client.HTTPConnection("127.0.0.1", port, timeout=timeout)
    c.putrequest("POST", path)
    c.putheader("X-Admin-Key", ADMIN)
    c.putheader("Content-Type", "multipart/form-data; boundary=" + bnd)
    c.putheader("Content-Length", str(total))
    c.endheaders()
    res = {"status": None, "body": b"", "tail": None, "sha": None}
    try:
        c.send(pre)
        sent = 0
        for blk in gen_blocks(size, state):
            c.send(blk)
            sent += len(blk)
            if cut_after is not None and sent >= cut_after:
                s = c.sock
                s.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, struct.pack("ii", 1, 0))
                s.close()
                res["status"] = "cut"
                return res
        c.send(post)
    except (BrokenPipeError, ConnectionResetError, OSError):
        pass
    t_last = time.monotonic()
    try:
        rs = c.getresponse()
        res["body"] = rs.read()
        res["status"] = rs.status
        res["tail"] = time.monotonic() - t_last
    except Exception as e:  # noqa
        res["status"] = "noresponse:%r" % (e,)
    finally:
        stop.set()
        if th:
            th.join(2)
        c.close()
    res["sha"] = state["sha"].hexdigest()
    res["rss_kb"] = peak[0]
    return res


def ops_from(i):
    return fake.ops[i:]


def names(ops, op):
    return [o for o in ops if o.get("op") == op and o.get("service") == "s3"]


def meta_of(op):
    m = (op.get("params") or {}).get("metadata") or {}
    out = {}
    for k, v in m.items():
        k = k.lower()
        if k.startswith("x-amz-meta-"):
            k = k[len("x-amz-meta-"):]
        out[k] = v
    return out


def ok201(res, what):
    if res["status"] != 201:
        die("%s: expected 201, got %s %s" % (what, res["status"], res["body"][:120]))
    return json.loads(res["body"])


def download(link, key):
    return  req("GET", "/f/%s/%s" % (link["id"], urllib.parse.quote(link["name"])),
                headers={"X-Api-Key": key}, timeout=60)


# ---------------------------------------------------------------- 1. big upload
i0 = len(fake.ops)
res = upload(BIG, name=UTF_NAME, note="Helios; Bank", timeout=300, rss_pid=proc.pid)
j = ok201(res, "512 MiB upload")
big_ops = ops_from(i0)
if res["rss_kb"] > RSS_LIMIT_KB:
    die("peak RSS %d MiB > 128 MiB during 512 MiB upload" % (res["rss_kb"] // 1024))
if res["rss_kb"] == 0:
    die("could not sample RSS of the binary")
if res["tail"] > 3.0:
    die("201 came %.2f s after the last request byte (> 3 s)" % res["tail"])
if j.get("size") != BIG or j.get("sha256") != res["sha"]:
    die("201 size/sha256 differ from the streamed file")
if j.get("name") != UTF_NAME:
    die("201 name %r != %r" % (j.get("name"), UTF_NAME))

creates = names(big_ops, "CreateMultipartUpload")
parts = names(big_ops, "UploadPart")
completes = names(big_ops, "CompleteMultipartUpload")
if len(creates) != 1 or len(completes) != 1:
    die("expected one CreateMultipartUpload and one CompleteMultipartUpload, got %d/%d" % (len(creates), len(completes)))
if names(big_ops, "AbortMultipartUpload"):
    die("successful upload aborted its multipart")
ok_parts = [p for p in parts if p.get("status") == 200]
nums = sorted(p["params"]["part_number"] for p in ok_parts)
exp_n = (BIG + PART - 1) // PART
if nums != list(range(1, exp_n + 1)):
    die("parts not complete and ordered 1..%d: %s" % (exp_n, nums[:5]))
sizes = {p["params"]["part_number"]: p["params"]["content_length"] for p in ok_parts}
bad = [n for n in nums[:-1] if sizes[n] != PART]
if bad:
    die("non-final parts not 8 MiB: part %s is %s bytes" % (bad[0], sizes[bad[0]]))
if sizes[nums[-1]] != BIG_EXTRA:
    die("last part is %s bytes, expected %d" % (sizes[nums[-1]], BIG_EXTRA))
if sum(sizes.values()) != BIG:
    die("parts sum %d != file size %d" % (sum(sizes.values()), BIG))
st = fake.stats()
if st["max_inflight_parts"] > 4:
    die("%d UploadPart requests in flight at once (> 4)" % st["max_inflight_parts"])
if st["max_part_size"] != PART:
    die("largest part %s != 8 MiB" % st["max_part_size"])
okey = "%s/objects/%s" % (BUCKET, j["id"])
obj = fake.objects.get(okey)
if obj is None or obj.size != BIG or obj.sha256 != res["sha"]:
    die("stored object missing or differs from the uploaded bytes")

# metadata at creation
cm = meta_of(creates[0])
if (creates[0].get("key") or "") != "objects/" + j["id"]:
    die("multipart key %r != objects/%s" % (creates[0].get("key"), j["id"]))
if cm.get("av-id") != j["id"]:
    die("CreateMultipartUpload av-id missing or wrong: %r" % cm)
nm = cm.get("av-name", "")
if not nm or not nm.isascii() or "%" not in nm or urllib.parse.unquote(nm) != UTF_NAME:
    die("av-name not percent-encoded UTF-8 of the filename: %r" % nm)
if not cm.get("av-uploaded-at"):
    die("av-uploaded-at missing from CreateMultipartUpload")
blob = json.dumps([o.get("params") for o in big_ops] + [o.get("headers") for o in big_ops], default=str)
for secret, label in ((j["api_key"], "api_key"), (ADMIN, "admin key")):
    if secret in blob:
        die("%s appears in a request sent to S3/SSM" % label)

# facts sidecar
fkey = "%s/facts/%s.json" % (BUCKET, j["id"])
fobj = fake.objects.get(fkey)
if fobj is None:
    die("facts/%s.json not written" % j["id"])
facts = json.loads(fake.object_bytes(fkey))
if facts.get("size") != BIG or facts.get("sha256") != res["sha"]:
    die("facts hold size/sha256 %r/%r, not the true values" % (facts.get("size"), facts.get("sha256")))
fputs = [o for o in big_ops if o.get("op") == "PutObject" and o.get("key") == "facts/%s.json" % j["id"]]
if len(fputs) != 1:
    die("expected exactly one facts PutObject, saw %d" % len(fputs))
inm = (fputs[0].get("params") or {}).get("if_none_match") or fputs[0].get("headers", {}).get("if-none-match")
if inm != "*":
    die("facts PutObject lacks If-None-Match: * (got %r)" % inm)
if j["api_key"] in fake.object_bytes(fkey).decode(errors="replace"):
    die("api_key stored in facts")
pn = "/av-up-test/links/" + j["id"]
if pn not in fake.params:
    die("SSM parameter %s not created" % pn)
if j["api_key"] in fake.params[pn].value:
    die("api_key stored as plaintext in SSM")
# second write -> 412
c = http.client.HTTPConnection("127.0.0.1", int(fake_url.rsplit(":", 1)[1]), timeout=10)
c.request("PUT", "/%s/facts/%s.json" % (BUCKET, j["id"]), body=b"{}", headers={
    "If-None-Match": "*", "Content-Type": "application/json",
    "Authorization": "AWS4-HMAC-SHA256 Credential=AKIDUMMYDUMMY/20260101/us-east-1/s3/aws4_request, SignedHeaders=host, Signature=00"})
rs = c.getresponse()
rs.read()
c.close()
if rs.status != 412:
    die("second facts write answered %s, expected 412" % rs.status)

# ---------------------------------------------------------------- 2. small file
# The public upload contract rejects a 0-byte artifact before it reaches storage.
for size in (1024,):
    i1 = len(fake.ops)
    r2 = upload(size, name="small-%d.bin" % size)
    j2 = ok201(r2, "%d-byte upload" % size)
    o2 = ops_from(i1)
    if names(o2, "CreateMultipartUpload") or names(o2, "UploadPart") or names(o2, "CompleteMultipartUpload"):
        die("%d-byte file used multipart" % size)
    puts = [o for o in names(o2, "PutObject") if o.get("key") == "objects/" + j2["id"]]
    if len(puts) != 1:
        die("%d-byte file: expected one PutObject of objects/%s, saw %d" % (size, j2["id"], len(puts)))
    m = meta_of(puts[0])
    if m.get("av-id") != j2["id"] or not m.get("av-uploaded-at") or urllib.parse.unquote(m.get("av-name", "")) != "small-%d.bin" % size:
        die("%d-byte PutObject metadata wrong: %r" % (size, m))
    if j2["size"] != size or j2["sha256"] != r2["sha"]:
        die("%d-byte 201 size/sha mismatch" % size)
    st_, h_, d_ = download(j2, j2["api_key"])
    if st_ != 200 or hashlib.sha256(d_).hexdigest() != r2["sha"] or len(d_) != size:
        die("%d-byte file did not download back identical (status %s)" % (size, st_))

# ---------------------------------------------------------------- 3. failures
def clean_after(i_start, params_before, what):
    if not wait_until(lambda: not fake.uploads, 15):
        die("%s: multipart upload left open (no AbortMultipartUpload)" % what)
    o = ops_from(i_start)
    cr, ab, co = names(o, "CreateMultipartUpload"), names(o, "AbortMultipartUpload"), names(o, "CompleteMultipartUpload")
    if not cr:
        die("%s: no CreateMultipartUpload happened, so the check proved nothing" % what)
    if len(ab) < len(cr):
        die("%s: %d multiparts created, %d aborted" % (what, len(cr), len(ab)))
    if co:
        die("%s: CompleteMultipartUpload was called" % what)
    if set(fake.params) != params_before:
        die("%s: a links/{id} parameter was created" % what)


# 3a. UploadPart failure on the second part
pb = set(fake.params)
i3 = len(fake.ops)
fake.fault("s3", op="UploadPart", kind="http500", after=1)
r3 = upload(40 * MIB, name="fail.bin", timeout=90)
fake.clear_faults()
if r3["status"] == 201:
    die("upload with failing UploadPart answered 201")
clean_after(i3, pb, "UploadPart failure")

# 3b. client disconnect mid-body
pb = set(fake.params)
i4 = len(fake.ops)
r4 = upload(48 * MIB, name="cut.bin", cut_after=20 * MIB, timeout=60)
clean_after(i4, pb, "client disconnect")

# service still healthy and nothing leaked into the admin-visible store
st, _, _ =  req("GET", "/health", timeout=5)
if st != 200:
    die("/health answered %s after failed uploads" % st)
if proc.poll() is not None:
    die("binary exited during the failure tests (code %s)" % proc.returncode)

mi = fake.stats()["max_inflight_parts"]
cleanup()
print("OK store-upload-multipart: rss=%d MiB, %d parts, max_inflight=%d, tail=%.2fs" % (
    res["rss_kb"] // 1024, exp_n, mi, res["tail"]))
