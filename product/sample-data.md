# Sample data: six months of Orkes artifact handoffs

The build team tests listing, expiry, revocation and counting against months of believable history, not an empty bucket. The data is in `product/ux/data/`:

- `links.json`: 806 link records.
- `downloads.csv`: 3,735 completed-download events.

The generator is `product/research/bar-journeys/gen_seed.py`. It is deterministic (fixed seed), so the same data comes out every time. The statistics below are copied from its output (`research/bar-journeys/seed-stats.txt`).

**Time anchor.** Every timestamp is anchored at `2026-12-01T00:00:00Z` (`anchor` in `links.json`). A loader shifts all times by (now − anchor), so the split between active, expired and revoked stays the same whatever day the tests run.

## The story it tells

Orkes ships a release train: conductor OSS 5.4.2 to 5.6.3, Orkes Conductor EE 3.9.4 to 4.1.1, the helm charts 0.18.3 to 0.20.0, and the CLI 1.7.0 to 1.8.1. Between 2026-06-01 and 2026-11-30, release CI and on-call SREs hand each build to 16 fictional customers, among them Helios Bank, Tandem Health, Kestrel Insurance, Ironleaf Gov Cloud and Vantor Airlines. Uploads cluster on weekdays and after release days. Most downloads happen within 48 hours of the handoff email. A few links are pulled by a customer's fleet up to 40 times.

## Shape

| Measure | Value |
|---|---|
| Links | 806 (800 generated + 6 named edge cases) |
| State on the anchor date | **315 active**, 427 expired, 64 revoked |
| Uploads per month (Jun to Nov) | 118, 104, 136, 141, 139, 168 |
| TTL mix (days: count) | 7: 65 · 14: 55 · 30: 292 · 60: 46 · 90: 175 · 180: 84 · 365: 89 |
| Size: p10, median, p90, max | 0.0 MB (helm charts and checksums), 116 MB, 686 MB, 1,024 MiB |
| Files under 1 MB | 156 |
| Bytes held by active links | 79 GB |
| Downloads | 3,735 in total; 163 links never downloaded; max 40 per link (19 links at 40) |
| Distinct file names | 108. The most repeated is `orkes-conductor-ee-4.0.2.zip`, sent 36 times to different customers |

**Artifact families and their size ranges** (mirroring real Orkes release outputs):

| Name pattern | Size | Share |
|---|---|---|
| `conductor-server-{v}.jar`, `-boot.jar` | 95–185 MB | 29% |
| `orkes-conductor-ee-{v}.zip` / `.tar.gz` | 300–720 MB | 23% |
| `orkes-conductor-ee-{v}-airgap-images.tar.gz` | 880–1,024 MB | 9% |
| `orkes-conductor-{v}.tgz`, `orkes-workers-{v}.tgz` (helm charts) | 8–64 KB | 16% |
| `orkes-cli-{v}-linux-amd64.tar.gz` and other platforms | 13–23 MB | 11% |
| `conductor-ee-{v}-sbom.spdx.json`, `-SHA256SUMS.txt`, migration `.sql.gz` | 0.5 KB–4 MB | 6.5% |
| `hotfix-SUP-{n}-conductor-server-{v}.jar` | 95–140 MB | 4% |
| `Release notes – Orkes Conductor EE {v}.pdf` (non-ASCII en dash) | 0.4–2.5 MB | 2.5% |

## Record fields (`links.json`)

`id` (8-char base58) · `name` · `size` (bytes) · `sha256` · `uploaded` · `expires` · `ttl_days` · `revoked` (time or null) · `api_key` (fake plaintext, so tests can download; **test data only**) · `api_key_sha256` (what the service would store) · `downloads` (equals that id's rows in `downloads.csv`) · `uploaded_by` · `note` (**proposed field, not in the request**, see below).

Each row of `downloads.csv` is: `id, completed_at, client_ip, user_agent, bytes`. IPs are in the RFC 5737 documentation ranges. User agents are a mix of wget 1.14 to 1.21, curl 7.29 to 8.9, python-requests, Go and a browser, matching the recipient environments in research §1. Only *completed* downloads are recorded, which matches the counting rule in technical.md §2.

The `sha256` values are fixed fakes. A loader that writes real objects should write bytes of the stated size and record their real hash, or generate content from the id so the hash is reproducible. For the 1 GiB edge case, a sparse or repeating pattern is fine.

## Named edge cases (fixed ids so the bar can refer to them)

| id | What it tests |
|---|---|
| `EdgE0byt` | 0-byte file: `Content-Length: 0`, a Range on an empty file gets `416`, and the count still increments |
| `EdgE1GiB` | Exactly 1 GiB airgap bundle, with 3 downloads: J1 memory, J3 resume |
| `EdgEquot` | Name `conductor "patched" build;v2.jar`: Content-Disposition sanitising, no header injection |
| `EdgEutf8` | Name `Orkes Conductor – notes de version 4.1.0 (été).pdf`: RFC 8187 `filename*`, and the name in the URL path |
| `EdgEexp1` | Uploaded 9 days before the anchor with a 7-day TTL, 2 downloads: J5 expired → `410`; it stays in the "all" view with its count |
| `EdgErev1` | Revoked 5 hours after upload with 0 downloads: J5 revoked → `410` |

## What building this data showed

1. **The admin list cannot tell links apart without a note.** `orkes-conductor-ee-4.0.2.zip` was sent 36 times, and `conductor-server-5.5.x.jar` more than 30 times each. In the requested listing (`id, name, size, uploaded, expires, downloads`), those rows are identical apart from a random id and a timestamp. So Sam cannot answer "did Helios Bank download 5.6.3?" (research job 2) or "which link do I revoke for the customer who churned?" (job 3). That is the admin view's whole purpose. **Proposal:** an optional free-text `note` field at upload (for example `Helios Bank – SUP-4412`), at most 200 characters, stored with the immutable metadata and shown in the list. This is a recommendation, not a requirement of the bar. It costs about one field in the upload form, the record and the list.
2. **Expired links outnumber active ones** (427 against 315) even with mostly 30 to 90-day TTLs. If the default list showed everything, it would be mostly dead rows. This supports "active only by default, all on request" (technical.md §3).
3. **About 19% of files are under 1 MB** (helm charts and checksum files). The small-file upload path (single PUT, ≤ 1 s) gets as much use as the 1 GB path and needs its own threshold, which is in the bar (J1).
4. **At this volume, SSM holds 657 records**: 315 active plus 342 tombstones of links expired or revoked in the last 90 days, counted from the seed. That is 6.6% of the 10,000 standard-parameter cap (technical.md §2). It stays well within the cap even at this busy rate (about 135 uploads a month, more than 4 times technical.md's estimate).
