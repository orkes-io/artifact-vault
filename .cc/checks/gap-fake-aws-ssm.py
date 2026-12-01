#!/usr/bin/env python3
"""gap-fake-aws-ssm: SSM semantics, the 40 rps throttle and SSM faults in the fake AWS endpoint.

Drives .cc/checks/lib/fake_aws.py (design/gap-fake-aws.md) over HTTP with hand-rolled
SigV4-looking headers. Standard library only. Every wait is bounded.
"""
import http.client
import json
import os
import socket
import sys
import threading
import time
import traceback
from urllib.parse import urlparse

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "lib"))

AUTH = ("AWS4-HMAC-SHA256 Credential=AKIATESTKEY/20260101/us-east-1/ssm/aws4_request, "
        "SignedHeaders=host;x-amz-target, Signature=" + "0" * 64)


class Fail(Exception):
    pass


def need(cond, msg):
    if not cond:
        raise Fail(msg)


def ssm(url, op, body, timeout=5.0):
    """One SSM JSON 1.1 call on a fresh connection -> (status, headers(lowercase), parsed json or None)."""
    u = urlparse(url)
    conn = http.client.HTTPConnection(u.hostname, u.port, timeout=timeout)
    try:
        raw = json.dumps(body).encode()
        conn.request("POST", "/", body=raw, headers={
            "Content-Type": "application/x-amz-json-1.1",
            "X-Amz-Target": "AmazonSSM." + op,
            "Authorization": AUTH,
            "Content-Length": str(len(raw)),
        })
        r = conn.getresponse()
        data = r.read()
        hdrs = {k.lower(): v for k, v in r.getheaders()}
        try:
            parsed = json.loads(data) if data else None
        except ValueError:
            parsed = None
        return r.status, hdrs, parsed
    finally:
        conn.close()


def put(url, name, value, **kw):
    body = {"Name": name, "Value": value, "Type": "String", "Tier": "Standard"}
    body.update(kw)
    return ssm(url, "PutParameter", body)


def get(url, name, timeout=5.0):
    return ssm(url, "GetParameter", {"Name": name}, timeout=timeout)


def errtype(hdrs, parsed):
    t = (parsed or {}).get("__type", "") if isinstance(parsed, dict) else ""
    return t.split("#")[-1], hdrs.get("x-amzn-errortype", "").split(":")[0].split("#")[-1]


def getp(p, attr):
    if isinstance(p, dict):
        return p.get(attr)
    return getattr(p, attr)


def new_fake(FakeAws, **kw):
    f = FakeAws(buckets={"b"}, **kw)
    return f, f.start()


def t_put_get(FakeAws):
    f, url = new_fake(FakeAws, ssm_rps=None)
    try:
        s, _, b = put(url, "/av/test/one", "v1")
        need(s == 200, "PutParameter new name answered %s, not 200" % s)
        need(isinstance(b, dict) and b.get("Version") == 1, "first put should return Version 1, got %r" % (b,))
        s, _, b = get(url, "/av/test/one")
        need(s == 200 and b["Parameter"]["Value"] == "v1", "GetParameter did not return the stored value: %s %r" % (s, b))
        s, _, b = put(url, "/av/test/one", "v2", Overwrite=True)
        need(s == 200 and b.get("Version") == 2, "overwrite should answer 200 and Version 2, got %s %r" % (s, b))
        s, _, b = get(url, "/av/test/one")
        need(b["Parameter"]["Value"] == "v2", "value after overwrite is not v2: %r" % (b,))
        p = f.params["/av/test/one"]
        need(getp(p, "version") == 2, "fake.params version is %r, want 2" % getp(p, "version"))
        need(getp(p, "type") == "String", "recorded Type is %r, want String" % getp(p, "type"))
        need(getp(p, "tier") == "Standard", "recorded Tier is %r, want Standard" % getp(p, "tier"))
        need(getp(p, "value") == "v2", "fake.params value is %r" % getp(p, "value"))
    finally:
        f.stop()


def t_overwrite_false(FakeAws):
    f, url = new_fake(FakeAws, ssm_rps=None)
    try:
        s, _, _ = put(url, "/av/test/ow", "orig")
        need(s == 200, "setup put failed: %s" % s)
        s, h, b = put(url, "/av/test/ow", "changed", Overwrite=False)
        need(s == 400, "Overwrite false on existing name answered %s, want 400" % s)
        need("ParameterAlreadyExists" in errtype(h, b), "error type is %r, want ParameterAlreadyExists" % (errtype(h, b),))
        s, _, b = get(url, "/av/test/ow")
        need(b["Parameter"]["Value"] == "orig", "stored value changed after refused put: %r" % (b,))
    finally:
        f.stop()


def t_missing(FakeAws):
    f, url = new_fake(FakeAws, ssm_rps=None)
    try:
        s, h, b = get(url, "/av/never/stored")
        need(s == 400, "missing parameter answered %s, want 400" % s)
        body_t, hdr_t = errtype(h, b)
        need(body_t == "ParameterNotFound", "body __type is %r, want ParameterNotFound" % body_t)
        need(hdr_t == "ParameterNotFound", "x-amzn-ErrorType is %r, want ParameterNotFound" % hdr_t)
    finally:
        f.stop()


def t_by_path(FakeAws):
    f, url = new_fake(FakeAws, ssm_rps=None)
    try:
        for n, v in (("/av/p/a", "A"), ("/av/p/b", "B"), ("/av/other/c", "C")):
            s, _, _ = put(url, n, v)
            need(s == 200, "setup put %s failed: %s" % (n, s))
        s, _, b = ssm(url, "GetParametersByPath", {"Path": "/av/p"})
        need(s == 200, "GetParametersByPath answered %s" % s)
        got = {x["Name"]: x["Value"] for x in b["Parameters"]}
        need(got == {"/av/p/a": "A", "/av/p/b": "B"}, "children of /av/p wrong: %r" % got)
        s, _, b = ssm(url, "GetParametersByPath", {"Path": "/av/empty"})
        need(s == 200 and b.get("Parameters") == [], "path with no children should be an empty success, got %s %r" % (s, b))
        s, _, b = ssm(url, "GetParametersByPath", {"Path": "/av/p", "MaxResults": 1})
        need(s == 200 and len(b["Parameters"]) == 1, "MaxResults 1 should return one parameter, got %r" % (b,))
        need(b.get("NextToken"), "MaxResults 1 with two children should return a NextToken, got %r" % (b,))
        s, _, b2 = ssm(url, "GetParametersByPath", {"Path": "/av/p", "MaxResults": 1, "NextToken": b["NextToken"]})
        need(s == 200 and len(b2["Parameters"]) == 1 and b2["Parameters"][0]["Name"] != b["Parameters"][0]["Name"],
             "following NextToken should return the other child, got %s %r" % (s, b2))
    finally:
        f.stop()


def t_invalid(FakeAws):
    f, url = new_fake(FakeAws, ssm_rps=None)
    try:
        s, h, b = put(url, "/av/big", "x" * 4097)
        need(s == 400 and "ValidationException" in errtype(h, b),
             "4097-byte value answered %s %r, want 400 ValidationException" % (s, errtype(h, b)))
        s, h, b = put(url, "noleadingslash", "v")
        need(s == 400 and "ValidationException" in errtype(h, b),
             "name without leading slash answered %s %r, want 400 ValidationException" % (s, errtype(h, b)))
        need("/av/big" not in f.params and "noleadingslash" not in f.params,
             "refused puts were stored: %r" % (list(f.params),))
        s, _, b = put(url, "/av/limit", "y" * 4096)
        need(s == 200, "a 4096-byte value must be accepted, got %s" % s)
    finally:
        f.stop()


def t_throttle(FakeAws):
    f, url = new_fake(FakeAws)  # default 40 rps
    try:
        N = 60
        results = [None] * N
        start = threading.Event()

        def worker(i):
            start.wait(5)
            try:
                results[i] = put(url, "/av/thr/%d" % i, "v%d" % i)
            except Exception as e:  # recorded, judged below
                results[i] = ("exc", repr(e), None)

        ths = [threading.Thread(target=worker, args=(i,), daemon=True) for i in range(N)]
        for t in ths:
            t.start()
        t0 = time.monotonic()
        start.set()
        for t in ths:
            t.join(15)
        elapsed = time.monotonic() - t0
        need(all(r is not None for r in results), "some PutParameter calls never answered within 15 s")
        need(not any(r[0] == "exc" for r in results), "a call failed: %r" % [r for r in results if r[0] == "exc"][:1])
        need(elapsed < 1.0, "60 calls took %.2f s, more than one second, so the throttle cannot be judged" % elapsed)
        ok = [i for i, r in enumerate(results) if r[0] == 200]
        thr = [i for i, r in enumerate(results) if r[0] == 400]
        need(len(ok) + len(thr) == N, "unexpected statuses: %r" % sorted({r[0] for r in results}))
        need(len(ok) <= 40, "%d of 60 calls inside one second succeeded; at most 40 may" % len(ok))
        need(len(thr) >= 20, "only %d calls throttled out of 60, want at least 20" % len(thr))
        for i in thr:
            _, h, b = results[i]
            need("ThrottlingException" in errtype(h, b), "throttled call %d answered %r, want ThrottlingException" % (i, errtype(h, b)))
            need(("/av/thr/%d" % i) not in f.params, "throttled write /av/thr/%d is present" % i)
        for i in ok:
            need(("/av/thr/%d" % i) in f.params, "accepted write /av/thr/%d is missing" % i)
        marked = [o for o in f.ops if o.get("service") == "ssm" and o.get("throttled")]
        need(len(marked) == len(thr), "%d ops marked throttled, but %d calls were throttled" % (len(marked), len(thr)))
        need(f.stats().get("ssm_throttled", 0) >= len(thr), "stats ssm_throttled is %r" % f.stats().get("ssm_throttled"))
    finally:
        f.stop()


def t_hang(FakeAws):
    f, url = new_fake(FakeAws, ssm_rps=None)
    try:
        f.put_parameter("/av/hang", "alive")
        f.fault("ssm", op="GetParameter", kind="hang", count=1)
        got_bytes = False
        timed_out = False
        u = urlparse(url)
        conn = socket.create_connection((u.hostname, u.port), timeout=1.0)
        try:
            raw = json.dumps({"Name": "/av/hang"}).encode()
            req = ("POST / HTTP/1.1\r\nHost: %s:%d\r\nContent-Type: application/x-amz-json-1.1\r\n"
                   "X-Amz-Target: AmazonSSM.GetParameter\r\nAuthorization: %s\r\nContent-Length: %d\r\n\r\n"
                   % (u.hostname, u.port, AUTH, len(raw))).encode() + raw
            conn.sendall(req)
            try:
                d = conn.recv(4096)
                got_bytes = bool(d)
            except socket.timeout:
                timed_out = True
        finally:
            conn.close()
        need(timed_out and not got_bytes, "a hung GetParameter should time out the client with no bytes (timeout=%s, bytes=%s)" % (timed_out, got_bytes))
        f.release_hangs()
        s, _, b = get(url, "/av/hang", timeout=5.0)
        need(s == 200 and b["Parameter"]["Value"] == "alive",
             "the next identical request after release should answer normally, got %s %r" % (s, b))
    finally:
        f.stop()


def t_faults_leave_state(FakeAws):
    f, url = new_fake(FakeAws, ssm_rps=None)
    try:
        # throttle
        f.fault("ssm", op="PutParameter", kind="throttle", count=1)
        s, h, b = put(url, "/av/f/thr", "x")
        need(s == 400 and "ThrottlingException" in errtype(h, b), "throttle fault answered %s %r, want 400 ThrottlingException" % (s, errtype(h, b)))
        need("/av/f/thr" not in f.params, "throttled PutParameter stored the parameter")
        # http500
        f.fault("ssm", op="PutParameter", kind="http500", count=1)
        s, h, b = put(url, "/av/f/500", "x")
        need(s == 500 and "InternalServerError" in errtype(h, b), "http500 fault answered %s %r, want 500 InternalServerError" % (s, errtype(h, b)))
        need("/av/f/500" not in f.params, "http500 PutParameter stored the parameter")
        # hang
        f.fault("ssm", op="PutParameter", kind="hang", count=1)
        try:
            r = ssm(url, "PutParameter", {"Name": "/av/f/hang", "Value": "x", "Type": "String"}, timeout=1.0)
            raise Fail("hang fault answered %s instead of no response" % (r[0],))
        except (socket.timeout, TimeoutError):
            pass
        except (http.client.HTTPException, OSError) as e:
            if isinstance(e, socket.timeout):
                pass
            else:
                raise Fail("hang fault produced %r instead of a silent timeout" % (e,))
        f.release_hangs()
        time.sleep(0.3)
        need("/av/f/hang" not in f.params, "hung PutParameter stored the parameter after release")
        # faults are spent: a normal put works
        s, _, _ = put(url, "/av/f/ok", "x")
        need(s == 200 and "/av/f/ok" in f.params, "a put after the faults were spent failed: %s" % s)
    finally:
        f.stop()


def main():
    try:
        from fake_aws import FakeAws  # noqa: E402
    except Exception as e:
        print("FAIL: cannot import FakeAws from .cc/checks/lib/fake_aws.py: %r" % (e,))
        return 1
    tests = [t_put_get, t_overwrite_false, t_missing, t_by_path, t_invalid, t_throttle, t_hang, t_faults_leave_state]
    for t in tests:
        try:
            t(FakeAws)
        except Fail as e:
            print("FAIL: %s: %s" % (t.__name__, e))
            return 1
        except Exception as e:
            traceback.print_exc(file=sys.stderr)
            print("FAIL: %s raised %r" % (t.__name__, e))
            return 1
        if t is t_invalid:
            time.sleep(1.1)  # let any sliding window empty before the throttle test
    print("OK: gap-fake-aws-ssm")
    return 0


if __name__ == "__main__":
    rc = main()
    sys.stdout.flush()
    os._exit(rc)
