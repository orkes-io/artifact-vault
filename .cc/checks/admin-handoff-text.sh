#!/bin/sh
# admin-handoff-text: handoff text and commands from POST /files, run for real.
set -eu
cd "$(git rev-parse --show-toplevel)"
cargo build --release -p av-testkit --bin av-testserver >&2 || { echo "FAIL: cargo build of av-testserver failed"; exit 1; }
BIN="$PWD/target/release/av-testserver"
[ -x "$BIN" ] || { echo "FAIL: $BIN missing"; exit 1; }
exec python3 -I - "$BIN" <<'PY'
import sys, os, subprocess, threading, tempfile, json, hashlib, shutil, http.client, urllib.parse, time

BIN = sys.argv[1]
ADMIN = "adm_" + "k3y" * 8
def fail(msg):
    print("FAIL: " + msg); sys.stdout.flush(); os._exit(1)

env = dict(os.environ, ADMIN_KEY=ADMIN, AV_SEED="none")
proc = subprocess.Popen([BIN], stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, env=env, text=True)
base = {}
def rd():
    for line in proc.stdout:
        if line.startswith("LISTENING "):
            base["u"] = line.split(None, 1)[1].strip(); return
t = threading.Thread(target=rd, daemon=True); t.start(); t.join(30)
if "u" not in base:
    proc.kill(); fail("av-testserver did not print LISTENING within 30s")
u = urllib.parse.urlparse(base["u"])
threading.Thread(target=lambda: [None for _ in proc.stdout], daemon=True).start()

def upload(data, fname, query):
    b = "----avb" + os.urandom(6).hex()
    body = (f"--{b}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"upload.bin\"\r\n"
            f"Content-Type: application/octet-stream\r\n\r\n").encode() + data + f"\r\n--{b}--\r\n".encode()
    c = http.client.HTTPConnection(u.hostname, u.port, timeout=30)
    c.request("POST", "/files?" + urllib.parse.urlencode(query), body=body,
              headers={"X-Admin-Key": ADMIN, "Content-Type": "multipart/form-data; boundary=" + b})
    r = c.getresponse(); raw = r.read(); c.close()
    if r.status != 201: fail(f"upload of {fname!r} answered {r.status}: {raw[:200]!r}")
    return json.loads(raw)

tmp = tempfile.mkdtemp()
shim = os.path.join(tmp, "shim"); os.mkdir(shim)
if not shutil.which("sha256sum"):
    p = os.path.join(shim, "sha256sum")
    open(p, "w").write('#!/bin/sh\nexec shasum -a 256 "$@"\n'); os.chmod(p, 0o755)
penv = dict(os.environ, PATH=shim + os.pathsep + os.environ.get("PATH", ""))

NOTE = "Helios Bank prod; ticket SUP-4812"
names = ["plain-5.6.3.zip", 'a b"c;$(x).zip']
try:
    for name in names:
        data = os.urandom(5000) + name.encode()
        sha = hashlib.sha256(data).hexdigest()
        j = upload(data, name, {"ttl": "30d", "name": name, "note": NOTE})
        h, cmds, key, url = j.get("handoff", ""), j.get("commands", {}), j["api_key"], j["url"]
        tag = f"[{name}] "
        if j.get("sha256") != sha: fail(tag + "sha256 mismatch")
        for need in ["curl -fL -C - -O", "wget -c", "X-Api-Key", "sha256sum -c -", sha,
                     "~/.netrc", "--netrc", "UTC", "401", "410", "503"]:
            if need not in h: fail(tag + f"handoff lacks {need!r}")
        if j["expires_at"][:10] not in "".join(h.split()) and j["expires_at"][:10] not in h:
            fail(tag + "handoff lacks the UTC expiry date")
        for label, text in [("handoff", h), ("commands", json.dumps(cmds))]:
            if "api_key=" in text: fail(tag + f"{label} contains api_key=")
            if NOTE in text or "SUP-4812" in text or "Helios Bank" in text: fail(tag + f"{label} contains the note")
        for k in ("curl", "wget", "verify", "netrc"):
            if not cmds.get(k): fail(tag + f"commands.{k} missing")
        if cmds["curl"] not in h or cmds["wget"] not in h or cmds["verify"] not in h:
            fail(tag + "commands are not the strings embedded in handoff")
        # verify line really runs and prints OK
        d = os.path.join(tmp, "v" + os.urandom(3).hex()); os.mkdir(d)
        open(os.path.join(d, name), "wb").write(data)
        r = subprocess.run(["sh", "-c", cmds["verify"]], cwd=d, env=penv, capture_output=True, text=True, timeout=30)
        if r.returncode != 0 or "OK" not in r.stdout: fail(tag + f"verify gave rc={r.returncode} out={r.stdout!r} err={r.stderr[:150]!r}")
        # parse curl / wget in sh and capture the intended arguments
        for tool in ("curl", "wget"):
            cmd = cmds[tool]
            if subprocess.run(["sh", "-n", "-c", cmd], capture_output=True, timeout=10).returncode != 0:
                fail(tag + f"{tool} command does not parse in sh")
            script = 'curl(){ printf "%s\\n" "$@"; }\nwget(){ printf "%s\\n" "$@"; }\n' + cmd + "\n"
            r = subprocess.run(["sh", "-c", script], capture_output=True, text=True, timeout=10, cwd=tmp)
            args = r.stdout.split("\n")
            if args and args[-1] == "": args.pop()
            if r.returncode != 0: fail(tag + f"{tool} command failed to run under sh: {r.stderr[:150]}")
            if url not in args: fail(tag + f"{tool} args lack the exact url {url}: {args}")
            if not any(a.endswith("X-Api-Key: " + key) for a in args): fail(tag + f"{tool} args lack the X-Api-Key header")
            if name in args: fail(tag + f"{tool} passes the raw filename as an argument")
            if tool == "curl" and " ".join(args[:-1]).find("-fL -C - -O") < 0 and not all(f in args for f in ("-C", "-O")):
                fail(tag + f"curl args wrong: {args}")
            if tool == "wget" and "-c" not in args: fail(tag + f"wget args lack -c: {args}")
        if '"' in name and "%22" not in url: fail(tag + "url does not percent-encode the quote")
        if "$" in name and "%24" not in url: fail(tag + "url does not percent-encode $")
finally:
    proc.kill(); shutil.rmtree(tmp, ignore_errors=True)
print("OK admin-handoff-text")
PY
