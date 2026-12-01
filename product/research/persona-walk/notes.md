# persona-walk evidence

## curl -F and `;` (run on this machine, curl 8.7.1, local socket, nothing sent to a network)

A small local listener printed the `note` part of the multipart body.

```
curl -F 'note=Helios Bank prod; ticket SUP-4812' http://127.0.0.1:$P/files
  -> note part received: "Helios Bank prod"                       (text after ';' lost, no error)
curl --form-string 'note=Helios Bank prod; ticket SUP-4812' http://127.0.0.1:$P/files
  -> note part received: "Helios Bank prod; ticket SUP-4812"      (whole)
```

So `product/ux/api.md:111` and `transcripts.md:10` (`-F note="…"`) lose text for any note with a semicolon, silently.

## Numbers used

- 870 MB at 40 MB/s (bar J1 ingest floor) = 21.75 s per upload from CI in region.
- 870 MB at 11.6 MB/s (100 Mbit/s, transcripts.md:44 rate) = 75 s; at 20 Mbit/s (2.5 MB/s) = 348 s.
- Seed: `orkes-conductor-ee-4.0.2.zip` 36 links, `conductor-server-5.5.1.jar` 34 (`research/bar-journeys/seed-stats.txt:7`).

## Not verified (no running service, no proxy, no mail client here)

- Early 400 on a mid-upload field error: what curl prints (F4).
- Mail-client mangling of quotes, `--` and line wraps (F2).
- Basic-in-URL forms on curl 7.29 and wget 1.14 behind a proxy (F2).
- `get_url` without resume (F7).
