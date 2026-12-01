"""Generate the Artifact Vault seed set (deterministic).

Writes product/ux/data/links.json and product/ux/data/downloads.csv.
All timestamps are anchored at ANCHOR; a loader shifts them by (now - ANCHOR).
Usage: python3 -I gen_seed.py <out_dir>
"""
import csv, hashlib, json, random, sys
from datetime import datetime, timedelta, timezone

random.seed(20261201)
ANCHOR = datetime(2026, 12, 1, tzinfo=timezone.utc)
START = ANCHOR - timedelta(days=183)
B58 = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz"
MB = 1024 * 1024

CUSTOMERS = ["Helios Bank", "Tandem Health", "Kestrel Insurance", "Bluepeak Retail",
             "Meridian Telecom", "Quarry Labs", "Larkspur Freight", "Northgate Energy",
             "Corvid Payments", "Saltmarsh Media", "Ironleaf Gov Cloud", "Pinecrest Pharma",
             "Arbor Mutual", "Vantor Airlines", "Copperline Mobility", "Ostrava Systems"]
ENGINEERS = ["release-ci", "release-ci", "release-ci", "sre-oncall", "sre-oncall", "solutions"]

# Release trains over Jun-Nov 2026: (version, first day offset from START)
OSS = [("5.4.2", 0), ("5.4.3", 21), ("5.5.0", 48), ("5.5.1", 70), ("5.5.2", 96),
       ("5.6.0", 120), ("5.6.1", 141), ("5.6.2", 160), ("5.6.3", 174)]
EE = [("3.9.4", 0), ("4.0.0", 40), ("4.0.1", 66), ("4.0.2", 101), ("4.1.0", 150), ("4.1.1", 178)]
HELM = [("0.18.3", 0), ("0.19.0", 45), ("0.19.2", 98), ("0.20.0", 152)]
CLI = [("1.7.0", 0), ("1.8.0", 90), ("1.8.1", 163)]


def artifacts(day):
    """Artifacts that could be handed off on a given day (latest release at that time)."""
    def cur(train):
        return [v for v, d in train if d <= day][-1]
    o, e, h, c = cur(OSS), cur(EE), cur(HELM), cur(CLI)
    return [
        (f"conductor-server-{o}.jar", (95, 140), 22),
        (f"conductor-server-{o}-boot.jar", (150, 185), 6),
        (f"orkes-conductor-ee-{e}.zip", (310, 720), 18),
        (f"orkes-conductor-ee-{e}-airgap-images.tar.gz", (880, 1024), 9),
        (f"orkes-conductor-ee-{e}.tar.gz", (300, 690), 5),
        (f"orkes-conductor-{h}.tgz", (0.012, 0.064), 12),
        (f"orkes-workers-{h}.tgz", (0.008, 0.03), 4),
        (f"orkes-cli-{c}-linux-amd64.tar.gz", (14, 22), 5),
        (f"orkes-cli-{c}-linux-arm64.tar.gz", (13, 21), 2),
        (f"orkes-cli-{c}-windows-amd64.zip", (15, 23), 2),
        (f"conductor-ee-{e}-sbom.spdx.json", (1.2, 3.4), 4),
        (f"conductor-ee-{e}-SHA256SUMS.txt", (0.0005, 0.002), 3),
        (f"hotfix-SUP-{random.randint(3100, 4890)}-conductor-server-{o}.jar", (95, 140), 4),
        (f"orkes-conductor-ee-{e}-postgres-migration.sql.gz", (0.2, 4), 2),
        (f"Release notes – Orkes Conductor EE {e}.pdf", (0.4, 2.5), 2),
    ]


def new_id(seen):
    while True:
        i = "".join(random.choice(B58) for _ in range(8))
        if i not in seen:
            seen.add(i)
            return i


def iso(t):
    return t.strftime("%Y-%m-%dT%H:%M:%SZ")


UAS = ["Wget/1.21.4", "Wget/1.21.1", "Wget/1.14 (linux-gnu)", "curl/8.5.0", "curl/7.76.1",
       "curl/7.29.0", "curl/8.9.1", "python-requests/2.31.0", "Go-http-client/1.1",
       "Mozilla/5.0 (Windows NT 10.0; Win64; x64)"]
TTLS = [(7, 8), (14, 6), (30, 34), (60, 6), (90, 22), (180, 12), (365, 12)]


def main(out):
    seen, links, events = set(), [], []
    n = 800
    for k in range(n):
        # uploads cluster after release days and on weekdays
        day = min(182, int(random.betavariate(1.0, 0.9) * 183))
        up = START + timedelta(days=day, hours=random.choice([3, 8, 9, 10, 11, 14, 15, 16, 17, 22]),
                               minutes=random.randint(0, 59), seconds=random.randint(0, 59))
        if up.weekday() >= 5 and random.random() < 0.7:
            up -= timedelta(days=up.weekday() - 4)
        cands = artifacts(day)
        name, (lo, hi), _ = random.choices(cands, weights=[c[2] for c in cands])[0]
        size = int(random.uniform(lo, hi) * MB)
        ttl = random.choices([t for t, _ in TTLS], weights=[w for _, w in TTLS])[0]
        exp = up + timedelta(days=ttl)
        cust = random.choice(CUSTOMERS)
        key = "ak_" + hashlib.sha256(f"seed-key-{k}".encode()).hexdigest()[:43]
        sha = hashlib.sha256(f"seed-bytes-{k}-{name}-{size}".encode()).hexdigest()
        rec = {"id": new_id(seen), "name": name, "size": size, "sha256": sha,
               "uploaded": iso(up), "expires": iso(exp), "ttl_days": ttl,
               "revoked": None, "api_key": key,
               "api_key_sha256": hashlib.sha256(key.encode()).hexdigest(),
               "note": f"{cust} – {random.choice(['SUP', 'CS', 'REL'])}-{random.randint(1000, 4999)}",
               "uploaded_by": random.choice(ENGINEERS)}
        # revocations: ~8%, a few hours to weeks after upload
        if random.random() < 0.08:
            rv = up + timedelta(hours=random.choice([1, 3, 20, 48, 200, 400]))
            if rv < min(exp, ANCHOR):
                rec["revoked"] = iso(rv)
        # downloads: 20% never; long tail to 40; airgap bundles pulled less, helm charts more
        end = min(exp, ANCHOR, datetime.fromisoformat(rec["revoked"].replace("Z", "+00:00")) if rec["revoked"] else ANCHOR)
        if random.random() < 0.2 or end <= up:
            cnt = 0
        else:
            cnt = min(40, int(random.paretovariate(1.3)) + random.randint(0, 3))
            if name.endswith(".tgz"):
                cnt = min(40, cnt * 3)
            if random.random() < 0.02:
                cnt = 40
        span = (end - up).total_seconds()
        ip = f"203.0.113.{random.randint(2, 250)}" if random.random() < 0.5 else f"198.51.100.{random.randint(2, 250)}"
        for _ in range(cnt):
            # most pulls in the first 48 h after the handoff email
            off = min(span - 1, random.expovariate(1 / (36 * 3600))) if span > 1 else 0
            t = up + timedelta(seconds=max(60, off))
            if t >= end:
                t = up + timedelta(seconds=random.uniform(60, max(61, span - 1)))
            if random.random() < 0.15:
                ip = f"192.0.2.{random.randint(2, 250)}"
            events.append([rec["id"], iso(t), ip, random.choice(UAS[:7] if random.random() < 0.9 else UAS), size])
        rec["downloads"] = cnt
        links.append(rec)

    # hand-made edge cases (ids fixed so checks can name them)
    edge = [
        ("EdgE0byt", "empty-placeholder.txt", 0, 30, None, 0),
        ("EdgE1GiB", "orkes-conductor-ee-4.1.0-airgap-images.tar.gz", 1024 * MB, 90, None, 3),
        ("EdgEquot", 'conductor "patched" build;v2.jar', 120 * MB, 30, None, 1),
        ("EdgEutf8", "Orkes Conductor – notes de version 4.1.0 (été).pdf", 2 * MB, 30, None, 0),
        ("EdgEexp1", "conductor-server-5.6.2.jar", 118 * MB, 7, None, 2),
        ("EdgErev1", "orkes-conductor-ee-4.1.0.zip", 612 * MB, 30, "rev", 0),
    ]
    for i, (eid, name, size, ttl, rev, cnt) in enumerate(edge):
        up = ANCHOR - timedelta(days=(9 if eid == "EdgEexp1" else 2), hours=i)
        key = "ak_" + hashlib.sha256(f"edge-key-{eid}".encode()).hexdigest()[:43]
        rec = {"id": eid, "name": name, "size": size,
               "sha256": hashlib.sha256(b"").hexdigest() if size == 0 else hashlib.sha256(eid.encode()).hexdigest(),
               "uploaded": iso(up), "expires": iso(up + timedelta(days=ttl)), "ttl_days": ttl,
               "revoked": iso(up + timedelta(hours=5)) if rev else None, "api_key": key,
               "api_key_sha256": hashlib.sha256(key.encode()).hexdigest(),
               "note": "edge case", "uploaded_by": "sre-oncall", "downloads": cnt}
        for j in range(cnt):
            events.append([eid, iso(up + timedelta(hours=1 + j)), "203.0.113.7", "Wget/1.21.4", size])
        links.append(rec)

    links.sort(key=lambda r: r["uploaded"])
    events.sort(key=lambda e: e[1])
    with open(f"{out}/links.json", "w") as f:
        json.dump({"anchor": iso(ANCHOR), "links": links}, f, indent=1, ensure_ascii=False)
    with open(f"{out}/downloads.csv", "w", newline="") as f:
        w = csv.writer(f)
        w.writerow(["id", "completed_at", "client_ip", "user_agent", "bytes"])
        w.writerows(events)

    # stats for the doc
    def state(r):
        if r["revoked"]:
            return "revoked"
        return "expired" if r["expires"] <= iso(ANCHOR) else "active"
    from collections import Counter
    st = Counter(state(r) for r in links)
    sizes = sorted(r["size"] for r in links)
    dl = [r["downloads"] for r in links]
    print("links", len(links), dict(st))
    print("downloads total", sum(dl), "zero", dl.count(0), "max", max(dl), "eq40", dl.count(40))
    print("ttl", Counter(r["ttl_days"] for r in links))
    print("size p10/p50/p90/max MB", [round(sizes[int(len(sizes) * q)] / MB, 1) for q in (0.1, 0.5, 0.9)], round(sizes[-1] / MB, 1))
    print("bytes stored active GB", round(sum(r["size"] for r in links if state(r) == "active") / 1024 ** 3, 1))
    print("by month", Counter(r["uploaded"][:7] for r in links))
    print("distinct names", len({r["name"] for r in links}), "most repeated", Counter(r["name"] for r in links).most_common(3))
    print("over 1GiB", sum(1 for s in sizes if s > 1024 * MB), "under 1MB", sum(1 for s in sizes if s < MB))


if __name__ == "__main__":
    main(sys.argv[1])
