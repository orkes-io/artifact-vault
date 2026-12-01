# Artifact Vault

A lightweight binary artifact hosting service — "TinyURL for files".

Upload a file, get back a short URL and an API key. Anyone with both can download it. No portal, no cloud access to grant, no extra tooling required.

```
curl -F file=@orkes-conductor-5.6.3.zip https://artifacts.orkes.io/files
# → { "url": "https://artifacts.orkes.io/f/xK3mQ", "api_key": "ak_..." }

curl -H "X-Api-Key: ak_..." https://artifacts.orkes.io/f/xK3mQ -o conductor.zip
```

---

## Why this exists

Orkes publishes release artifacts (JARs, ZIPs, up to ~1 GB) to S3. Handing a release to a customer today means sharing raw S3 paths and managing AWS access per customer. Artifact Vault replaces that with a URL and an API key — the customer gets a link they can `wget`, we control expiry and revocation.

---

## How it works

```
 uploader                 Artifact Vault              AWS
    │                          │                        │
    │  POST /files (file, TTL) │                        │
    │─────────────────────────▶│                        │
    │                          │  PutObject (S3)        │
    │                          │───────────────────────▶│
    │                          │  PutParameter (SSM)    │
    │                          │───────────────────────▶│
    │◀─────────────────────────│                        │
    │  { url, api_key }        │                        │
    │                          │                        │
 customer                      │                        │
    │  GET /f/{id}             │                        │
    │  X-Api-Key: ak_...       │                        │
    │─────────────────────────▶│                        │
    │                          │  GetParameter (SSM)    │
    │                          │───────────────────────▶│
    │                          │  GetObject (S3)        │
    │                          │───────────────────────▶│
    │◀─────────────────────────│                        │
    │  streamed file bytes     │                        │
```

- **Storage:** AWS S3 — file bytes, metadata (name, TTL, download count) in object tags.
- **Keys:** AWS SSM Parameter Store — one `/{prefix}/{id}` parameter per link, value is the hashed API key.
- **Auth:** `X-Api-Key` header on downloads; `X-Admin-Key` header for admin endpoints.
- **IAM:** the service uses the IAM role of its VM or pod — no hardcoded AWS credentials.

---

## API

### Upload a file

```
POST /files
Content-Type: multipart/form-data

Fields:
  file   (required) — the file to upload
  ttl    (optional) — expiry in days, default 30, max 365
  name   (optional) — override the display filename
```

Response `201 Created`:
```json
{
  "id":      "xK3mQ",
  "url":     "https://artifacts.orkes.io/f/xK3mQ",
  "api_key": "ak_a1b2c3d4e5f6...",
  "expires": "2026-01-01T00:00:00Z",
  "size":    963117056
}
```

### Download a file

```
GET /f/{id}
X-Api-Key: ak_...          # or ?api_key=ak_... as query param
```

Returns the file bytes (streamed). Status codes:

| Code | Meaning |
|------|---------|
| 200  | OK — file bytes |
| 401  | Missing or wrong API key |
| 404  | No file with this ID |
| 410  | Link has expired or been revoked |

### List active links _(admin)_

```
GET /files
X-Admin-Key: <admin key>
```

Response:
```json
[
  {
    "id":       "xK3mQ",
    "name":     "orkes-conductor-5.6.3.zip",
    "size":     963117056,
    "uploaded": "2025-12-01T14:00:00Z",
    "expires":  "2026-01-01T00:00:00Z",
    "downloads": 3
  }
]
```

### Revoke a link _(admin)_

```
DELETE /files/{id}
X-Admin-Key: <admin key>
```

Removes the SSM key and marks the S3 object expired. Future downloads return 410.

---

## Running locally

### Prerequisites

- Rust toolchain (`rustup`)
- AWS credentials with access to an S3 bucket and SSM Parameter Store (or a local mock like LocalStack)

### Environment variables

| Variable      | Required | Description |
|---------------|----------|-------------|
| `S3_BUCKET`   | yes | S3 bucket for file storage |
| `SSM_PREFIX`  | yes | SSM parameter path prefix, e.g. `/artifact-vault/prod` |
| `ADMIN_KEY`   | yes | Admin API key |
| `AWS_REGION`  | yes | AWS region, e.g. `us-east-1` |
| `PORT`        | no  | Listen port, default `8080` |
| `BASE_URL`    | no  | Public base URL for generated links, default `http://localhost:$PORT` |

### Start

```bash
export S3_BUCKET=my-artifacts
export SSM_PREFIX=/artifact-vault/dev
export ADMIN_KEY=changeme
export AWS_REGION=us-east-1

cargo run --release
```

### With LocalStack (no AWS account needed)

```bash
# Start LocalStack
docker run -d -p 4566:4566 localstack/localstack

# Create the bucket
aws --endpoint-url=http://localhost:4566 s3 mb s3://local-artifacts

# Run against it
AWS_ENDPOINT_URL=http://localhost:4566 \
S3_BUCKET=local-artifacts \
SSM_PREFIX=/artifact-vault/local \
ADMIN_KEY=devkey \
AWS_REGION=us-east-1 \
cargo run
```

---

## Deployment

The binary is a single stateless process. It picks up IAM credentials from the instance profile (EC2) or pod service account (EKS) automatically — no credentials in environment variables on production.

Minimum IAM policy needed:

```json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Effect": "Allow",
      "Action": ["s3:PutObject", "s3:GetObject", "s3:DeleteObject", "s3:GetObjectTagging", "s3:PutObjectTagging"],
      "Resource": "arn:aws:s3:::YOUR_BUCKET/*"
    },
    {
      "Effect": "Allow",
      "Action": ["ssm:PutParameter", "ssm:GetParameter", "ssm:DeleteParameter"],
      "Resource": "arn:aws:ssm:*:*:parameter/YOUR_SSM_PREFIX/*"
    }
  ]
}
```

---

## Development

```bash
cargo test          # unit tests
cargo clippy        # lint
cargo build --release
```

---

## License

Apache 2.0 — see [LICENSE](LICENSE).
