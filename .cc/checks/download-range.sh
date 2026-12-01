#!/usr/bin/env bash
# download-range: Range handling on GET /f/{id}/{name}, against av-testserver.
set -u
cd "$(git rev-parse --show-toplevel)" || exit 1
command -v python3 >/dev/null || { echo "FAIL: python3 missing"; exit 1; }
cargo build --release -p av-testkit --bin av-testserver >&2 || { echo "FAIL: cargo build of av-testserver failed"; exit 1; }
BIN="$PWD/target/release/av-testserver"
[ -x "$BIN" ] || { echo "FAIL: $BIN not built"; exit 1; }
exec python3 -I - "$BIN" <<'PY'
import sys, os, subprocess, threading, http.client, json, re, hashlib, time
binp = sys.argv[1]
ADMIN = "admin-key-0123456789abcdef"
env = dict(os.environ, ADMIN_KEY=ADMIN, AV_SEED="none")
p = subprocess.Popen([binp], env=env, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
def fail(msg):
    print("FAIL: " + msg); p.kill(); sys.stdout.flush(); os._exit(1)
holder = {}
def rd():
    for line in p.stdout:
        m = re.match(r"LISTENING http://([\d.]+):(\d+)", line)
        if m and "addr" not in holder: holder["addr"] = (m.group(1), int(m.group(2)))
threading.Thread(target=rd, daemon=True).start()
t0 = time.time()
while "addr" not in holder:
    if time.time() - t0 > 20 or p.poll() is not None: fail("test server did not print LISTENING within 20s")
    time.sleep(0.05)
host, port = holder["addr"]
def req(method, path, headers=None, body=None):
    c = http.client.HTTPConnection(host, port, timeout=15)
    c.request(method, path, body=body, headers=headers or {})
    r = c.getresponse(); data = r.read(); h = {k.lower(): v for k, v in r.getheaders()}
    c.close(); return r.status, h, data
try:
    size = 1000
    data = bytes((i * 7 + 3) % 256 for i in range(size))
    bd = "----avbound123"
    body = (f'--{bd}\r\nContent-Disposition: form-data; name="file"; filename="range.bin"\r\n'
            f'Content-Type: application/octet-stream\r\n\r\n').encode() + data + f"\r\n--{bd}--\r\n".encode()
    st, h, b = req("POST", "/files?ttl=1d", {"X-Admin-Key": ADMIN, "Content-Type": "multipart/form-data; boundary=" + bd}, body)
    if st != 201: fail(f"upload gave {st}, wanted 201")
    j = json.loads(b); fid, key = j["id"], j["api_key"]
    path = f"/f/{fid}/range.bin"; auth = {"X-Api-Key": key}
    def get(rng=None, extra=None):
        hd = dict(auth)
        if rng is not None: hd["Range"] = rng
        hd.update(extra or {})
        return req("GET", path, hd)
    st, h, b = get()
    if st != 200 or b != data: fail("plain GET is not 200 with full body")
    etag = h.get("etag")
    # N- tail
    st, h, b = get("bytes=400-")
    if st != 206: fail(f"bytes=400- gave {st}, wanted 206")
    if h.get("content-range") != f"bytes 400-{size-1}/{size}": fail(f"bytes=400- Content-Range was {h.get('content-range')!r}")
    if h.get("content-length") != str(size-400): fail("bytes=400- Content-Length is not size-N")
    if b != data[400:]: fail("bytes=400- body is not exactly the tail")
    # bounded
    st, h, b = get("bytes=0-9")
    if st != 206 or b != data[:10]: fail(f"bytes=0-9 gave {st} / wrong bytes")
    if h.get("content-range") != f"bytes 0-9/{size}": fail("bytes=0-9 wrong Content-Range")
    # suffix
    st, h, b = get("bytes=-10")
    if st != 206 or b != data[-10:]: fail(f"bytes=-10 gave {st} / wrong bytes")
    if h.get("content-range") != f"bytes {size-10}-{size-1}/{size}": fail("bytes=-10 wrong Content-Range")
    # 416
    for r in (f"bytes={size}-", f"bytes={size+500}-", f"bytes={size}-{size+10}"):
        st, h, b = get(r)
        if st != 416: fail(f"{r} gave {st}, wanted 416")
        if h.get("content-range") != f"bytes */{size}": fail(f"{r} Content-Range was {h.get('content-range')!r}")
        txt = b.decode("utf-8", "replace")
        if not txt.strip() or len(txt) > 200 or any(data[i:i+16] in b for i in (0, 500)): fail("416 body is not a short sentence")
    # fallbacks to 200
    st, h, b = get("bytes=0-9,20-29")
    if st != 200 or b != data: fail(f"multi-range gave {st}, wanted full 200")
    st, h, b = get("bytes=400-", {"If-Range": '"deadbeef-not-the-etag"'})
    if st != 200 or b != data: fail(f"mismatched If-Range gave {st}, wanted full 200")
    if etag:
        st, h, b = get("bytes=400-", {"If-Range": etag})
        if st != 206 or b != data[400:]: fail(f"matching If-Range gave {st}, wanted 206")
    print("OK download-range")
finally:
    p.kill()
PY
