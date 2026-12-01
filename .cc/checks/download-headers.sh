#!/bin/bash
# download-headers: contract headers, stored name wins, UTF-8 filename*, no header injection, HEAD parity.
set -eu
cd "$(git rev-parse --show-toplevel)"
command -v python3 >/dev/null || { echo "FAIL: python3 missing"; exit 1; }
cargo build --release -p av-testkit --bin av-testserver >&2 || { echo "FAIL: cargo build of av-testserver failed"; exit 1; }
BIN="$PWD/target/release/av-testserver"
[ -x "$BIN" ] || { echo "FAIL: $BIN not built"; exit 1; }
exec python3 -I - "$BIN" "$PWD/product/ux/data/links.json" <<'PY'
import sys, os, json, subprocess, threading, time, re, hashlib, http.client, urllib.parse, uuid

binp, linksp = sys.argv[1], sys.argv[2]
links = {l['id']: l for l in json.load(open(linksp))['links']}
ADMIN = 'adminkey-' + uuid.uuid4().hex

def fail(msg):
    print("FAIL: " + msg); sys.stdout.flush(); os._exit(1)

env = dict(os.environ, ADMIN_KEY=ADMIN, AV_SEED='named', AV_SEED_CAP='65536', AV_SEED_BIG_CAP='65536')
env.pop('AV_TEST_BIG', None)
p = subprocess.Popen([binp], env=env, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
box = {}
def rd():
    for line in p.stdout:
        if line.startswith('LISTENING ') and 'url' not in box:
            box['url'] = line.split()[1].strip()
threading.Thread(target=rd, daemon=True).start()
dl = time.time() + 30
while 'url' not in box and time.time() < dl and p.poll() is None:
    time.sleep(0.05)
if 'url' not in box:
    p.kill(); fail("av-testserver did not print LISTENING within 30s")
u = urllib.parse.urlparse(box['url'])

def req(method, path, headers=None, body=None):
    c = http.client.HTTPConnection(u.hostname, u.port, timeout=20)
    c.request(method, path, body=body, headers=headers or {})
    r = c.getresponse()
    data = r.read()
    hs = r.getheaders()
    c.close()
    return r.status, hs, data

def one(hs, name):
    v = [x for k, x in hs if k.lower() == name.lower()]
    if len(v) != 1: fail("expected exactly one %s header, got %d" % (name, len(v)))
    return v[0]

def pct(s):
    ok = set(b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789!#$&+-.^_`|~")
    return ''.join(chr(b) if b in ok else '%%%02X' % b for b in s.encode())

def check_cd(cd, name):
    m = re.fullmatch(r'attachment; filename="([^"]*)"; filename\*=UTF-8\'\'([^;\s]*)', cd)
    if not m: fail("Content-Disposition has unexpected shape: %r" % cd)
    fb, star = m.group(1), m.group(2)
    if not all(32 <= ord(ch) < 127 for ch in fb): fail("filename fallback not plain ASCII: %r" % fb)
    for bad in '";%\\\r\n': 
        if bad in fb: fail("filename fallback contains %r: %r" % (bad, fb))
    if urllib.parse.unquote(star, encoding='utf-8', errors='strict') != name:
        fail("filename* does not decode to the stored name %r: %r" % (name, star))
    if star.upper() != pct(name).upper(): fail("filename* not RFC 8187 percent-encoded: %r" % star)
    return fb

def seeded(id_, path_name='x.bin'):
    k = links[id_]['api_key']
    return req('GET', '/f/%s/%s' % (id_, urllib.parse.quote(path_name)), {'X-Api-Key': k}), k

try:
    # 1. full download contract headers + stored name beats URL segment
    (st, hs, body), k = seeded('EdgEutf8', 'other-name.zip')
    if st != 200: fail("GET EdgEutf8 returned %d" % st)
    if int(one(hs, 'Content-Length')) != len(body) or len(body) == 0: fail("Content-Length != body length")
    if one(hs, 'Accept-Ranges').lower() != 'bytes': fail("Accept-Ranges not bytes")
    sha = hashlib.sha256(body).hexdigest()
    if one(hs, 'X-Checksum-SHA256').lower() != sha: fail("X-Checksum-SHA256 does not match body")
    if sha not in one(hs, 'ETag').lower(): fail("ETag does not match checksum")
    cd = one(hs, 'Content-Disposition')
    name = links['EdgEutf8']['name']
    if 'other-name' in cd: fail("URL segment leaked into Content-Disposition: %r" % cd)
    check_cd(cd, name)
    if not all(32 <= ord(ch) < 127 for ch in cd): fail("Content-Disposition not pure visible ASCII")
    # also via /f/{id} without a name
    st2, hs2, b2 = req('GET', '/f/EdgEutf8', {'X-Api-Key': k})
    if st2 != 200 or b2 != body or one(hs2, 'Content-Disposition') != cd: fail("/f/{id} differs from /f/{id}/{name}")

    # 2. HEAD parity
    stH, hsH, bH = req('HEAD', '/f/EdgEutf8/other-name.zip', {'X-Api-Key': k})
    if stH != 200: fail("HEAD returned %d" % stH)
    if bH != b'': fail("HEAD returned a body")
    for h in ('Content-Length', 'Accept-Ranges', 'X-Checksum-SHA256', 'ETag', 'Content-Disposition'):
        if one(hsH, h) != one(hs, h): fail("HEAD %s differs from GET" % h)

    # 3. seeded quote/semicolon name
    (st, hs, body), _ = seeded('EdgEquot')
    if st != 200: fail("GET EdgEquot returned %d" % st)
    qn = links['EdgEquot']['name']
    check_cd(one(hs, 'Content-Disposition'), qn)
    names = [k2.lower() for k2, _ in hs]
    if len(names) != len(set(n for n in names if n != 'set-cookie')): fail("duplicate response header present")

    # 4. hostile name incl. CR LF via upload (rejected up front is acceptable)
    hostile = 'a"b;c%d\r\nX-Injected: 1.zip'
    bd = 'bd' + uuid.uuid4().hex
    mp = ('--%s\r\nContent-Disposition: form-data; name="file"; filename="f.bin"\r\n'
          'Content-Type: application/octet-stream\r\n\r\nhello-bytes\r\n--%s--\r\n' % (bd, bd)).encode()
    q = urllib.parse.urlencode({'name': hostile})
    st, hs, body = req('POST', '/files?' + q, {'X-Admin-Key': ADMIN, 'Content-Type': 'multipart/form-data; boundary=' + bd}, mp)
    if st == 201:
        j = json.loads(body)
        st, hs, body = req('GET', '/f/%s/x' % j['id'], {'X-Api-Key': j['api_key']})
        if st != 200: fail("download of hostile-named upload returned %d" % st)
        if any(k2.lower() == 'x-injected' for k2, _ in hs): fail("header injection: X-Injected present")
        cd = one(hs, 'Content-Disposition')
        if '\r' in cd or '\n' in cd: fail("CR/LF in Content-Disposition")
        check_cd(cd, j['name'])
    elif st != 400:
        fail("hostile-name upload answered %d, expected 201 or 400" % st)
    print("OK download-headers")
finally:
    p.kill()
PY
