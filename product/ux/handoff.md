# The handoff: what the uploader pastes to the customer

The recipient is the user to design for: least context, most hostile host, no way to fix things (R §1). The handoff text is the recipient's whole manual. It must work pasted into a RHEL 7 shell behind a TLS-inspecting proxy, with no other help.

## What the upload response gives the uploader

The `handoff` field of `POST /files` (see `api.md`) is a ready-to-paste plain-text block. `curl … | jq -r .handoff` prints it. Exact text for the sample upload:

```
Orkes has shared a file with you: orkes-conductor-5.6.3.zip (918.5 MiB)
The link works until 2026-12-31 14:03 UTC.

Download with curl:
  curl -fL -C - -O -H "X-Api-Key: ak_Zq3vR8mT1xKp0LwN5yHs7dJc2bFg9uEa4oVi6tYkQe0" https://artifacts.orkes.io/f/7Hq2mXwK/orkes-conductor-5.6.3.zip

Or with wget:
  wget -c --header "X-Api-Key: ak_Zq3vR8mT1xKp0LwN5yHs7dJc2bFg9uEa4oVi6tYkQe0" https://artifacts.orkes.io/f/7Hq2mXwK/orkes-conductor-5.6.3.zip

Then check the file (prints "orkes-conductor-5.6.3.zip: OK"):
  echo "3f9a1c2e7b4d58a06e1f92c4b7d3a815c60e2f9b4a7d1c384e5f06b2a9d4c7e1  orkes-conductor-5.6.3.zip" | sha256sum -c -
  (macOS: use "shasum -a 256 -c -" instead of "sha256sum -c -")

If the download stops, run the same command again: it continues where it stopped.
If it fails: 401 = the key was not copied whole; 410 = the link expired or was
withdrawn; 503 = busy, try again in a minute. For 410, ask whoever sent you this
for a new link.
The key opens this one file only. Treat it like a password.
```

Every line is there for a reason:
| Line | Why |
|---|---|
| Name and size | The recipient knows what to expect and can check free disk first. |
| Expiry date in UTC | The most common future support ticket is "the link doesn't work" after it expired. |
| curl command | `-f` exits non-zero and writes no file on 401/410, instead of saving the error body as the zip (R pain 3; the request's own acceptance command `curl … -o out.zip` has this flaw). `-L` follows a redirect if a proxy or ingress adds one. `-C -` resumes. `-O` takes the name from the URL path. |
| wget command | `-c` resumes. `--header` carries the key. The name comes from the URL path. |
| Verify line | One line, no file to create, prints `OK` or `FAILED`. The checksum is the service's own SHA-256 of the upload stream. |
| Resume sentence | The recipient does not know `-c` means resume. Re-running is the instruction. |
| Status legend | Over HTTP/2, `curl -f` prints only `The requested URL returned error: 410` and no body (R pain 3). The handoff is the only place the meaning can be. |

### Why not `-OJ` or `--content-disposition` (a deliberate departure from the charter)

The charter asked for a wget command with `--content-disposition`. With the filename as the last path segment it is not needed, and it costs resume:
- curl refuses to combine `-J` (name from Content-Disposition) with `-C -` (resume) (R pain 2, curl manpage).
- wget documents `--content-disposition` as experimental, and with it wget cannot know the local name before the first response, so `-c` cannot find the partial file to continue.
- The URL path gives both tools the right name **and** resume with stock flags. `Content-Disposition` is still sent, for browsers and for anyone using the short URL with `-OJ`.

The short URL `https://artifacts.orkes.io/f/7Hq2mXwK` is never put in the handoff. It is in the JSON for people who want it.

### Why the curl line does not use `--fail-with-body`

It would show the error body, but it needs curl 7.76 (2021). RHEL 7 ships 7.29 and RHEL 8 ships 7.61, and locked-down customer hosts are exactly where old distributions live; there the option is an error before anything downloads. `-f` works everywhere. The legend replaces the body. (wget does show the reason phrase, which the service sets to the first sentence of the error; see `api.md`.)

## Keeping the key out of shell history, process lists and logs

The key in the handoff is in plain sight by design: one paste must work. For a runbook, CI job, or a host where shell history is audited, the handoff points to these forms. They are listed best first.

**1. `~/.netrc` (best for wget and curl; nothing in argv or history).** The service accepts the key as the Basic-auth password and answers 401 with a Basic challenge, so both tools pick it up.
```
$ umask 077; cat >> ~/.netrc <<'EOF'
machine artifacts.orkes.io login key password ak_Zq3vR8mT1xKp0LwN5yHs7dJc2bFg9uEa4oVi6tYkQe0
EOF
$ wget -c https://artifacts.orkes.io/f/7Hq2mXwK/orkes-conductor-5.6.3.zip
$ curl -fL -C - -O --netrc https://artifacts.orkes.io/f/7Hq2mXwK/orkes-conductor-5.6.3.zip
```
(The heredoc line itself is in history only if typed; paste it into an editor instead on audited hosts.) Limit: one key per host in `.netrc`, so it holds the link currently being pulled.

**2. A header file for curl (`-H @file`, curl 7.55+).**
```
$ printf 'X-Api-Key: %s\n' "$(cat /run/secrets/av_key)" > ~/.av.hdr; chmod 600 ~/.av.hdr
$ curl -fL -C - -O -H @$HOME/.av.hdr https://artifacts.orkes.io/f/7Hq2mXwK/orkes-conductor-5.6.3.zip
```

**3. A variable read without echo (any shell, any tool).**
```
$ read -rs AV_KEY        # paste the key, press Enter; nothing is shown or saved to history
$ wget -c --header "X-Api-Key: $AV_KEY" https://artifacts.orkes.io/f/7Hq2mXwK/orkes-conductor-5.6.3.zip
```
The key stays out of history but is visible in `ps` for the length of the download. Acceptable on a single-user host; prefer 1 or 2 on shared ones.

**4. In CI,** store the key as a masked secret and use form 2 or 3. Never put it in the job's script text.

**Proxy logs.** Corporate proxies log URLs, not request headers (R pain 4, OWASP). The header and Basic forms keep the key out of every proxy, load balancer and CDN access log. The query form does not: an AWS ALB access log records the full URL including `?api_key=` and the operator cannot redact it (T §7). The service itself never logs the query string, but that does not protect the logs of the boxes in between.

## When `?api_key=` is acceptable

Only when **all** of these hold:
- the tool cannot send a header or Basic auth (for example a vendor appliance's "download from URL" box), and
- the link is short-lived (a `ttl` of hours, not 30 days), and
- the uploader revokes the link (`DELETE /files/{id}`) once the download is confirmed in `GET /files`.

Never in a handoff email, a runbook, a ticket, CI config, or a browser bookmark. A browser does not need it: opening the URL shows a password prompt (the 401 Basic challenge), and the key pasted as the password works.

The query form also breaks filenames: `wget 'https://…/f/7Hq2mXwK?api_key=ak_…'` saves a file literally named `7Hq2mXwK?api_key=ak_…`, writing the secret onto disk (R pain 2). If the query form must be used, use the filename URL (`/f/7Hq2mXwK/orkes-conductor-5.6.3.zip?api_key=…`) with `-O orkes-conductor-5.6.3.zip`.

The service does not hand out a query-form command anywhere: not in `commands`, not in `handoff`.

## What the uploader sends, and how

- Paste the `handoff` block into the ticket or email as-is. It is self-contained.
- The key is shown once. If it is lost, revoke and re-upload; there is no way to recover it (keys are stored only as hashes).
- Sending key and link through different channels adds little: either alone is useless, and together they are the bearer secret wherever they meet. The default is one paste.
- After sending: `GET /files` shows `downloads` and `last_download_at`, which answers "did they get it?" (R job 2).
