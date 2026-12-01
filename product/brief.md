# Artifact Vault: product brief

Artifact Vault is a small, self-hosted HTTP service for handing a build artifact to someone outside the company. Orkes uploads a file and gets back a link and a per-link key. The recipient downloads with the stock `wget` or `curl` already on their host: no AWS account, no portal, no client to install. Orkes controls expiry, can revoke a link, and can see whether the download completed.

## Who it is for, and their jobs

| Segment | Who | Pain | Pays | Decides |
|---|---|---|---|---|
| **Recipient** (designed for first) | A platform or ops engineer at a customer (persona: Marco, Helios Bank). Works on a locked-down Linux host, often RHEL 7/8 with old curl, behind a TLS-inspecting proxy, and pastes commands into install runbooks. | **Highest.** They are the ones who fail: wrong filename, half a download that restarts from zero, an error saved as the artifact, the key left in shell history. They cannot fix any of it themselves. | No one directly | Their security team decides what can run on the host and which ports are open. |
| **Uploader** | Orkes release engineer or SRE (persona: Priya). Uploads from CI or a laptop and pastes the result into a customer ticket. | Medium. Today: raw S3 paths, per-customer IAM, and "the link doesn't work" tickets. | Orkes runs the service | The SRE lead |
| **Operator** | The SRE who deploys the binary, lists links and revokes them (persona: Sam). | Low, once it starts with four settings. | — | — |

**Jobs.**
1. Uploader: "Give this exact build to this customer, and only them, for a while." One command, pasteable output.
2. Uploader: "Know it got there." Did the download finish, and when?
3. Uploader: "Take it back." Revoke one link, effective on the next request.
4. Recipient: "Get the right bytes, under the right name, on a host I don't control." Stock tools, through a proxy, resume after a drop, checksum to verify.
5. Recipient: "Put it in a runbook." Exits non-zero on failure and leaves no secret in history or logs.

## The landscape

| Alternative | Who it serves | Position | Strengths | Weaknesses for this job | Pricing |
|---|---|---|---|---|---|
| S3 presigned URLs | Anyone with an AWS role | Zero-infrastructure default | Native Range/resume; no service to run | At most 7 days; when signed with role or instance credentials (which this service must use), dies when those credentials expire, often within hours. One URL cannot be revoked without killing all URLs from the same signer. The secret is in the query string, so it lands in proxy logs. wget saves `key?X-Amz-...` as the filename. No download audit without separate logging. | S3 egress only |
| IAM user per customer | Teams already living in AWS | Do it by hand | Fine-grained, CloudTrail audit | Long-lived keys given to a third party. The recipient needs the AWS CLI. Manual offboarding. This is today's pain as the request names it. | Free, but costs ops time |
| GitHub private releases | Engineering-to-engineering | Versioned releases | Familiar, checksums by convention | The recipient needs a GitHub account with repo access. Scripted download needs a token, `Accept: application/octet-stream` and a redirect. 2 GiB per asset. | Per seat |
| Cloudsmith / Artifactory / Nexus | Companies distributing to many customers repeatedly | Package platform | Per-customer entitlement tokens with expiry, limits and usage stats: the closest to this job | A platform: repositories, permission models, a UI, a vendor security review. Tokens are usually repo-scoped, not file-scoped. Overkill for "send 5.6.3 to Acme". | Paid tiers, per seat or per GB (not re-fetched) |
| transfer.sh (self-hosted) | Developers sharing a file quickly | One-command upload | Filename in the URL path, so stock tools name the file right. Delete link returned once. Max-Downloads / Max-Days. | The link is the only secret. Its issue tracker shows repeated reports of failed or truncated large downloads. No audit. | Free, open source |
| croc / magic-wormhole | Person-to-person transfer | Encrypted, synchronous | E2E encryption; croc resumes | Both ends online at once. Both install a client. Relay ports 9009–9013 are blocked on corporate hosts. Cannot be emailed. | Free |
| Google Drive / Box / WeTransfer | Everyone | Consumer file sharing | Familiar | Drive shows a virus-scan interstitial above about 100 MB that breaks wget (the reason the `gdown` tool exists). WeTransfer free links last days. Unreleased builds on consumer services are often against policy. | Free / per seat |
| SFTP drop (incl. AWS Transfer Family) | Enterprise ops | Managed drop box | Auditable, familiar | Port 22 often blocked outbound. Credentials per customer. Managed endpoints billed hourly whether used or not. | Hourly per endpoint (not re-fetched) |

**The white space.** Nobody offers all of these together without a platform, an account or a client: a per-file link that lasts 30+ days, is checked server-side and revocable one at a time; that stock wget/curl on an old host downloads under the right name, resumes and verifies; and that tells the sender whether the download completed.

## First principles

- **What is hard is the recipient's first attempt.** Moving bytes is solved. What fails is the last metre: a hostile host, old tools that hide error bodies (wget shows only the status line; `curl -f` on RHEL 7/8 cannot show bodies), proxies that drop long transfers, and a person who cannot call the sender. Every failure costs a support round-trip measured in days.
- **The URL is the interface.** With no client, the URL shape decides the filename, the ability to resume, and whether the secret ends up on disk. The filename must be the last path segment. The key belongs in a header, a `.netrc` password, or nowhere visible.
- **Server-side checking is the point.** Presigned URLs cannot give 30-day, revocable, per-file access when signed by a role. That is why a streaming proxy exists at all, so it must never buffer, and must be as resumable as S3 itself.
- **AWS primitives fix where state can live.** S3 metadata is write-once. Tags are a whole-set replace with no compare-and-set. SSM is a small, rewritable, throttled key store. So: immutable facts go in S3 metadata, mutable link state in one SSM record per link, and download events in write-once S3 records.
- **What has changed:** none of this needs a platform any more. A single static binary that runs under the instance or pod role, in Orkes's own account, needs no new vendor and no credentials to manage.

## The bet

The best product for this job, built from scratch today, is **the handoff that works on the recipient's first try and that the sender controls per recipient.** Two things no alternative does together:

1. **First-try download with stock tools on a hostile host.** The link ends in the real filename. Downloads resume with `wget -c` / `curl -C -`. Every response carries a SHA-256 the handoff text verifies. Every failure exits non-zero, with a status and reason phrase that say what happened and what to do. The key never lands in a filename or in the service's logs. The handoff text is pasted, not composed.
2. **One upload, many recipients, each with its own revocable link.** A release goes to dozens of customers. Each gets a link and key with its own expiry, note, revoke and completed-download count, all over the same stored bytes. This is Cloudsmith's entitlement idea for a single file, without the platform.

We win because we run inside Orkes's own AWS account as one binary with four settings, under the role it already has. Seats, vendor review and customer accounts are the cost of the platforms that do this; we have none of them.

## Non-goals (v1)

- User accounts, multi-tenancy, per-uploader keys, a web UI, resumable uploads.
- CDN or presigned redirects: bytes always stream through the service so the key is checked server-side.
- Download limits (max-downloads), attempt telemetry, search over the admin list, a configurable contact line, Ansible or other runbook-tool recipes.
- Key rotation; editing a link's note or TTL after creation.

## Assumptions (chosen by the team, each can be overruled)

1. **Upload requires `X-Admin-Key`.** The request's acceptance item 1 uploads with no key. On a public host that makes the domain an anonymous file host paid from Orkes egress. Acceptance item 1 is read as the same command plus the header. Known risk: one admin key does upload, list and revoke and therefore sits in CI.
2. **The canonical link is `/f/{id}/{filename}`**, and `/f/{id}` keeps working. This puts the right name and resume within reach of stock tools. `Content-Disposition` (RFC 6266/8187) is also sent.
3. **IDs are 8 characters of base58**, not the 5-character example in the request. Five base62 characters reach a 50% collision chance at about 36,000 links.
4. **Mutable link state lives in one SSM record per link**, not in S3 metadata as the request says. S3 metadata only stores immutable facts (name, size, SHA-256, upload time). Revoked and expired records stay as tombstones for 90 days, so that they answer 410 and appear in the "all" list. After that the link answers 404.
5. **A download is counted when the service sends the file's last byte** (a full 200, or a 206 ending at the last byte). It is recorded write-once. The count means "transfers completed by the server", not proof of installation.
6. **TTL accepts durations** (`60s`, `90m`, `12h`, `30d`; a bare integer means days). Minimum 60 s, maximum 365 days, default 30 days.
7. **The key is accepted three ways:** the `X-Api-Key` header (documented default), the HTTP Basic password (so `~/.netrc` works on old hosts), and `?api_key=` (for tools that cannot set headers; never generated, never logged by the service, and documented as visible to proxies and load-balancer logs). Keys are 256-bit random values, stored only as SHA-256 hashes, and shown once.
8. **Timing thresholds assume a same-region client** for end-to-end numbers. The service-owned part (last byte sent to response) is checked at any client speed.
9. **Personas** are composites (Priya, Marco at Helios Bank, Sam). The seed set in `product/sample-data.md` is generated, not observed.

## Sources

Read this round: transfer.sh README and issues (https://github.com/dutchcoders/transfer.sh), croc README (https://github.com/schollz/croc), gdown README (https://github.com/wkentaro/gdown). Cited from their documentation but not re-fetched, so the build team re-verifies them: AWS S3 presigned URLs, object metadata, tagging, multipart and quotas; SSM parameter tiers and throughput; GNU wget manual; curl manpage; GitHub releases; Cloudsmith entitlements; JFrog access tokens; OWASP query-string exposure; RFC 9110, RFC 6266. Team evidence: `product/research/users-alternatives/research.md`, `product/technical.md`, `product/bar.md`, `product/ux/`, `product/persona-walk.md` (curl 8.7.1 test: `-F 'note=a; b'` silently stores `a`).
