#!/bin/bash
# download-streaming: lazy pull under slow readers; truncated storage aborts the transfer.
set -eu
cd "$(git rev-parse --show-toplevel)"
command -v python3 >/dev/null || { echo "FAIL: python3 missing"; exit 1; }
cargo build --release -p av-testkit --bin av-testserver >/dev/null 2>"${TMPDIR:-/tmp}/av-stream-build.$$" \
  || { echo "FAIL: cargo build av-testserver failed: $(tail -n 3 "${TMPDIR:-/tmp}/av-stream-build.$$" | tr '\n' ' ')"; exit 1; }
rm -f "${TMPDIR:-/tmp}/av-stream-build.$$"
exec python3 -I - <<'PY'
import json, os, shutil, socket, subprocess, sys, tempfile, threading, time, http.client

def fail(msg):
    print("FAIL: " + msg); cleanup(); sys.stdout.flush(); os._exit(1)

proc = None; work = None
def cleanup():
    if proc and proc.poll() is None:
        proc.kill()
        try: proc.wait(5)
        except Exception: pass
    if work: shutil.rmtree(work, ignore_errors=True)

try:
    meta = json.loads(subprocess.run(["cargo", "metadata", "--format-version", "1", "--no-deps"],
                      capture_output=True, text=True, timeout=60, check=True).stdout)
    binp = os.path.join(meta["target_directory"], "release", "av-testserver")
except Exception as e:
    fail("cannot locate target dir: %s" % e)
if not os.path.exists(binp): fail("av-testserver binary not built")

work = tempfile.mkdtemp(prefix="av-stream-")
tmp = os.path.join(work, "tmp"); os.mkdir(tmp)
ADMIN = "admin-key-for-streaming-check-0123456789"
env = dict(os.environ, ADMIN_KEY=ADMIN, AV_SEED="none", TMPDIR=tmp)
errf = open(os.path.join(work, "stderr.log"), "wb")
proc = subprocess.Popen([binp], env=env, stdout=subprocess.PIPE, stderr=errf, text=True)
holder = []
def rd():
    for line in proc.stdout:
        if line.startswith("LISTENING "):
            holder.append(line.split()[1].strip()); return
threading.Thread(target=rd, daemon=True).start()
dl = time.time() + 20
while not holder and time.time() < dl and proc.poll() is None: time.sleep(0.05)
if not holder: fail("av-testserver did not print LISTENING within 20s")
base = holder[0]; hostport = base.split("//")[1]
host, port = hostport.split(":"); port = int(port)
threading.Thread(target=lambda: [None for _ in proc.stdout], daemon=True).start()

def upload(name, size):
    b = "----avstream"
    head = ('--%s\r\nContent-Disposition: form-data; name="file"; filename="%s"\r\n'
            'Content-Type: application/octet-stream\r\n\r\n' % (b, name)).encode()
    tail = ("\r\n--%s--\r\n" % b).encode()
    c = http.client.HTTPConnection(host, port, timeout=120)
    c.putrequest("POST", "/files?ttl=30d&name=" + name)
    c.putheader("X-Admin-Key", ADMIN)
    c.putheader("Content-Type", "multipart/form-data; boundary=" + b)
    c.putheader("Content-Length", str(len(head) + size + len(tail)))
    c.endheaders(); c.send(head)
    chunk = bytes((i * 7 + 13) & 255 for i in range(1 << 20)); left = size
    while left:
        n = min(left, len(chunk)); c.send(chunk[:n]); left -= n
    c.send(tail)
    r = c.getresponse(); body = r.read()
    if r.status != 201: fail("upload answered %s: %r" % (r.status, body[:200]))
    j = json.loads(body); c.close()
    return j["id"], j["api_key"]

def rss_kib():
    out = subprocess.run(["ps", "-o", "rss=", "-p", str(proc.pid)], capture_output=True, text=True).stdout.strip()
    return int(out) if out else 0

def stats():
    c = http.client.HTTPConnection(host, port, timeout=10)
    c.request("GET", "/__test/stats"); r = c.getresponse(); b = r.read(); c.close()
    return json.loads(b)

MiB = 1 << 20
# ---- 1. lazy pull: 20 slow readers on a big file; server memory must stay far below file size
BIG = 256 * MiB
bid, bkey = upload("big.bin", BIG)
time.sleep(1.0)
baseline = rss_kib()
socks = []
for i in range(20):
    s = socket.socket(); s.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 32768)
    s.settimeout(10); s.connect((host, port))
    s.sendall(("GET /f/%s/big.bin HTTP/1.1\r\nHost: x\r\nX-Api-Key: %s\r\n\r\n" % (bid, bkey)).encode())
    socks.append(s)
got = [0] * 20; stop = time.time() + 8; peak = baseline
def slow(i):
    s = socks[i]
    while time.time() < stop:
        try:
            d = s.recv(16384)
        except socket.timeout:
            continue
        except OSError:
            return
        if not d: return
        got[i] += len(d); time.sleep(0.2)
ths = [threading.Thread(target=slow, args=(i,), daemon=True) for i in range(20)]
for t in ths: t.start()
while time.time() < stop:
    peak = max(peak, rss_kib()); time.sleep(0.1)
for t in ths: t.join(3)
if min(got) == 0: fail("a slow reader received no bytes at all (server not streaming)")
if sum(got) > BIG: fail("slow readers somehow consumed more than one file; harness error")
growth = (peak - baseline) / 1024.0
if growth > 48:
    fail("server RSS grew %.0f MiB with 20 slow readers (consumed %.1f MiB total): storage is read ahead of clients, not pulled lazily" % (growth, sum(got) / MiB))
for s in socks: s.close()

# ---- 2. truncated storage: promised Content-Length, storage ends early -> abort
SZ = 8 * MiB + 123
tid, tkey = upload("trunc.bin", SZ)
cands = []
for d, _, fs in os.walk(tmp):
    for f in fs:
        p = os.path.join(d, f)
        try:
            if os.path.getsize(p) == SZ: cands.append(p)
        except OSError: pass
if len(cands) != 1: fail("could not locate the stored object file (%d candidates of %d bytes under TMPDIR)" % (len(cands), SZ))
os.truncate(cands[0], 3 * MiB)

s = socket.socket(); s.settimeout(15); s.connect((host, port))
s.sendall(("GET /f/%s/trunc.bin HTTP/1.1\r\nHost: x\r\nX-Api-Key: %s\r\n\r\n" % (tid, tkey)).encode())
buf = b""; end = "eof"
try:
    while b"\r\n\r\n" not in buf:
        d = s.recv(65536)
        if not d: break
        buf += d
    hdr, _, rest = buf.partition(b"\r\n\r\n")
    lines = hdr.decode("latin1").split("\r\n")
    if " 200 " not in lines[0] + " " and " 206 " not in lines[0] + " ":
        fail("truncated object answered %r instead of starting a 200 (cannot test abort)" % lines[0])
    cl = None
    for l in lines[1:]:
        if l.lower().startswith("content-length:"): cl = int(l.split(":", 1)[1])
    if cl != SZ: fail("Content-Length %s is not the promised size %d" % (cl, SZ))
    body = len(rest)
    while True:
        d = s.recv(65536)
        if not d: break
        body += len(d)
except socket.timeout:
    fail("connection left hanging after storage ended early (neither completed nor aborted)")
except ConnectionError:
    end = "reset"; body = locals().get("body", 0)
if body >= SZ: fail("client received a full-length body from truncated storage")
if end == "eof" and body >= 3 * MiB + 1 and body != 3 * MiB and False: pass
s.close()

if subprocess.run(["sh", "-c", "command -v curl"], capture_output=True).returncode == 0:
    out = os.path.join(work, "curl.out")
    r = subprocess.run(["curl", "-sS", "--max-time", "20", "-o", out, "-H", "X-Api-Key: " + tkey,
                        "%s/f/%s/trunc.bin" % (base, tid)], capture_output=True, text=True, timeout=40)
    if r.returncode == 0: fail("curl exited 0 on a truncated transfer (short body closed as complete)")

time.sleep(1.0)
st = stats()
if st.get("download_records", 0) != 0:
    fail("download_records=%s after only abandoned/aborted transfers; expected 0" % st.get("download_records"))
print("OK download-streaming: slow-reader RSS growth %.1f MiB; truncated storage aborted" % growth)
cleanup()
PY
