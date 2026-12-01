# Startup: exact output and every configuration error

`./artifact-vault`, no flags, no config file. All output goes to stderr. Exit codes: `0` normal stop, `2` configuration error (fix the environment), `3` AWS not reachable or not permitted (fix IAM or network). All configuration problems are reported **together**, not one per restart.

## Variables

| Variable | Required | Default | Rule |
|---|---|---|---|
| `AWS_REGION` | yes | — | An AWS region name, e.g. `us-east-1` |
| `S3_BUCKET` | yes | — | A bucket name only (3–63 chars, lowercase, digits, `.` `-`); no `s3://`, no `/` |
| `SSM_PREFIX` | yes | — | Starts with `/`, e.g. `/artifact-vault/prod`; a trailing `/` is dropped |
| `ADMIN_KEY` | yes | — | At least 16 characters |
| `S3_PREFIX` | no | `artifact-vault/` | Key prefix inside the bucket (the request asks for a configurable prefix) |
| `PORT` | no | `8080` | 1–65535 |
| `BASE_URL` | no | built from each request's `X-Forwarded-Proto` and `Host` | `http(s)://host[:port]`, no path or query; a trailing `/` is dropped |

AWS credentials come from the instance profile or pod role (or, on a laptop, the usual `AWS_PROFILE` / SSO chain). They are never configuration of this service.

## All set: normal start

```
$ ./artifact-vault
artifact-vault 1.0.0
  region     us-east-1
  storage    s3://orkes-artifacts/artifact-vault/   ok (HeadBucket 38 ms)
  key store  ssm /artifact-vault/prod               ok (37 links, 0.4% of the 10,000-parameter account limit)
  admin key  set (48 characters)
  base url   https://artifacts.orkes.io
  listening  http://0.0.0.0:8080
ready in 0.52 s
```
Then one line per request, path only, never the query string or keys:
```
2026-12-01T14:03:27Z POST /files 201 918.5MiB 11.8s id=7Hq2mXwK req=req_01JEC3ZJ5M2R8T4W6Y9B1D3F5H
2026-12-02T09:41:05Z GET /f/7Hq2mXwK/orkes-conductor-5.6.3.zip 200 918.5MiB 74.2s ip=203.0.113.24 req=req_01JEC4A6C9E2G5J8M1P4S7V0X3
```
On SIGTERM: `stopping: waiting up to 30 s for 2 downloads to finish` then `stopped`.

## Warnings (it still starts)

```
  base url   (not set) links will use each request's Host header; set BASE_URL=https://… behind a load balancer
```
```
  key store  ssm /artifact-vault/prod  ok (9,212 links, 92% of the 10,000-parameter account limit)
warning: the SSM parameter limit is shared by the whole AWS account and region. At 10,000 new uploads fail.
         Use a dedicated account or the Advanced tier.
```

## Configuration errors (exit 2)

Each missing or invalid variable is one block. Example with all four required ones missing:
```
$ ./artifact-vault
artifact-vault 1.0.0
error: 4 settings are missing. Set them and start again:
  AWS_REGION   the AWS region of the bucket, e.g. AWS_REGION=us-east-1
  S3_BUCKET    the bucket that holds the files, e.g. S3_BUCKET=orkes-artifacts
  SSM_PREFIX   the Parameter Store path for keys, e.g. SSM_PREFIX=/artifact-vault/prod
  ADMIN_KEY    the key for uploads and admin calls, at least 16 characters; generate one with: openssl rand -hex 24
$ echo $?
2
```
One missing (the same line, alone): `error: 1 setting is missing. Set it and start again:` followed by that variable's line.

Invalid values:
```
error: AWS_REGION="us-east" is not an AWS region name. Example: us-east-1.
error: S3_BUCKET="s3://orkes-artifacts" must be the bucket name only. Use S3_BUCKET=orkes-artifacts.
error: S3_BUCKET="Orkes_Artifacts" is not a valid bucket name (lowercase letters, digits, '.' and '-', 3-63 characters).
error: SSM_PREFIX="artifact-vault/prod" must start with '/'. Use SSM_PREFIX=/artifact-vault/prod.
error: ADMIN_KEY is 8 characters; it must be at least 16. Generate one with: openssl rand -hex 24
error: PORT="80a" is not a port number (1-65535).
error: BASE_URL="artifacts.orkes.io" must start with http:// or https://. Use BASE_URL=https://artifacts.orkes.io.
error: BASE_URL="https://artifacts.orkes.io/vault" must not have a path. Serve the service at the root of its host.
```
The value of `ADMIN_KEY` is never printed, only its length.

## AWS errors (exit 3)

Checked once at start (one `HeadBucket`, one `GetParametersByPath` page) so a broken deployment fails now, not at the first customer download.
```
error: no AWS credentials found.
       On EC2, attach an instance profile; on EKS, use IRSA or Pod Identity;
       on a laptop, run "aws sso login" or set AWS_PROFILE.
```
```
error: bucket "orkes-artifacts" does not exist in us-east-1 (S3 said NoSuchBucket).
       Check S3_BUCKET and AWS_REGION.
```
```
error: access denied to s3://orkes-artifacts/artifact-vault/ (S3 said 403 on HeadBucket).
       The role arn:aws:sts::123456789012:assumed-role/artifact-vault-prod/i-0abc12 needs:
       s3:ListBucket on arn:aws:s3:::orkes-artifacts and
       s3:GetObject, s3:PutObject, s3:DeleteObject, s3:AbortMultipartUpload on arn:aws:s3:::orkes-artifacts/artifact-vault/*
```
```
error: access denied to SSM parameters under /artifact-vault/prod (AccessDeniedException on GetParametersByPath).
       The role needs ssm:GetParameter, ssm:GetParametersByPath, ssm:PutParameter, ssm:DeleteParameter
       on arn:aws:ssm:us-east-1:123456789012:parameter/artifact-vault/prod and .../artifact-vault/prod/*
```
```
error: cannot reach S3 in us-east-1 (connect timed out after 5 s).
       From a private subnet, add an S3 gateway VPC endpoint or a NAT route.
```
The IAM lines name the exact actions of the corrected policy in `product/technical.md` §8, so the operator can fix the policy from the message alone.
