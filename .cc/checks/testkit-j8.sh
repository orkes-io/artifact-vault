#!/usr/bin/env bash
# J8: the real artifact-vault binary fails fast and names what is wrong.
set -eu
cd "$(git rev-parse --show-toplevel)"
command -v python3 >/dev/null || { echo "FAIL: python3 missing"; exit 1; }
cargo build --release -p av-app >/dev/null 2>&1 || { echo "FAIL: cargo build --release -p av-app failed"; exit 1; }
BIN="$PWD/target/release/artifact-vault"
[ -x "$BIN" ] || { echo "FAIL: $BIN not built"; exit 1; }
exec python3 -I - "$BIN" <<'PY'
import os, re, socket, subprocess, sys, tempfile, time
from concurrent.futures import ThreadPoolExecutor

BIN = sys.argv[1]
HOME = tempfile.mkdtemp()

def free_port():
    s = socket.socket(); s.bind(("127.0.0.1", 0)); p = s.getsockname()[1]; s.close(); return p

def run(extra, bound):
    env = {"PATH": os.environ.get("PATH", "/usr/bin:/bin"), "HOME": HOME,
           "AWS_EC2_METADATA_DISABLED": "true", "PORT": str(free_port())}
    env.update(extra)
    t0 = time.time()
    p = subprocess.Popen([BIN], env=env, stdin=subprocess.DEVNULL,
                         stdout=subprocess.PIPE, stderr=subprocess.PIPE, cwd=HOME)
    try:
        out, err = p.communicate(timeout=bound)
    except subprocess.TimeoutExpired:
        p.kill(); p.communicate()
        return None, time.time() - t0, "", ""
    return p.returncode, time.time() - t0, out.decode("utf8", "replace"), err.decode("utf8", "replace")

GOOD = {"AWS_REGION": "us-east-1", "S3_BUCKET": "av-test-bucket",
        "SSM_PREFIX": "/av/test", "ADMIN_KEY": "k" * 32}
fails = []

def missing(names):
    e = {k: v for k, v in GOOD.items() if k not in names}
    rc, dt, out, err = run(e, 6)
    tag = "missing " + ",".join(names)
    if rc is None: fails.append(f"{tag}: still running after 6s"); return
    if rc == 0: fails.append(f"{tag}: exit 0")
    if dt > 2.0: fails.append(f"{tag}: took {dt:.1f}s (>2s)")
    for n in names:
        if n not in err: fails.append(f"{tag}: stderr does not name {n}")
    for n in GOOD:
        if n not in names and n in err and n != "ADMIN_KEY":
            fails.append(f"{tag}: stderr names set variable {n}")
    if re.search(r"listening", out + err, re.I): fails.append(f"{tag}: printed a listening line")

def short_key():
    key = "shortkey1234567"  # 15 chars
    e = dict(GOOD, ADMIN_KEY=key)
    rc, dt, out, err = run(e, 6)
    if rc is None: fails.append("short key: still running after 6s"); return
    if rc == 0: fails.append("short key: exit 0")
    if dt > 2.0: fails.append(f"short key: took {dt:.1f}s")
    if "ADMIN_KEY" not in err: fails.append("short key: stderr does not name ADMIN_KEY")
    if "16" not in err: fails.append("short key: stderr gives no 16-character hint")
    if key in out + err: fails.append("short key: key echoed to output")
    if re.search(r"listening", out + err, re.I): fails.append("short key: printed a listening line")

def unreachable():
    dead = free_port()
    e = dict(GOOD, S3_BUCKET="av-no-such-bucket",
             AWS_ENDPOINT_URL=f"http://127.0.0.1:{dead}",
             AWS_ACCESS_KEY_ID="test", AWS_SECRET_ACCESS_KEY="test")
    rc, dt, out, err = run(e, 14)
    if rc is None: fails.append("unreachable: still running after 14s"); return
    if rc == 0: fails.append("unreachable: exit 0")
    if dt > 10.0: fails.append(f"unreachable: took {dt:.1f}s (>10s)")
    if "av-no-such-bucket" not in err: fails.append("unreachable: stderr does not name the bucket")
    if not re.search(r"\b[A-Z][a-z0-9]+(?:[A-Z][A-Za-z0-9]*)+\b", err):
        fails.append("unreachable: stderr has no CamelCase AWS error code")
    if re.search(r"listening", out + err, re.I): fails.append("unreachable: printed a listening line")

jobs = [lambda: missing(["S3_BUCKET", "SSM_PREFIX"]),
        lambda: missing(["AWS_REGION", "S3_BUCKET", "SSM_PREFIX", "ADMIN_KEY"]),
        short_key, unreachable]
with ThreadPoolExecutor(len(jobs)) as ex:
    for f in [ex.submit(j) for j in jobs]:
        f.result()
if fails:
    print("FAIL: " + "; ".join(fails)); sys.exit(1)
print("OK testkit-j8")
PY
