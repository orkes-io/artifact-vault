# Deploying Artifact Vault

`iam-policy.json` is the minimum policy for the instance or pod role. Replace `BUCKET`, `REGION`, `ACCOUNT` and `PREFIX`.
`PREFIX` is `SSM_PREFIX` without its leading slash: `SSM_PREFIX=/artifact-vault/prod` gives `parameter/artifact-vault/prod/links/*`.

- `s3:ListBucket` on the bucket is what the startup probe (HeadBucket) needs.
- Multipart upload calls are covered by `s3:PutObject`; `s3:AbortMultipartUpload` cleans up failed uploads.
- v1 never deletes objects or parameters, so no delete actions are granted.
- No tagging and no KMS actions. If the bucket uses a customer-managed KMS key, add `kms:GenerateDataKey` and `kms:Decrypt` for that key.
