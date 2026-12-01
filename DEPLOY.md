# Artifact Vault — AWS Deployment Guide

This guide covers deploying Artifact Vault into Orkes's AWS prod account alongside the existing artifact S3 bucket.

## How it works in production

```
CI builds JAR/ZIP
      │
      ▼
POST /files  ──▶  artifact-vault  ──▶  S3 (existing orkes-artifacts bucket)
      │                │                        │
      │           SSM Parameter Store       objects/
      │           /artifact-vault/prod/      facts/
      │           links/{id}  ←  key hash    downloads/
      │
      ▼
{ url, api_key, handoff_text }
      │
      ▼
Orkes pastes handoff_text into customer ticket
      │
      ▼
Customer runs:  curl -H "X-Api-Key: ak_..." https://vault.orkes.io/f/{id}/file.tar.gz
```

---

## Prerequisites

- Existing S3 bucket (e.g. `orkes-artifacts`) in the prod account
- An EC2 instance, ECS Fargate task, or Kubernetes pod with an **IAM role** (no long-lived keys)
- A domain/subdomain to point at the service (e.g. `vault.orkes.io`)

---

## Step 1 — IAM policy

Attach this policy to the instance/task/pod role. Scope the resources to your actual bucket and SSM prefix.

```json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Sid": "S3Artifacts",
      "Effect": "Allow",
      "Action": [
        "s3:PutObject",
        "s3:GetObject",
        "s3:AbortMultipartUpload",
        "s3:CreateMultipartUpload",
        "s3:UploadPart",
        "s3:CompleteMultipartUpload",
        "s3:HeadBucket"
      ],
      "Resource": [
        "arn:aws:s3:::orkes-artifacts",
        "arn:aws:s3:::orkes-artifacts/*"
      ]
    },
    {
      "Sid": "SSMLinks",
      "Effect": "Allow",
      "Action": [
        "ssm:PutParameter",
        "ssm:GetParameter",
        "ssm:GetParametersByPath"
      ],
      "Resource": "arn:aws:ssm:us-east-1:YOUR_ACCOUNT_ID:parameter/artifact-vault/prod/*"
    }
  ]
}
```

> **Note:** Replace `orkes-artifacts`, `us-east-1`, and `YOUR_ACCOUNT_ID` with real values.
> The service uses the instance/pod role automatically — no `AWS_ACCESS_KEY_ID` needed in production.

---

## Step 2 — Generate ADMIN_KEY

This is the one long-lived secret Orkes owns. Store it in AWS Secrets Manager or SSM SecureString, and inject it as an environment variable at deploy time.

```bash
openssl rand -hex 24
# → e.g. a3f8c2d1b4e7f9a0c3d2e5f8b1a4c7d0e3f6a9b2c5d8e1f4
```

Do **not** commit this to git or put it in a Dockerfile.

---

## Step 3 — Build the binary

Build on an Amazon Linux 2 host or use cross-compilation for `x86_64-unknown-linux-musl` (fully static, no glibc dependency):

```bash
# On macOS, cross-compile to Linux musl (static binary)
brew install filosottile/musl-cross/musl-cross
rustup target add x86_64-unknown-linux-musl

cd /path/to/artifact-vault
cargo build --release --target x86_64-unknown-linux-musl

# Binary is at:
ls -lh target/x86_64-unknown-linux-musl/release/artifact-vault
# ~8–12 MB, no runtime dependencies
```

Or build directly on an Amazon Linux 2 EC2:

```bash
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
cargo build --release
```

---

## Step 4 — Environment variables

| Variable | Required | Example | Notes |
|---|---|---|---|
| `AWS_REGION` | ✅ | `us-east-1` | Region of the S3 bucket and SSM parameters |
| `S3_BUCKET` | ✅ | `orkes-artifacts` | Your existing artifact bucket |
| `SSM_PREFIX` | ✅ | `/artifact-vault/prod` | All link keys are stored under this path |
| `ADMIN_KEY` | ✅ | `a3f8c2d1...` | Min 16 chars; used only by Orkes CI/SRE to upload |
| `PORT` | optional | `8080` | Default: 8080 |
| `BASE_URL` | optional | `https://vault.orkes.io` | Used in the handoff text URLs returned to CI |

---

## Step 5 — Deploy options

### Option A — EC2 (simplest)

```bash
# Copy binary to EC2
scp target/release/artifact-vault ec2-user@<host>:~/

# Create systemd service
sudo tee /etc/systemd/system/artifact-vault.service <<EOF
[Unit]
Description=Artifact Vault
After=network.target

[Service]
Environment=AWS_REGION=us-east-1
Environment=S3_BUCKET=orkes-artifacts
Environment=SSM_PREFIX=/artifact-vault/prod
Environment=BASE_URL=https://vault.orkes.io
EnvironmentFile=/etc/artifact-vault/secrets  # contains ADMIN_KEY=...
ExecStart=/home/ec2-user/artifact-vault
Restart=on-failure
RestartSec=5

[Install]
WantedBy=multi-user.target
EOF

sudo systemctl enable --now artifact-vault
```

Put an ALB or nginx in front for TLS termination.

### Option B — ECS Fargate (recommended for prod)

```json
{
  "family": "artifact-vault",
  "taskRoleArn": "arn:aws:iam::ACCOUNT:role/artifact-vault-task-role",
  "executionRoleArn": "arn:aws:iam::ACCOUNT:role/ecsTaskExecutionRole",
  "networkMode": "awsvpc",
  "requiresCompatibilities": ["FARGATE"],
  "cpu": "512",
  "memory": "1024",
  "containerDefinitions": [
    {
      "name": "artifact-vault",
      "image": "ACCOUNT.dkr.ecr.us-east-1.amazonaws.com/artifact-vault:latest",
      "portMappings": [{ "containerPort": 8080 }],
      "environment": [
        { "name": "AWS_REGION",   "value": "us-east-1" },
        { "name": "S3_BUCKET",    "value": "orkes-artifacts" },
        { "name": "SSM_PREFIX",   "value": "/artifact-vault/prod" },
        { "name": "BASE_URL",     "value": "https://vault.orkes.io" }
      ],
      "secrets": [
        {
          "name": "ADMIN_KEY",
          "valueFrom": "arn:aws:secretsmanager:us-east-1:ACCOUNT:secret:artifact-vault/admin-key"
        }
      ],
      "logConfiguration": {
        "logDriver": "awslogs",
        "options": {
          "awslogs-group": "/ecs/artifact-vault",
          "awslogs-region": "us-east-1",
          "awslogs-stream-prefix": "ecs"
        }
      },
      "healthCheck": {
        "command": ["CMD-SHELL", "curl -sf http://localhost:8080/health || exit 1"],
        "interval": 30,
        "timeout": 5,
        "retries": 3
      }
    }
  ]
}
```

**Dockerfile** (put in repo root):

```dockerfile
FROM scratch
COPY target/x86_64-unknown-linux-musl/release/artifact-vault /artifact-vault
EXPOSE 8080
ENTRYPOINT ["/artifact-vault"]
```

### Option C — Kubernetes (if already on EKS)

```yaml
apiVersion: apps/v1
kind: Deployment
metadata:
  name: artifact-vault
spec:
  replicas: 2
  selector:
    matchLabels:
      app: artifact-vault
  template:
    metadata:
      labels:
        app: artifact-vault
    spec:
      serviceAccountName: artifact-vault  # must have IRSA annotation → IAM role
      containers:
        - name: artifact-vault
          image: ACCOUNT.dkr.ecr.us-east-1.amazonaws.com/artifact-vault:latest
          ports:
            - containerPort: 8080
          env:
            - name: AWS_REGION
              value: us-east-1
            - name: S3_BUCKET
              value: orkes-artifacts
            - name: SSM_PREFIX
              value: /artifact-vault/prod
            - name: BASE_URL
              value: https://vault.orkes.io
            - name: ADMIN_KEY
              valueFrom:
                secretKeyRef:
                  name: artifact-vault-secrets
                  key: admin-key
          livenessProbe:
            httpGet:
              path: /health
              port: 8080
            initialDelaySeconds: 5
          resources:
            requests:
              memory: 128Mi
              cpu: 100m
            limits:
              memory: 256Mi
              cpu: 500m
```

---

## Step 6 — Smoke test after deploy

```bash
# Health (no auth)
curl https://vault.orkes.io/health
# → ok

# Upload a test file
curl -X POST https://vault.orkes.io/files \
  -H "X-Admin-Key: $ADMIN_KEY" \
  -F "ttl=1h" \
  -F "note=deploy smoke test" \
  -F "file=@/tmp/test.txt" \
  -o /tmp/upload.json

ID=$(jq -r '.id' /tmp/upload.json)
KEY=$(jq -r '.api_key' /tmp/upload.json)

# Download
curl -sf -H "X-Api-Key: $KEY" "https://vault.orkes.io/f/$ID/test.txt" && echo "OK"
```

---

## Step 7 — Wire into CI

Add this to your build pipeline after the artifact is produced:

```bash
# In CI (GitHub Actions, Jenkins, etc.)
UPLOAD=$(curl -sf -X POST https://vault.orkes.io/files \
  -H "X-Admin-Key: $ARTIFACT_VAULT_ADMIN_KEY" \
  -F "ttl=30d" \
  -F "note=$CUSTOMER_NAME - $VERSION" \
  -F "file=@conductor-$VERSION.tar.gz" \
  -o /tmp/upload.json && cat /tmp/upload.json)

HANDOFF=$(jq -r '.handoff' /tmp/upload.json)

# Post handoff text to Jira ticket, Slack, email, etc.
echo "$HANDOFF"
```

The `handoff` block contains the full curl/wget command with the per-file key already embedded — paste it directly into the customer ticket.

---

## Security notes

- The `ADMIN_KEY` never leaves Orkes infrastructure. Only Orkes CI uses it.
- Per-file `api_key` values are stored only as SHA-256 hashes in SSM — the plaintext is shown once and never stored.
- The service never logs any key, not even a prefix.
- Links are revocable: `DELETE /files/{id}` with the admin key takes effect immediately.
- Expired links return 410 for 90 days (tombstone), then are cleaned up.
- All file bytes stream through the service — no presigned S3 URLs — so the key is validated on every byte.
