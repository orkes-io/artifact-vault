# Research: who hands off artifacts, how they do it today, and what the best alternatives get right

Charter `users-alternatives`, round 1. Lens: research.

**How the evidence was gathered.** The network policy for this run allowed only `github.com`. The transfer.sh README and its issue list, the croc README and the gdown README were fetched and read this round (marked **[read]**). Requests to AWS docs, GNU wget, curl.se, docs.github.com, RFC Editor, OWASP, Cloudsmith, JFrog and WeTransfer were denied by the sandbox (see `permissions` in the report). Claims from those sources come from their published documentation as the team knew it before this round and are marked **[doc, not re-fetched]**. A skeptic should re-check those numbers before they go into the bar; none of the conclusions depends on the exact value of one quota.

---

## 1. Who it is for

| Segment | Who | Feels the pain | Pays | Decides |
|---|---|---|---|---|
| **U1 Uploader** | Orkes SRE or release engineer: a laptop, or a CI job at release time | Medium. Today they write an S3 path, set up IAM per customer and answer "the link doesn't work" tickets | Orkes (runs the service) | The SRE lead, who picks the tool |
| **U2 Recipient** | Customer platform or ops engineer on a locked-down Linux host behind a corporate proxy, often pasting a command into an install runbook | **Most.** They are the ones who fail: wrong filename, expired link, half a download, the key in proxy logs | Nobody directly | Their security team says what may run on the host (outbound ports, TLS inspection, no AWS CLI) |
| **U3 Account owner** | Orkes CSM or solutions engineer who sends the link in an email or ticket | Low, but they get the "it didn't work" reply | — | — |

The recipient is the user to design for. They have the least context, the most hostile environment and no way to fix things themselves. The uploader can be taught. The recipient cannot.

## 2. The jobs

1. **U1: "Give this exact build to this customer, and only them, for a while."** One command, from CI or a laptop, gives back something pasteable.
2. **U1: "Know it got there."** Did they download it, when, and did it finish? This is the first question in a support ticket.
3. **U1: "Take it back."** A wrong build was sent or a customer churned: revoke in one step, effective immediately.
4. **U2: "Get the right bytes, under the right name, on a host I don't fully control."** It must work with stock `wget` or `curl`, through a proxy, with a resume after a drop, and be checkable against a checksum.
5. **U2: "Put it in a runbook."** The command must be scriptable, fail loudly (non-zero exit), and not leave a secret in shell history or a CI log.

## 3. How they do it today, and what each alternative gets right and wrong

### 3.1 S3 presigned URLs (the obvious default)
- **Right:** no service to run. Range requests and resume work, because S3 serves them natively.
- **Wrong, expiry:** a SigV4 presigned URL lasts **at most 7 days** (`X-Amz-Expires` ≤ 604800). If it is signed with temporary credentials (the instance-profile or pod-role credentials this service is required to use), it **dies when those credentials expire**, often within hours [doc, not re-fetched: AWS S3 "Sharing objects with presigned URLs"]. A 30-day handoff with role credentials is impossible. This is the decisive reason a proxy service is needed at all.
- **Wrong, revocation:** one URL cannot be revoked; the only option is to revoke the signer's credentials or policy, which kills every URL they signed [same source].
- **Wrong, secrecy:** the signature is in the query string, so it lands in proxy logs, browser history and shell history [doc, not re-fetched: OWASP "Information exposure through query strings in URL"].
- **Wrong, filename:** `wget <presigned url>` saves a file named after the key plus the whole query string unless `--content-disposition` or `-O` is given [doc, not re-fetched: GNU wget manual, `--content-disposition` is off by default and described as experimental].
- **Wrong, audit:** there is no download count without S3 server access logs or CloudTrail data events, set up separately.

### 3.2 IAM users per customer (doing it by hand)
- **Right:** fine-grained, auditable in CloudTrail.
- **Wrong:** long-lived access keys handed to a third party is the pattern AWS tells people to avoid; the recipient needs the AWS CLI installed and configured; there is a hard quota of IAM users per account; every offboarding is a manual cleanup [doc, not re-fetched: AWS IAM best practices and IAM quotas]. This is the pain the request names ("managing AWS access").

### 3.3 GitHub Releases on a private repo
- **Right:** versioned, checksummed by convention, familiar to engineers.
- **Wrong:** the recipient needs a GitHub account with access to the private repo, which means making customers collaborators. Downloading an asset by script needs a token **and** `Accept: application/octet-stream` **and** following a redirect to a signed URL; each asset is capped at 2 GiB [doc, not re-fetched: GitHub REST "Release assets" and "About releases"]. Too much setup for a one-off customer handoff.

### 3.4 Artifactory, Nexus, Cloudsmith, Packagecloud
- **Right:** this is the best of the field for repeat distribution. Cloudsmith **entitlement tokens** are almost exactly this product: a read-only token per customer, with expiry, download limits and usage stats per token [doc, not re-fetched: Cloudsmith "Entitlement tokens"]. Artifactory access tokens have expiry and revocation [doc, not re-fetched: JFrog "Access tokens"].
- **Wrong for this job:** it is a platform, priced per seat or per GB of egress, with repositories, permission targets and a web UI to learn. The token is usually scoped to a whole repository, not one file. It is overkill for "send release 5.6.3 to Acme".
- **Lesson to take:** per-recipient token, expiry, a download limit and a **usage view**. Those four are what paying customers buy.

### 3.5 transfer.sh and its forks [read]
- **Right:** `curl --upload-file ./x.zip https://host/x.zip` is a one-command upload that returns a URL. The upload can carry `Max-Days` and `Max-Downloads` headers. The response includes an **`X-Url-Delete`** header, a separate delete link the uploader keeps (https://github.com/dutchcoders/transfer.sh, README). The filename is **in the URL path**, so `wget` and `curl -O` save the right name with no flags.
- **Wrong:** the link is the only secret, so anyone who sees it can download. The public instance has had long outages, and its issue tracker has a run of reports about failed and truncated large downloads (https://github.com/dutchcoders/transfer.sh/issues). It is something to self-host, not to rely on.
- **Lesson to take:** a filename in the path; the delete capability is returned once at upload; a download cap.

### 3.6 croc and magic-wormhole [read: croc]
- **Right:** end-to-end encrypted with a short code phrase (PAKE), and croc can **resume** interrupted transfers (https://github.com/schollz/croc, README).
- **Wrong for this job:** both ends must be online **at the same time**, and both must install a client. croc goes through a relay on TCP ports 9009–9013 (same README), which a locked-down corporate host will not reach. The handoff is not asynchronous, and you cannot email it.

### 3.7 Google Drive, Box, WeTransfer
- **Right:** everyone knows how to use them.
- **Wrong:** a Drive file over about 100 MB shows a "can't scan for viruses" page that breaks `wget`. The popular tool `gdown` exists to work around this and the "too many users have viewed or downloaded" quota (https://github.com/wkentaro/gdown, README) [read]. WeTransfer free links expire after a few days and are bearer links [doc, not re-fetched: WeTransfer help]. Box and Drive links need a browser or OAuth for anything private. Uploading an unreleased build to a consumer service is often against policy.

### 3.8 SFTP drop
- **Right:** auditable, familiar to enterprise ops.
- **Wrong:** outbound port 22 is commonly blocked; it needs keys or passwords per customer. A managed endpoint (AWS Transfer Family) is billed per hour, per protocol enabled, whether it is used or not [doc, not re-fetched: AWS Transfer Family pricing]. It is slow to set up for a single release.

### Summary table

| | Async | Works with stock wget/curl | Right filename by default | Per-file revoke | Expiry > 7 days | Resume | Download audit | Key out of URL |
|---|---|---|---|---|---|---|---|---|
| S3 presigned | ✓ | ✓ | ✗ | ✗ | ✗ | ✓ | ✗ | ✗ |
| IAM users | ✓ | ✗ (AWS CLI) | ✓ | ~ | ✓ | ✓ | ✓ | ✓ |
| GitHub private release | ✓ | ~ (token + headers) | ~ | ✓ | ✓ | ✓ | ~ | ✓ |
| Cloudsmith / Artifactory | ✓ | ✓ | ✓ | ✓ (token) | ✓ | ✓ | ✓ | ✓ |
| transfer.sh | ✓ | ✓ | ✓ | ✓ | ✓ | ~ | ✗ | ✗ (link is bearer) |
| croc / wormhole | ✗ | ✗ | ✓ | n/a | n/a | ✓ (croc) | ✗ | ✓ |
| Drive / WeTransfer | ✓ | ✗ (>100 MB) | ~ | ✓ | ✗ | ~ | ~ | ✗ |
| **Artifact Vault (as requested)** | ✓ | ✓ | **✗ (see P1)** | ✓ | ✓ | **✗ (not asked)** | ~ (a count) | ✓ (header) / ✗ (query) |

## 4. The pains, ranked by evidence

1. **Large downloads that cannot resume.** A 1 GB pull over a corporate proxy or VPN that drops at 900 MB restarts from zero. Every surviving alternative that handles big files supports resume (S3 natively; croc explicitly), and transfer.sh's issue tracker is full of failed large downloads [read]. The request does not mention `Range`.
2. **Wrong filename on disk.** With the requested URL shape `/f/xK3mQ`, plain `wget` saves a file named `xK3mQ`. With the `?api_key=` form it saves `xK3mQ?api_key=ak_…`, which is a broken name and **writes the secret into the filesystem** (GNU wget: Content-Disposition is ignored unless `--content-disposition`) [doc, not re-fetched]. `curl -OJ` relies on Content-Disposition, and curl refuses to combine `-J` with resume (`-C -`) [doc, not re-fetched: curl manpage]. So the only shape that gets both a correct name and resume with stock tools is **the filename as the last path segment**, as transfer.sh does.
3. **Errors that look like success.** `curl -o out.zip` without `--fail` writes a 401 or 410 error body into `out.zip` and exits 0 [doc, not re-fetched: curl manpage, `--fail` / `--fail-with-body`]. Acceptance item 2 in the request uses exactly that command. A runbook then unzips an error message. `wget` prints only `ERROR 410: Gone.` and drops the body unless `--content-on-error` is given [doc, not re-fetched]. The error *body* is only seen by a person running curl interactively. The status code and a short plain-text sentence must carry the meaning.
4. **The secret leaks.** A key in the query string ends up in proxy access logs (corporate proxies that inspect TLS log full URLs), CI logs and shell history [doc, not re-fetched: OWASP]. A key in `-H "X-Api-Key: …"` still lands in shell history. The tools already have a secret-from-file path: both wget and curl read `~/.netrc` for HTTP Basic credentials, and curl reads headers from a file with `-H @file` [doc, not re-fetched: wget manual, curl manpage].
5. **Did they get it?** Presigned URLs, Drive and transfer.sh give the uploader no reliable answer. Cloudsmith sells usage-per-token as a feature [doc, not re-fetched]. A bare counter does not tell a CSM *when* or whether the download *finished*.
6. **Can't revoke one link.** Presigned URLs cannot do it; the request's `DELETE /files/{id}` does. This is solved by the request as written.
7. **Short expiry.** Seven days at most for presigned URLs, or hours with role credentials [doc, not re-fetched]. Solved by the request (30-day default, 365 maximum).

## 5. Where the request's choices meet AWS reality

These are product risks, not implementation advice. Each changes what the user sees.

- **R1. A download count in S3 metadata cannot be updated in place.** S3 user-defined metadata is fixed at write time; changing it means copying the object onto itself [doc, not re-fetched: S3 "Working with object metadata"]. That is a 1 GB server-side copy per download. The README moves this to object **tags**. Tags can be replaced in place, but only as a whole set (at most 10 tags per object, 256-character values) with no compare-and-set [doc, not re-fetched: S3 "Categorizing your storage using tags"]. Two concurrent downloads lose a count. The request (metadata) and the README (tags) also disagree with each other. **Recommendation:** treat immutable facts (name, size, SHA-256, expiry) as metadata written once at upload. Record each *completed* download as its own small, write-once record in the bucket under a per-file prefix: no race, no copy, and it gives an audit trail (pain 5) for free. The count is the number of records.
- **R2. SSM Parameter Store has quotas the uploader will hit silently.** The standard tier has a per-account, per-region cap on parameter count (10,000). The advanced tier raises it and costs per parameter per month. The default `GetParameter` throughput is a few tens of TPS shared across the account, and higher throughput is billed per call [doc, not re-fetched: SSM "Parameter tiers", "Parameter Store throughput", service quotas]. Each download does at least one SSM read, and the account is shared with whatever else Orkes keeps there. Listing all links via `GetParametersByPath` pages in small batches. **Recommendation:** revoked and expired keys must be *deleted* so they do not consume the cap. The admin list should come from the bucket, not SSM. The service must turn SSM throttling into a clear 503 with `Retry-After`, never into a 401 that tells a customer their key is wrong.
- **R3. "Under 2 s for a 100 MB upload" is measuring the server-to-S3 leg.** Over `localhost` the client leg is free, so the time is how fast the service can push 100 MB into S3 (≥ 50 MB/s sustained). That is only plausible if the service streams the upload straight into a parallel multipart upload while it is still receiving, on a host in the bucket's region. From a developer laptop to real S3 over home broadband it cannot hold (100 MB at 100 Mbit/s is about 8 s). The bar should say where the service runs. If it doesn't, the threshold is a coin flip.
- **R4. The deployment edge will refuse large uploads by default.** The Kubernetes NGINX ingress caps request bodies at 1 MB unless `proxy-body-size` is raised, and an AWS ALB closes connections idle for 60 s by default [doc, not re-fetched: ingress-nginx annotations, ELB attributes]. The first 1 GB upload behind a default ingress fails with 413, and it looks like the product's fault. The README and deployment notes must say so, and the error the uploader sees should name the cause.
- **R5. 404 vs 410 after revocation.** If revocation deletes the SSM parameter, the service must still know the ID once existed (the S3 object or a tombstone is there) to answer 410, not 404. The request requires 410 (acceptance item 5).

## 6. What the recipient needs to succeed on the first try

Ordered by how often each one fails today (section 4):
1. **Resume:** `Range` / `206` / `Accept-Ranges: bytes` / `If-Range`, so `wget -c` and `curl -C -` work.
2. **The right filename with no flags:** the canonical URL ends in the filename (`/f/xK3mQ/orkes-conductor-5.6.3.zip`, with `/f/xK3mQ` still working), *plus* `Content-Disposition`.
3. **A checksum to verify:** a SHA-256 computed while the upload streams in, returned in the upload response, sent as a response header on download, and included in the handoff text.
4. **A command that fails loudly:** the handoff text uses `curl -fL` / `--fail-with-body` and `wget` (which exits non-zero on 4xx anyway).
5. **An error that says who to ask:** `text/plain`, one sentence. "This link was revoked by its sender; ask your Orkes contact for a new one." "This link expired on 2027-01-01; …". "The API key does not match this link; check you copied all of it." No stack traces, no JSON a person has to parse.
6. **A key that is not in the URL by default:** the header form is the documented one, the query form stays for tools that cannot set headers but is never logged. **Accept the key as the password of HTTP Basic auth too**, so `~/.netrc`, `wget --ask-password` and `curl -u` keep it out of history and argv.

## 7. What the uploader needs

1. **One command** (`curl -F file=@x.zip …`) that returns everything at once.
2. **A pasteable handoff block** in the response: URL, key, size, SHA-256, expiry, and the exact `wget` and `curl` lines, ready for an email or ticket. Stated once, because the key is shown only once.
3. **Did it arrive?** In the admin list per link: completed downloads, the last download time, and the downloader's IP and user agent from the records in R1.
4. **One-step revoke** that takes effect on the next request (`DELETE /files/{id}`, already requested).
5. **Optional cap on downloads** (transfer.sh's `Max-Downloads`, Cloudsmith's limits). The evidence is weaker than for the items above, so this is a candidate, not a must.

## 8. Thesis: why this beats presigned URLs and Artifactory for this job

Presigned URLs fail the handoff on the three things the job needs most. They cannot last 30 days when signed by the role the service must run as. One link cannot be revoked. The secret travels in the URL. Artifactory and Cloudsmith solve all three, but they are platforms: per-seat or per-GB pricing, repositories, permission models and a UI, all for what is one file sent to one customer. Artifact Vault's place is **the smallest thing with per-file, revocable, long-lived, server-checked access that works with stock wget.** It wins only if the recipient's first attempt succeeds. That makes **resume, a correct filename, checksum and plain errors part of the floor, not polish.** Without them, it is a presigned URL with more moving parts.

## 9. Candidate decisions

**Say yes (evidence says the core job needs them; none was in the request):**

| # | Decision | Evidence | Cost |
|---|---|---|---|
| Y1 | Range/resume on download (`206`, `Accept-Ranges`, `If-Range`) | pain 1; S3 and croc do it | small (S3 GetObject takes a Range) |
| Y2 | Filename as the last path segment in the returned URL, plus `Content-Disposition` | pain 2; transfer.sh does it; wget and curl defaults | small |
| Y3 | SHA-256 computed while streaming the upload; in the response and a download header | pain/need 3 | small |
| Y4 | Handoff block in the upload response (`wget`/`curl -fL` lines, sha256 check line, expiry) | jobs 1 and 5; pain 3 | small |
| Y5 | Plain-text, one-sentence error bodies that say what happened and whom to ask; distinct 401 / 404 / 410 / 503 | pain 3; R2; R5 | small |
| Y6 | Accept the key via HTTP Basic auth as well as `X-Api-Key`; never log the query string | pain 4 | small |
| Y7 | Per-download, write-once records in the bucket → download count, last downloaded, and an audit list; count only completed downloads | pain 5; R1 | medium |
| Y8 | Keys stored as hashes; plaintext shown once | standard practice; the brief already assumes it | small |
| Y9 | SSM throttling → 503 with `Retry-After`, never 401 | R2 | small |

**Candidate, weaker evidence:** a per-link `max_downloads` (transfer.sh, Cloudsmith); a request ID in every error body, for support tickets.

**Say no (v1):**
- **Presigned-URL redirects** for speed: they put the secret back in the URL and break server-side checks (the request already excludes this).
- **Resumable *uploads*:** uploaders are on CI or office links; the request excludes it and no evidence pushes back.
- **End-to-end encryption, or client-side tools (croc-style):** the recipient cannot install clients.
- **Per-customer accounts, or many keys per file:** it becomes Cloudsmith; one key per file is the product.
- **Virus scanning, previews, a web UI.**
- **Email delivery of links:** the handoff block covers it without an SMTP dependency.

## 10. Sources

Read this round:
1. transfer.sh README — https://github.com/dutchcoders/transfer.sh (Max-Days, Max-Downloads, X-Url-Delete, filename in path)
2. transfer.sh issues — https://github.com/dutchcoders/transfer.sh/issues (failed and truncated large downloads; the public instance's availability)
3. croc README — https://github.com/schollz/croc (PAKE code phrase, resume, relay ports 9009–9013, both parties online)
4. gdown README — https://github.com/wkentaro/gdown (the Drive large-file virus-scan page and quota workarounds)

Cited from documentation, not re-fetched (the network policy denied these hosts):

5. AWS S3, presigned URLs — https://docs.aws.amazon.com/AmazonS3/latest/userguide/using-presigned-url.html
6. AWS S3, object metadata — https://docs.aws.amazon.com/AmazonS3/latest/userguide/UsingMetadata.html
7. AWS S3, object tagging — https://docs.aws.amazon.com/AmazonS3/latest/userguide/object-tagging.html
8. AWS S3, multipart upload — https://docs.aws.amazon.com/AmazonS3/latest/userguide/mpuoverview.html
9. AWS SSM, parameter tiers — https://docs.aws.amazon.com/systems-manager/latest/userguide/parameter-store-advanced-parameters.html
10. AWS SSM, throughput — https://docs.aws.amazon.com/systems-manager/latest/userguide/parameter-store-throughput.html
11. AWS SSM endpoints and quotas — https://docs.aws.amazon.com/general/latest/gr/ssm.html
12. GNU wget manual (`--content-disposition`, `-c`, `.netrc`, `--content-on-error`) — https://www.gnu.org/software/wget/manual/wget.html
13. curl manpage (`-J`, `-C -`, `--fail`, `--fail-with-body`, `-H @file`, `--netrc`) — https://curl.se/docs/manpage.html
14. GitHub REST, release assets — https://docs.github.com/en/rest/releases/assets
15. GitHub, about releases (2 GiB per asset) — https://docs.github.com/en/repositories/releasing-projects-on-github/about-releases
16. Cloudsmith, entitlement tokens — https://help.cloudsmith.io/docs/entitlements
17. JFrog, access tokens — https://jfrog.com/help/r/jfrog-platform-administration-documentation/access-tokens
18. OWASP, information exposure through query strings — https://owasp.org/www-community/vulnerabilities/Information_exposure_through_query_strings_in_url
19. RFC 9110 (Range, 206, 410) — https://www.rfc-editor.org/rfc/rfc9110
20. RFC 6266 (Content-Disposition) — https://www.rfc-editor.org/rfc/rfc6266
21. WeTransfer help, transfer availability — https://help.wetransfer.com/hc/en-us/articles/202702936
