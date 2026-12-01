#!/usr/bin/env python3
"""store-download-stream: ranged GetObject, bounded memory, slow client, truncated body, write-once download record."""
import hashlib, json, os, socket, subprocess, sys, threading, time, http.client, datetime

ROOT = os.getcwd()
sys.path.insert(0, os.path.join(ROOT, ".cc", "checks", "lib"))


def fail(msg):
    print("FAIL: " + msg)
    sys.stdout.flush()
    os._exit(1)


try:
    from fake_aws import FakeAws
except Exception as e:  # noqa
    fail("cannot import fake_aws: %r" % (e,))

BIG = os.environ.get("AV_TEST_BIG") == "1"
MIB = 1 << 20
BUCKET, PREFIX, ADMIN = "vault-test", "/av-test", "admin-key-0123456789abcdef"
BIN = os.path.join(ROOT, "target", "release", "artifact-vault")

r = subprocess.run(["cargo", "build", "--release", "-p", "av-app"], cwd=ROOT,
                   stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=540)
if r.returncode != 0 or not os.path.exists(BIN):
    fail("cargo build --release -p av-app failed: " + r.stdout.decode(errors="replace")[-300:].replace("\n", " | "))

fake = FakeAws(buckets={BUCKET}, ssm_rps=None)
fake_url = fake.start()


def pattern(n, salt):
    block = hashlib.sha256(salt.encode()).digest() * (MIB // 32)
    out = (block * (n // MIB + 1))[:n]
    return out


ALPH = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz"
counter = [0]


def seed_link(size, name="a.bin", data=None):
    counter[0] += 1
    # Link ids must be valid base58 (no 0/O/I/l): encode the counter in ALPH.
    lid = "Dk" + "".join(ALPH[(counter[0] // 58 ** i) % 58] for i in range(6))
    assert len(lid) == 8
    key = "ak_" + hashlib.sha256(lid.encode()).hexdigest()[:43]
    data = data if data is not None else pattern(size, lid)
    sha = hashlib.sha256(data).hexdigest()
    fake.put_object(BUCKET, "objects/" + lid, data,
                    meta={"av-id": lid, "av-name": name, "av-uploaded-at": "2026-12-01T00:00:00Z"})
    now = datetime.datetime.utcnow()
    rec = {"v": 1, "id": lid, "name": name, "size": len(data), "sha256": sha,
           "uploaded_at": now.strftime("%Y-%m-%dT%H:%M:%SZ"),
           "expires_at": (now + datetime.timedelta(days=30)).strftime("%Y-%m-%dT%H:%M:%SZ"),
           "key_sha256": hashlib.sha256(key.encode()).hexdigest(), "object": "objects/" + lid}
    fake.put_parameter("%s/links/%s" % (PREFIX, lid), json.dumps(rec))
    return lid, key, sha, len(data)


def free_port():
    s = socket.socket(); s.bind(("127.0.0.1", 0)); p = s.getsockname()[1]; s.close(); return p


port = free_port()
env = dict(os.environ, AWS_REGION="us-east-1", S3_BUCKET=BUCKET, SSM_PREFIX=PREFIX, ADMIN_KEY=ADMIN,
           PORT=str(port), AWS_ENDPOINT_URL=fake_url, AWS_ACCESS_KEY_ID="AKIADUMMY",
           AWS_SECRET_ACCESS_KEY="dummy", BASE_URL="http://127.0.0.1:%d" % port)
env.pop("AWS_PROFILE", None)
proc = subprocess.Popen([BIN], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def cleanup():
    try:
        proc.kill()
    except Exception:
        pass
    try:
        fake.stop()
    except Exception:
        pass


import atexit
atexit.register(cleanup)

deadline = time.time() + 15
while True:
    if proc.poll() is not None:
        fail("binary exited with %s during startup" % proc.returncode)
    try:
        c = http.client.HTTPConnection("127.0.0.1", port, timeout=2)
        # /health is live during startup by contract; wait until a storage-backed
        # route has left the boot router instead.
        c.request("GET", "/f/11111111")
        if c.getresponse().status != 503:
            break
    except Exception:
        pass
    if time.time() > deadline:
        fail("service not healthy within 15 s")
    time.sleep(0.1)


def get(path, key, headers=None, timeout=60):
    c = http.client.HTTPConnection("127.0.0.1", port, timeout=timeout)
    h = {"X-Api-Key": key}
    h.update(headers or {})
    c.request("GET", path, headers=h)
    return c, c.getresponse()


def s3_gets(lid, since):
    return [o for o in fake.ops[since:] if o.get("service") == "s3" and o.get("op") == "GetObject"
            and ("objects/" + lid) in str(o.get("key") or o.get("path"))]


def download_puts(lid, since=0):
    return [o for o in fake.ops[since:] if o.get("service") == "s3" and o.get("op") in ("PutObject",)
            and ("downloads/%s/" % lid) in str(o.get("key") or o.get("path"))]


def dl_objects(lid):
    return [k for k in list(fake.objects) if ("downloads/%s/" % lid) in k]


# ---------- 1. ranged request -> ranged GetObject, only remainder fetched ----------
SZ = 32 * MIB
lid, key, sha, size = seed_link(SZ)
off = size * 7 // 10
mark = len(fake.ops)
c, resp = get("/f/%s/a.bin" % lid, key, {"Range": "bytes=%d-" % off})
if resp.status != 206:
    fail("range request answered %d, want 206" % resp.status)
body = resp.read()
if len(body) != size - off:
    fail("range body %d bytes, want %d" % (len(body), size - off))
if hashlib.sha256(pattern(size, lid)[off:]).hexdigest() != hashlib.sha256(body).hexdigest():
    fail("range body bytes differ from stored bytes")
gets = s3_gets(lid, mark)
if not gets:
    fail("no GetObject seen for ranged request")
for g in gets:
    rg = (g.get("params") or {}).get("range") or (g.get("headers") or {}).get("range")
    if rg != "bytes=%d-" % off:
        fail("GetObject Range was %r, want exactly 'bytes=%d-'" % (rg, off))
# the record for the resumed transfer carries the range start
t_end = time.time() + 5
while time.time() < t_end and not dl_objects(lid):
    time.sleep(0.1)
objs = dl_objects(lid)
if len(objs) != 1:
    fail("ranged download to last byte wrote %d download records, want 1" % len(objs))
rec = json.loads(fake.object_bytes(objs[0]))
if rec.get("range_start") != off or rec.get("bytes_sent") != size - off:
    fail("download record range_start/bytes_sent wrong: %r" % rec)
print("ok ranged")

# ---------- 5. completed download recorded write-once (full 200) ----------
lid5, key5, sha5, size5 = seed_link(4 * MIB)
c, resp = get("/f/%s/a.bin" % lid5, key5)
body = resp.read()
if resp.status != 200 or hashlib.sha256(body).hexdigest() != sha5:
    fail("full download wrong: status %d" % resp.status)
t_end = time.time() + 5
while time.time() < t_end and not dl_objects(lid5):
    time.sleep(0.1)
time.sleep(1.0)
objs = dl_objects(lid5)
if len(objs) != 1 or not objs[0].endswith(".json"):
    fail("expected exactly one downloads/%s/*.json, got %r" % (lid5, objs))
raw = fake.object_bytes(objs[0]).decode()
rec = json.loads(raw)
if not any("complet" in k for k in rec):
    fail("download record has no completion time: %r" % rec)
if rec.get("bytes_sent") != size5 or rec.get("range_start") != 0:
    fail("download record bytes_sent/range_start wrong: %r" % rec)
for secret in (key5, key5[:12], ADMIN, ADMIN[:12], "127.0.0.1"):
    if secret in raw:
        fail("download record contains a key or client address")
puts = download_puts(lid5)
if len(puts) != 1:
    fail("download record written %d times, want 1" % len(puts))
print("ok record")

# ---------- 4. truncated storage body is not a completed download ----------
lid4, key4, sha4, size4 = seed_link(16 * MIB)
fake.fault("s3", "GetObject", kind="truncate", at_byte=1 * MIB, match="objects/" + lid4)
got, err = 0, None
try:
    c, resp = get("/f/%s/a.bin" % lid4, key4, timeout=20)
    cl = resp.getheader("Content-Length")
    while True:
        b = resp.read(65536)
        if not b:
            break
        got += len(b)
except Exception as e:  # incomplete read / reset is the expected failure
    err = e
fake.clear_faults()
if err is None and got == size4:
    fail("truncated S3 body still delivered the full file")
time.sleep(2.0)
if dl_objects(lid4) or download_puts(lid4):
    fail("truncated transfer wrote a downloads/%s/ record" % lid4)
print("ok truncated (got %d of %d)" % (got, size4))

# ---------- 3. slow client: stops reading 30 s mid-download ----------
SZ3 = 64 * MIB
lid3, key3, sha3, size3 = seed_link(SZ3)


def raw_get(lid, key, rng=None, pause_after=None, pause=0.0):
    s = socket.socket()
    s.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 8192)
    s.settimeout(60)
    s.connect(("127.0.0.1", port))
    req = "GET /f/%s/a.bin HTTP/1.1\r\nHost: x\r\nX-Api-Key: %s\r\nConnection: close\r\n" % (lid, key)
    if rng:
        req += "Range: bytes=%s\r\n" % rng
    s.sendall((req + "\r\n").encode())
    buf = b""
    while b"\r\n\r\n" not in buf:
        d = s.recv(65536)
        if not d:
            break
        buf += d
    head, _, rest = buf.partition(b"\r\n\r\n")
    status = int(head.split(b" ", 2)[1])
    data = [rest]
    n = len(rest)
    paused = False
    try:
        while True:
            if pause_after is not None and not paused and n >= pause_after:
                time.sleep(pause)
                paused = True
            d = s.recv(65536)
            if not d:
                break
            data.append(d)
            n += len(d)
    except Exception:
        pass
    s.close()
    return status, head, b"".join(data)


status, head, body = raw_get(lid3, key3, pause_after=2 * MIB, pause=30)
if status != 200:
    fail("slow-client download answered %d" % status)
if len(body) < size3:
    st2, h2, b2 = raw_get(lid3, key3, rng="%d-" % len(body))
    if st2 != 206:
        fail("resume after slow client answered %d, want 206" % st2)
    body = body + b2
if hashlib.sha256(body).hexdigest() != sha3 or len(body) != size3:
    fail("slow client download (with optional resume) does not match stored bytes")
print("ok slow client")

# ---------- 2. memory bounded under concurrency ----------
BSZ = 1024 * MIB if BIG else 192 * MIB
lidm, keym, _, sizem = seed_link(BSZ)
peak = [0]
stop = threading.Event()


def rss():
    try:
        return int(subprocess.check_output(["ps", "-o", "rss=", "-p", str(proc.pid)]).split()[0]) * 1024
    except Exception:
        return 0


def sampler():
    while not stop.is_set():
        peak[0] = max(peak[0], rss())
        time.sleep(0.1)


threading.Thread(target=sampler, daemon=True).start()
results = [None] * 20


def worker(i):
    try:
        c, resp = get("/f/%s/a.bin" % lidm, keym, timeout=120)
        n = 0
        while True:
            b = resp.read(256 * 1024)
            if not b:
                break
            n += len(b)
        results[i] = (resp.status, n)
    except Exception as e:
        results[i] = ("err", repr(e))


ths = [threading.Thread(target=worker, args=(i,), daemon=True) for i in range(20)]
t0 = time.time()
for t in ths:
    t.start()
limit = t0 + (1500 if BIG else 400)
for t in ths:
    t.join(max(0.1, limit - time.time()))
stop.set()
if any(t.is_alive() for t in ths):
    fail("20 concurrent downloads did not finish in time")
bad = [r for r in results if r != (200, sizem)]
if bad:
    fail("concurrent downloads failed: %r" % (bad[:3],))
if peak[0] > 128 * MIB:
    fail("peak RSS %.1f MiB exceeds 128 MiB under 20 concurrent downloads" % (peak[0] / MIB))
print("ok memory peak %.1f MiB" % (peak[0] / MIB))

print("PASS")
cleanup()
sys.stdout.flush()
os._exit(0)
