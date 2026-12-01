#!/usr/bin/env python3
"""gap-fake-aws: S3 multipart behaviour of the fake AWS endpoint.

Scenarios: multipart assembles parts, metadata survives complete, small non-final
part is refused, abort discards upload, aws-chunked body is decoded, inflight
parts are reported.  Self-contained; uses only the FakeAws public API from
design/gap-fake-aws.md plus plain http.client / sockets.
"""
import hashlib
import http.client
import os
import re
import socket
import sys
import threading
import time
from urllib.parse import urlparse

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "lib"))

BUCKET = "b"
MIN_PART = 64 * 1024
AUTH = ("AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20261201/us-east-1/s3/aws4_request, "
        "SignedHeaders=host;x-amz-content-sha256, Signature=" + "0" * 64)


def fail(msg):
    print("FAIL: " + msg)
    sys.stdout.flush()
    os._exit(1)


def check(cond, msg):
    if not cond:
        fail(msg)


# Hard ceiling: the check can never hang.
_wd = threading.Timer(90, lambda: fail("check exceeded its 90 s ceiling"))
_wd.daemon = True
_wd.start()

try:
    from fake_aws import FakeAws
except Exception as e:  # noqa: BLE001
    fail("cannot import FakeAws from .cc/checks/lib/fake_aws.py: %r" % (e,))


def hostport(url):
    u = urlparse(url)
    return u.hostname, u.port


class Client:
    def __init__(self, url):
        self.host, self.port = hostport(url)

    def req(self, method, path, body=b"", headers=None):
        h = {"Authorization": AUTH, "x-amz-content-sha256": "UNSIGNED-PAYLOAD"}
        h.update(headers or {})
        c = http.client.HTTPConnection(self.host, self.port, timeout=15)
        try:
            c.request(method, path, body=body, headers=h)
            r = c.getresponse()
            data = r.read()
            return r.status, {k.lower(): v for k, v in r.getheaders()}, data
        except Exception as e:  # noqa: BLE001
            fail("%s %s failed: %r" % (method, path, e))
        finally:
            c.close()

    def create(self, key, headers=None):
        st, _, body = self.req("POST", "/%s/%s?uploads" % (BUCKET, key), b"", headers)
        check(st == 200, "CreateMultipartUpload %s answered %s" % (key, st))
        m = re.search(rb"<UploadId>([^<]+)</UploadId>", body)
        check(m is not None, "CreateMultipartUpload gave no UploadId: %r" % body[:200])
        return m.group(1).decode()

    def part(self, key, uid, n, data, headers=None):
        return self.req("PUT", "/%s/%s?partNumber=%d&uploadId=%s" % (BUCKET, key, n, uid), data, headers)

    def complete(self, key, uid, parts):
        xml = "<CompleteMultipartUpload>" + "".join(
            "<Part><PartNumber>%d</PartNumber><ETag>%s</ETag></Part>" % (n, e) for n, e in parts
        ) + "</CompleteMultipartUpload>"
        return self.req("POST", "/%s/%s?uploadId=%s" % (BUCKET, key, uid), xml.encode())


def payload(seed, n):
    out = bytearray()
    i = 0
    while len(out) < n:
        out += hashlib.sha256(("%s-%d" % (seed, i)).encode()).digest()
        i += 1
    return bytes(out[:n])


def make_fake():
    f = FakeAws(buckets={BUCKET}, min_part_size=MIN_PART)
    url = f.start()
    return f, url


def stored_bytes(fake, key):
    try:
        return fake.object_bytes("%s/%s" % (BUCKET, key))
    except Exception:  # noqa: BLE001
        return None


def main():
    fake, url = make_fake()
    try:
        cl = Client(url)

        # ---- multipart assembles parts (out of order, concurrent) + metadata survives complete
        key = "assemble.bin"
        parts = {1: payload("p1", 70000), 2: payload("p2", 80001), 3: payload("p3", 1234)}
        full = parts[1] + parts[2] + parts[3]
        uid = cl.create(key, {"x-amz-meta-av-name": "Release%20Notes.zip"})
        etags = {}
        errs = []

        def up(n, delay):
            time.sleep(delay)
            st, hd, _ = cl.part(key, uid, n, parts[n])
            if st != 200:
                errs.append("UploadPart %d answered %s" % (n, st))
            etags[n] = hd.get("etag", "")

        threads = [threading.Thread(target=up, args=(3, 0.0)),
                   threading.Thread(target=up, args=(2, 0.05)),
                   threading.Thread(target=up, args=(1, 0.10))]
        for t in threads:
            t.start()
        for t in threads:
            t.join(30)
            check(not t.is_alive(), "concurrent UploadPart did not finish within 30 s")
        check(not errs, "; ".join(errs))
        check(all(etags.get(n) for n in (1, 2, 3)), "UploadPart returned no ETag header: %r" % etags)

        st, _, body = cl.complete(key, uid, [(n, etags[n]) for n in (1, 2, 3)])
        check(st == 200, "CompleteMultipartUpload answered %s: %r" % (st, body[:200]))

        got = stored_bytes(fake, key)
        check(got is not None, "object missing from fake after Complete")
        check(got == full, "object is not the parts concatenated in part-number order")
        check(hashlib.sha256(got).hexdigest() == hashlib.sha256(full).hexdigest(), "sha256 mismatch")
        md5s = b"".join(hashlib.md5(parts[n]).digest() for n in (1, 2, 3))
        want_etag = hashlib.md5(md5s).hexdigest() + "-3"
        st, hd, gbody = cl.req("GET", "/%s/%s" % (BUCKET, key))
        check(st == 200, "GET after Complete answered %s" % st)
        check(gbody == full, "GET body differs from the uploaded payload")
        check(hd.get("etag", "").strip('"') == want_etag,
              "ETag %r is not md5-of-md5s-3 (%s)" % (hd.get("etag"), want_etag))

        # metadata survives complete: GET header and the fake's object table
        check(hd.get("x-amz-meta-av-name") == "Release%20Notes.zip",
              "GET lacks x-amz-meta-av-name after Complete (got %r)" % hd.get("x-amz-meta-av-name"))
        obj = fake.objects.get("%s/%s" % (BUCKET, key))
        check(obj is not None, "fake.objects has no entry for %s/%s" % (BUCKET, key))
        meta = getattr(obj, "meta", None)
        check(meta is not None and "Release%20Notes.zip" in repr(meta),
              "object table metadata lacks the av-name value: %r" % (meta,))

        # ---- small non-final part is refused
        key2 = "toosmall.bin"
        uid2 = cl.create(key2)
        st, hd1, _ = cl.part(key2, uid2, 1, payload("s1", 100))
        check(st == 200, "small part 1 upload answered %s" % st)
        st, hd2, _ = cl.part(key2, uid2, 2, payload("s2", 100))
        check(st == 200, "part 2 upload answered %s" % st)
        st, _, body = cl.complete(key2, uid2, [(1, hd1["etag"]), (2, hd2["etag"])])
        check(st == 400, "Complete with undersized non-final part answered %s, want 400" % st)
        check(b"EntityTooSmall" in body, "Complete error body lacks EntityTooSmall: %r" % body[:200])
        check("%s/%s" % (BUCKET, key2) not in fake.objects, "object created despite EntityTooSmall")
        st, _, _ = cl.req("GET", "/%s/%s" % (BUCKET, key2))
        check(st == 404, "GET of refused upload answered %s, want 404" % st)

        # ---- abort discards upload
        key3 = "abort.bin"
        uid3 = cl.create(key3)
        st, _, _ = cl.part(key3, uid3, 1, payload("a1", 2000))
        check(st == 200, "part before abort answered %s" % st)
        st, _, _ = cl.req("DELETE", "/%s/%s?uploadId=%s" % (BUCKET, key3, uid3))
        check(st == 204, "AbortMultipartUpload answered %s, want 204" % st)
        st, _, body = cl.part(key3, uid3, 2, payload("a2", 2000))
        check(st == 404, "UploadPart after abort answered %s, want 404" % st)
        check(b"NoSuchUpload" in body, "UploadPart after abort lacks NoSuchUpload: %r" % body[:200])
        check("%s/%s" % (BUCKET, key3) not in fake.objects, "aborted upload created an object")

        # ---- aws-chunked body is decoded (signatures and trailer stripped)
        key4 = "chunked.bin"
        data = payload("chunked", 100000)
        c1, c2 = data[:65536], data[65536:]
        sig = "a" * 64
        wire = (b"%x;chunk-signature=%s\r\n" % (len(c1), sig.encode()) + c1 + b"\r\n"
                + b"%x;chunk-signature=%s\r\n" % (len(c2), sig.encode()) + c2 + b"\r\n"
                + b"0;chunk-signature=%s\r\n" % sig.encode()
                + b"x-amz-checksum-crc32:AAAAAA==\r\n"
                + b"x-amz-trailer-signature:" + sig.encode() + b"\r\n\r\n")
        uid4 = cl.create(key4)
        st, hd, _ = cl.part(key4, uid4, 1, wire, {
            "Content-Encoding": "aws-chunked",
            "x-amz-decoded-content-length": str(len(data)),
            "x-amz-content-sha256": "STREAMING-AWS4-HMAC-SHA256-PAYLOAD-TRAILER",
            "x-amz-trailer": "x-amz-checksum-crc32",
        })
        check(st == 200, "aws-chunked UploadPart answered %s" % st)
        st, _, body = cl.complete(key4, uid4, [(1, hd["etag"])])
        check(st == 200, "Complete after aws-chunked part answered %s: %r" % (st, body[:200]))
        got4 = stored_bytes(fake, key4)
        check(got4 is not None, "aws-chunked object missing")
        check(len(got4) == len(data), "aws-chunked stored size %d, want decoded size %d" % (len(got4), len(data)))
        check(hashlib.sha256(got4).hexdigest() == hashlib.sha256(data).hexdigest(),
              "aws-chunked stored sha256 differs from decoded payload")
        check(b"chunk-signature" not in got4 and b"x-amz-checksum" not in got4,
              "signature or trailer bytes leaked into the stored object")
    finally:
        fake.stop()

    # ---- inflight parts are reported (fresh fake so the gauge starts at zero)
    fake2, url2 = make_fake()
    try:
        cl = Client(url2)
        key = "inflight.bin"
        uid = cl.create(key)
        sizes = [70000, 71000, 72000, 73000, 74000]
        bodies = {i + 1: payload("f%d" % i, s) for i, s in enumerate(sizes)}
        host, port = hostport(url2)
        socks = {}
        half_sent = threading.Barrier(6, timeout=20)
        release = threading.Event()
        results = {}

        def worker(n):
            try:
                b = bodies[n]
                s = socket.create_connection((host, port), timeout=20)
                socks[n] = s
                head = ("PUT /%s/%s?partNumber=%d&uploadId=%s HTTP/1.1\r\nHost: %s:%d\r\n"
                        "Authorization: %s\r\nx-amz-content-sha256: UNSIGNED-PAYLOAD\r\n"
                        "Content-Length: %d\r\n\r\n" % (BUCKET, key, n, uid, host, port, AUTH, len(b)))
                s.sendall(head.encode() + b[: len(b) // 2])
                half_sent.wait()
                release.wait(20)
                s.sendall(b[len(b) // 2:])
                buf = b""
                while b"\r\n\r\n" not in buf:
                    d = s.recv(4096)
                    if not d:
                        break
                    buf += d
                results[n] = buf.split(b"\r\n", 1)[0]
            except Exception as e:  # noqa: BLE001
                results[n] = ("error: %r" % (e,)).encode()

        ths = [threading.Thread(target=worker, args=(n,), daemon=True) for n in bodies]
        for t in ths:
            t.start()
        try:
            half_sent.wait()
        except threading.BrokenBarrierError:
            fail("five concurrent part connections could not all be opened within 20 s")
        time.sleep(0.8)  # let the server register all five bodies as open
        release.set()
        for t in ths:
            t.join(30)
            check(not t.is_alive(), "held UploadPart request never completed after release")
        for n, line in results.items():
            check(b" 200" in line, "held UploadPart %d answered %r" % (n, line))
        for s in socks.values():
            try:
                s.close()
            except Exception:  # noqa: BLE001
                pass
        stats = fake2.stats()
        check(stats.get("max_inflight_parts") == 5,
              "max_inflight_parts is %r, want 5" % (stats.get("max_inflight_parts"),))
        check(stats.get("max_part_size") == max(sizes),
              "max_part_size is %r, want %d" % (stats.get("max_part_size"), max(sizes)))
    finally:
        fake2.stop()

    print("PASS gap-fake-aws-s3-multipart")
    sys.stdout.flush()
    os._exit(0)


main()
