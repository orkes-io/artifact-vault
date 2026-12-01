# Transcripts: the six core journeys, as a terminal shows them

Plain text, as the user sees it. Sample data is the same as in `api.md`. `$ ` is the prompt. Timings assume the customer has a 100 Mbit/s link. Keys appear in full where the user would actually type or paste them.

## J1. Release engineer uploads a release and hands it off (acceptance 1)

```
$ cat ~/.av-admin.hdr
X-Admin-Key: ••••••••  (file mode 600)
$ curl -fsS -H @$HOME/.av-admin.hdr -F ttl=30 -F note="Helios Bank prod, SUP-4812" \
    -F file=@build/orkes-conductor-5.6.3.zip https://artifacts.orkes.io/files | jq -r .handoff
Orkes has shared a file with you: orkes-conductor-5.6.3.zip (918.5 MiB)
The link works until 2026-12-31 14:03 UTC.

Download with curl:
  curl -fL -C - -O -H "X-Api-Key: ak_Zq3vR8mT1xKp0LwN5yHs7dJc2bFg9uEa4oVi6tYkQe0" https://artifacts.orkes.io/f/7Hq2mXwK/orkes-conductor-5.6.3.zip
… (rest of the handoff block exactly as in handoff.md)
```
Steps: 1 command. The engineer pastes the block into ticket SUP-4812.

Failure paths:
```
$ curl -fsS -F file=@build/orkes-conductor-5.6.3.zip https://artifacts.orkes.io/files
curl: (22) The requested URL returned error: 401
$ curl -sS -F file=@build/orkes-conductor-5.6.3.zip https://artifacts.orkes.io/files
{"error":{"code":"admin_key_missing","message":"This endpoint needs the admin key.","next":"Send it in the X-Admin-Key header.","request_id":"req_01JEC3Y0B4D7F9H2K5M8P1R3T6"}}

$ curl -sS -H @$HOME/.av-admin.hdr -F file=@build/orkes-conductor-5.6.3.zip -F ttl=366 https://artifacts.orkes.io/files
{"error":{"code":"field_after_file","message":"The ttl field came after file; it must come first.","next":"Put -F ttl=... and -F name=... before -F file=@....","request_id":"req_01JEC3Y4…"}}

$ curl -sS -H @$HOME/.av-admin.hdr -F ttl=366 -F file=@build/orkes-conductor-5.6.3.zip https://artifacts.orkes.io/files
{"error":{"code":"ttl_out_of_range","message":"ttl must be between 60s and 365d; got 366 (days).","next":"Send a ttl from 1 to 365 days, e.g. -F ttl=30.","request_id":"req_01JEC3Y9…"}}

$ curl -sS -H @$HOME/.av-admin.hdr -F ttl=abc -F file=@build/orkes-conductor-5.6.3.zip https://artifacts.orkes.io/files
{"error":{"code":"ttl_invalid","message":"ttl abc is not a number of days or a duration.","next":"Use days (30) or a duration (12h, 90m, 7d).","request_id":"req_01JEC3YC…"}}
```
The ttl errors answer before any bytes are stored (the field comes first), so a mistake costs a second, not a 1 GB re-upload.

## J2. Customer downloads, survives a dropped connection, verifies (acceptance 2)

```
$ curl -fL -C - -O -H "X-Api-Key: ak_Zq3vR8mT1xKp0LwN5yHs7dJc2bFg9uEa4oVi6tYkQe0" https://artifacts.orkes.io/f/7Hq2mXwK/orkes-conductor-5.6.3.zip
  % Total    % Received % Xferd  Average Speed   Time    Time     Time  Current
                                 Dload  Upload   Total   Spent    Left  Speed
 76  918M   76  700M    0     0  11.6M      0  0:01:19  0:01:00  0:00:19 11.7M
curl: (18) transfer closed with 229113856 bytes remaining to read
$ curl -fL -C - -O -H "X-Api-Key: ak_Zq3vR8mT1xKp0LwN5yHs7dJc2bFg9uEa4oVi6tYkQe0" https://artifacts.orkes.io/f/7Hq2mXwK/orkes-conductor-5.6.3.zip
** Resuming transfer from byte position 734003200
  % Total    % Received % Xferd  Average Speed   Time    Time     Time  Current
100  218M  100  218M    0     0  11.7M      0  0:00:18  0:00:18 --:--:-- 11.8M
$ echo "3f9a1c2e7b4d58a06e1f92c4b7d3a815c60e2f9b4a7d1c384e5f06b2a9d4c7e1  orkes-conductor-5.6.3.zip" | sha256sum -c -
orkes-conductor-5.6.3.zip: OK
```
The same with wget:
```
$ wget -c --header "X-Api-Key: ak_Zq3vR8mT1xKp0LwN5yHs7dJc2bFg9uEa4oVi6tYkQe0" https://artifacts.orkes.io/f/7Hq2mXwK/orkes-conductor-5.6.3.zip
--2026-12-02 09:39:47--  https://artifacts.orkes.io/f/7Hq2mXwK/orkes-conductor-5.6.3.zip
Connecting to proxy.helios.internal:3128... connected.
Proxy request sent, awaiting response... 206 Partial Content
Length: 963117056 (918M), 229113856 (218M) remaining [application/octet-stream]
Saving to: 'orkes-conductor-5.6.3.zip'

orkes-conductor-5.6.3.zip 100%[+++++++++++++++++++++==========>] 918.5M  11.7MB/s    in 19s

2026-12-02 09:41:05 (11.7 MB/s) - 'orkes-conductor-5.6.3.zip' saved [963117056/963117056]
```
Steps: 1 paste to download, 1 re-run after the drop, 1 paste to verify. The file has its real name in both tools.

The uploader can now see it arrived:
```
$ curl -fsS -H @$HOME/.av-admin.hdr https://artifacts.orkes.io/files | jq -r '.[] | [.id,.note,.downloads,.last_download_at] | @tsv'
7Hq2mXwK	Helios Bank prod, SUP-4812	1	2026-12-02T09:41:05Z
Rt9pZc4V	Northwind staging, SUP-4777	0
```
(The interrupted curl attempt and the finished wget count once: only a response that reaches the last byte counts.)

## J3. Customer uses the link after it expired (acceptance 3)

```
$ wget -c --header "X-Api-Key: ak_Zq3vR8mT1xKp0LwN5yHs7dJc2bFg9uEa4oVi6tYkQe0" https://artifacts.orkes.io/f/7Hq2mXwK/orkes-conductor-5.6.3.zip
--2027-01-04 08:02:11--  https://artifacts.orkes.io/f/7Hq2mXwK/orkes-conductor-5.6.3.zip
Proxy request sent, awaiting response... 410 Link expired 2026-12-31 14:03 UTC
2027-01-04 08:02:11 ERROR 410: Link expired 2026-12-31 14:03 UTC.
$ echo $?
8
$ curl -sS -H "X-Api-Key: ak_Zq3vR8mT1xKp0LwN5yHs7dJc2bFg9uEa4oVi6tYkQe0" https://artifacts.orkes.io/f/7Hq2mXwK/orkes-conductor-5.6.3.zip
This link expired on 2026-12-31 14:03 UTC.
Next step: ask the person who sent you this link for a new one.
(code link_expired, request req_01JGQ2B7…)
```
With the handoff's `curl -f`, the customer sees `curl: (22) The requested URL returned error: 410`, no file is written, and the handoff's legend says what 410 means. A runbook stops on the non-zero exit instead of unzipping an error page.

Checking it in minutes rather than a month: upload with `-F ttl=60s`, wait 61 s, download: `410 link_expired`.

## J4. Customer pastes a wrong or partial key (acceptance 4)

```
$ curl -fL -C - -O -H "X-Api-Key: ak_Zq3vR8mT1xKp0LwN5yHs7dJc2bFg9uEa4oVi6tYk" https://artifacts.orkes.io/f/7Hq2mXwK/orkes-conductor-5.6.3.zip
curl: (22) The requested URL returned error: 401
$ ls orkes-conductor-5.6.3.zip
ls: cannot access 'orkes-conductor-5.6.3.zip': No such file or directory
$ curl -sS -H "X-Api-Key: ak_Zq3vR8mT1xKp0LwN5yHs7dJc2bFg9uEa4oVi6tYk" https://artifacts.orkes.io/f/7Hq2mXwK
The API key does not match this link.
Next step: check you copied the whole key (it starts with ak_ and is 46 characters).
(code key_invalid, request req_01JEC4F2…)
$ wget https://artifacts.orkes.io/f/7Hq2mXwK/orkes-conductor-5.6.3.zip
HTTP request sent, awaiting response... 401 API key needed for this link
Username/Password Authentication Failed.
```
A wrong key on an expired or revoked link also answers 401 (state is shown only to key holders). If Parameter Store is throttled, the answer is `503 storage_unavailable` with `Retry-After: 5`, never 401.

## J5. Release engineer revokes a link sent by mistake (acceptance 5)

```
$ curl -fsS -X DELETE -H @$HOME/.av-admin.hdr https://artifacts.orkes.io/files/7Hq2mXwK | jq .
{
  "id": "7Hq2mXwK",
  "name": "orkes-conductor-5.6.3.zip",
  "note": "Helios Bank prod, SUP-4812",
  "status": "revoked",
  "revoked_at": "2026-12-03T10:15:02Z",
  "downloads": 1,
  "bytes_deleted_after": "2026-12-10T10:15:02Z"
}
```
The customer, a second later:
```
$ curl -fL -C - -O -H "X-Api-Key: ak_Zq3vR8mT1xKp0LwN5yHs7dJc2bFg9uEa4oVi6tYkQe0" https://artifacts.orkes.io/f/7Hq2mXwK/orkes-conductor-5.6.3.zip
curl: (22) The requested URL returned error: 410
$ curl -sS -H "X-Api-Key: ak_Zq3vR8mT1xKp0LwN5yHs7dJc2bFg9uEa4oVi6tYkQe0" https://artifacts.orkes.io/f/7Hq2mXwK
This link was revoked by its sender on 2026-12-03 10:15 UTC.
Next step: ask the person who sent you this link for a new one.
(code link_revoked, request req_01JEH1K9…)
```
Failure paths: revoking twice answers the same 200; a typo in the id answers
```
{"error":{"code":"link_not_found","message":"No link 7Hq2mXwX exists. Links are removed 90 days after they expire or are revoked.","next":"Check the URL, or ask the sender for a new link.","request_id":"req_01JEH1M2…"}}
```
`GET /files` no longer lists `7Hq2mXwK`; `GET /files?all=1` lists it with `"status": "revoked"`.

## J6. Operator starts the service (acceptance 6)

First try, from a laptop with a copied command that lacks two variables:
```
$ AWS_REGION=us-east-1 S3_BUCKET=orkes-artifacts ./artifact-vault
artifact-vault 1.0.0
error: 2 settings are missing. Set them and start again:
  SSM_PREFIX   the Parameter Store path for keys, e.g. SSM_PREFIX=/artifact-vault/prod
  ADMIN_KEY    the key for uploads and admin calls, at least 16 characters; generate one with: openssl rand -hex 24
$ echo $?
2
```
Second try, on the EC2 host whose role lacks one permission:
```
$ AWS_REGION=us-east-1 S3_BUCKET=orkes-artifacts SSM_PREFIX=/artifact-vault/prod ADMIN_KEY=$(cat /etc/artifact-vault/admin.key) ./artifact-vault
artifact-vault 1.0.0
  region     us-east-1
  storage    s3://orkes-artifacts/artifact-vault/   ok (HeadBucket 41 ms)
error: access denied to SSM parameters under /artifact-vault/prod (AccessDeniedException on GetParametersByPath).
       The role needs ssm:GetParameter, ssm:GetParametersByPath, ssm:PutParameter, ssm:DeleteParameter
       on arn:aws:ssm:us-east-1:123456789012:parameter/artifact-vault/prod and .../artifact-vault/prod/*
$ echo $?
3
```
Third try, after the policy fix:
```
$ AWS_REGION=us-east-1 S3_BUCKET=orkes-artifacts SSM_PREFIX=/artifact-vault/prod ADMIN_KEY=$(cat /etc/artifact-vault/admin.key) ./artifact-vault
artifact-vault 1.0.0
  region     us-east-1
  storage    s3://orkes-artifacts/artifact-vault/   ok (HeadBucket 39 ms)
  key store  ssm /artifact-vault/prod               ok (0 links, 0.0% of the 10,000-parameter account limit)
  admin key  set (48 characters)
  base url   (not set) links will use each request's Host header; set BASE_URL=https://… behind a load balancer
  listening  http://0.0.0.0:8080
ready in 0.47 s
$ curl -s localhost:8080/healthz
ok
```
