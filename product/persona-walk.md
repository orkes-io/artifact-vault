# Persona walk: Priya and Marco use the contract

Charter `persona-walk`. Walked from `product/ux/api.md` (cited **A:line**), `handoff.md` (**H:line**) and `transcripts.md` (**T:line**). Nothing is built, so every "what they see" is what the contract says they see. Where I could test something on this machine (curl 8.7.1), I did, and say so. Where I rely on how a tool or mail client behaves, I say "assumed". The fixes below go to the next round and the decision log. They are not edits to the contract files.

Sample data: today is 2026-12-01, `https://artifacts.orkes.io`, release `orkes-conductor-ee-4.1.0.zip` (870 MB), three customers: Helios Bank, Northwind, Contoso. The seed (`bar-journeys`) shows this is normal: `orkes-conductor-ee-4.0.2.zip` went to 36 customers, `conductor-server-5.5.1.jar` to 34 (`research/bar-journeys/seed-stats.txt:7`).

---

## Walk 1: Priya, release engineer (CI job and laptop)

### 1a. Ship to three customers from CI

| # | She types | She sees (per contract) | Friction |
|---|---|---|---|
| 1 | In CI: `curl -fsS -H @admin.hdr -F ttl=30 -F note="Helios Bank prod, SUP-4812" -F file=@build/orkes-conductor-ee-4.1.0.zip https://artifacts.orkes.io/files \| jq -r .handoff` (A:15, T:10) | After ≤ 25 s (bar: ≥ 40 MB/s, 870 MB ≈ 22 s) the handoff block, **with the plaintext key, printed into the CI job log** | F6: the key lands in the log. F3: the `note` value is mangled if it holds `;` |
| 2 | Pastes the block into ticket SUP-4812 | Ticket now holds link and key | By design (H:102) |
| 3 | Repeats step 1 for Northwind (`-F note=...`) | Another 870 MB goes up. New id, new key, same sha256 | **F1:** the same bytes are uploaded and stored again for each customer (A:311 says "more than one key per file" is out) |
| 4 | Repeats step 1 for Contoso | Third 870 MB upload | F1 again |

Count: 3 commands, 3 × 870 MB = 2.6 GB sent and stored for one release. Time from CI in region: 3 × ~22 s ≈ 66 s. **From a laptop** (assumed 100 Mbit/s effective ≈ 11.6 MB/s as in T:44): 3 × ~75 s ≈ 3.8 min. On a 20 Mbit/s home uplink: 3 × ~5.8 min ≈ 17 min. With one upload and two small "new link" calls, the same job is one upload plus about 2 s.

When something goes wrong at step 1:

```
$ curl -fsS -H @admin.hdr -F file=@build/orkes-conductor-ee-4.1.0.zip -F ttl=30 ... | jq -r .handoff
curl: (22) The requested URL returned error: 400
```
The canonical command uses `-f` (A:15, T:10), so `-f` throws the JSON body away. She never sees `field_after_file` or its `next` text. The transcript itself re-runs without `-f` to read the message (T:25, T:28). That is a retype. Worse, she sent the file first (the natural order), so the server answers 400 while 870 MB is on the wire. The contract says "a mistake costs a second" (T:37). That holds only if curl is told to stop sending when the early 400 arrives. Not verified; see F4.

### 1b. A week later: who downloaded it, and revoke one customer

| # | She types | She sees | Friction |
|---|---|---|---|
| 5 | `curl -fsS -H @$HOME/.av-admin.hdr https://artifacts.orkes.io/files \| jq -r '.[] \| [.id,.note,.downloads,.last_download_at] \| @tsv'` (T:71). She has to know or recall this `jq` incantation; the only example is in a transcript | A tab-separated list, newest first, 300+ rows in the seed | F8: no filter by note or name; she greps. If she left `note` off on any of the three uploads, those rows differ only by random id |
| 6 | Reads row `7Hq2mXwK  Helios Bank prod, SUP-4812  1  2026-12-02T09:41:05Z` | "Did they get it?" is answered: yes, once, at 09:41 | F5: a download that dropped at 60% is **not counted** (A:229). Northwind shows `0` although they tried three times. She emails them "did you try?" when they did |
| 7 | Contract ends. She copies the id from the row | | A mistyped id gets a clear 404 (A:85). A correct id for the wrong customer revokes at once with no confirm |
| 8 | `curl -fsS -X DELETE -H @$HOME/.av-admin.hdr https://artifacts.orkes.io/files/7Hq2mXwK \| jq .` (T:115) | `status: revoked`, `name`, `note`, `downloads`, `bytes_deleted_after` | Good: the answer echoes name and note, so she can see which link she killed. F9: she cannot prove the customer is locked out, because the key is shown once and she kept it only inside the ticket. A stream in flight finishes (A:230) |

Count: 4 steps, 2 commands she must compose from memory (list and revoke). Everything on this path works if she set `note` on all three uploads. The whole job depends on one optional field.

---

## Walk 2: Marco, platform engineer at Helios Bank

Setting: email on a Windows laptop, download on a RHEL 7/8 jump host behind an HTTP proxy, fetch goes in an Ansible task, drop at 60%, back after expiry.

| # | He does | He sees | Friction |
|---|---|---|---|
| 1 | Opens Priya's email in Outlook (Windows) | The pasted handoff: two commands of 190+ characters each, and the key | F2: mail hard-wraps near 78 columns and Word/Outlook autocorrect turns `"` into curly quotes and `--header` into `—header` (assumed, well-known mail-client behaviour; not tested here). The pasted command is then broken before it starts (H:14, H:17) |
| 2 | Selects the curl line, copies | | F2 |
| 3 | Opens PuTTY to the jump host, pastes, Enter | The key is now in `~/.bash_history` and `ps` for the whole download, on a shared audited jump host | F6. The handoff says "Treat it like a password" (H:27) next to a command that puts it in plain sight. The safe forms are in `handoff.md` (H:54-81), which **Marco never receives** |
| 4 | Download starts through `proxy.helios.internal:3128` (T:58) | wget: `206 Partial Content`, then the file lands as `orkes-conductor-ee-4.1.0.zip` | Good: right name, right size, no flags to guess |
| 5 | Connection dies at 60% | curl: `(18) transfer closed with N bytes remaining` (T:46). wget retries by itself (assumed, wget default of 20 tries) | The handoff says "run the same command again" (H:23): clear |
| 6 | Re-runs the same command | `** Resuming transfer from byte position …`, finishes (T:48) | Good. One retype of nothing: he uses shell history, which is why the key is in history |
| 7 | Pastes the verify line | `orkes-conductor-ee-4.1.0.zip: OK` | Good |
| 8 | Puts the fetch into an Ansible task. The contract gives him **no** Ansible form. He wraps the curl line in `command:` or tries `get_url` | `get_url` downloads to a temp file and moves it: it does not resume (assumed). A drop at 60% restarts at 0 | F7: the runbook form has no resume, the key sits in playbook text (git), and 40 hosts × 870 MB hits the 64-download limit (A:305): `503 busy` |
| 9 | Returns on 2027-01-04, with a partial file on disk, link expired | wget: `ERROR 410: Link expired 2026-12-31 14:03 UTC.`, exit 8 (T:82-85). curl -f: `error: 410`, no file (T:91) | The message is right. It then says "ask the person who sent you this link" (A:88). Marco is not that person's addressee: the email went to a colleague who left, and the Ansible log never shows who sent it. **No contact exists anywhere** (F10) |
| 10 | Asks someone, gets a new link: new id, new key, new URL, same file name | Runs `wget -c` or `curl -C -` against the new URL | F11: the old 60% partial has the same name. `-c` resumes into it. If the bytes are the same release, fine. If Priya rebuilt `4.1.0`, it makes a spliced file, and only the 870 MB verify at the end shows it. Stock `wget -c` and `curl -C -` send no `If-Range`, so the contract's `If-Range` rule (A:227) does not protect them |
| 11 | Verify line | `OK` or `FAILED` | |

Count: 7 steps to a verified file when all goes well (open, copy, switch to jump host, paste, re-run, verify, plus the Ansible rewrite as a separate job). Around 2 more when the link has expired.

Points where he **guesses**: the Ansible form, which host runs it, who to write to. **Retypes**: the command after a mail-client mangle. **Copies wrongly**: key broken by line wrap (401 `key_invalid`, but the 401 text does say "check you copied the whole key", A:84, which is good). **Leaks the key**: argv, history, Ansible text, ticket. **Wrong filename**: not on the main path; the contract has fixed this (URL ends in the file name). **Does not know who to contact**: step 9.

---

## Friction list, ranked by severity

Severity is what it costs the user times how often it happens in the seed's world (dozens of customers per release).

### F1. One upload per customer for the same file (high)
- **Contract line:** A:311 "Said no to: … more than one key per file". Also A:42, A:113 (every link is its own upload).
- **Evidence:** the seed has `orkes-conductor-ee-4.0.2.zip` sent to 36 customers (`seed-stats.txt:7`). At 870 MB that is 31 GB uploaded and stored per release; per customer 22 s from CI, 75 s to 6 min from a laptop. Priya's three-customer job is 2.6 GB sent for 870 MB of content.
- **Fix:** add `POST /files/{id}/links` (admin): same bytes, new id, new key, own `ttl` and `note`, same 201 shape and handoff. Revoke stays per link. No new file store, one more small route. Keeps "keys scoped to one file id" in the sense of one key per link. If the team keeps A:311, say in the decision log what it costs: 36 × 870 MB.

### F2. The handoff commands do not survive email (high)
- **Contract line:** H:14 and H:17: 190-character single lines with double quotes and `--header`.
- **Evidence:** assumed mail-client behaviour (hard wrap, smart quotes, `--` to em dash). Marco's path is Windows mail to RHEL shell (the persona setup).
- **Fix:** make the first command short and plain: key in a Basic-auth form with no quotes and no long flag, `curl -fL -C - -O -u key:ak_… https://…/f/{id}/{name}` and `wget -c https://key:ak_…@…/f/{id}/{name}` (the service already accepts Basic, A:175). Put the key on its own labelled line as well, so a wrapped command can be rebuilt. The contract's header form stays as the documented alternative. Ask the next round to check both Basic forms against stock curl 7.29 and wget 1.14 behind a proxy before adopting.

### F3. `-F note="…; …"` silently drops text after `;` (high, tested)
- **Contract line:** A:111 and T:10 show `-F note="Helios Bank prod, SUP-4812"` as the way to set the note. A:132 promises "Nothing is silently rewritten".
- **Evidence (run on this machine, curl 8.7.1, local socket):** `-F 'note=Helios Bank prod; ticket SUP-4812'` arrived as `Helios Bank prod`. `--form-string` arrived whole. See `research/persona-walk/notes.md`. A note starting with `@` or `<` would read a file. The note is the only thing that tells three identical rows apart (F8), and no error is shown.
- **Fix:** document and use `--form-string note=…` in the quick start and transcript. Same for `name`. Also accept `note`, `name` and `ttl` as query parameters (see F4).

### F4. Field order and `-f` hide the real error on the 870 MB request (medium-high)
- **Contract line:** A:134 (`field_after_file`), A:15 and T:10 (`-fsS`), T:37 ("a mistake costs a second").
- **Evidence:** with `-f`, curl prints only `returned error: 400` (T:23-24 shows the same for 401). The contract's own transcripts re-run without `-f` to read the body (T:25). The "costs a second" claim needs the server to answer before the file is sent. The fields are in the body, so the server can only refuse mid-upload. Whether curl then shows the 400 or a broken-pipe error is not verified; I saw no running service.
- **Fix:** let `ttl`, `name`, `note` also come as query parameters or `X-Av-…` headers, which are known before any body byte, so a bad value refuses at once and field order stops mattering (then the `field_after_file` error can go). Change the quick start to `-sS` plus `-w '%{http_code}'`, or `--fail-with-body` for uploaders (they run on laptops and CI with current curl), keeping `-f` for the customer command.

### F5. Interrupted downloads are invisible to the uploader (medium)
- **Contract line:** A:229 "download count goes up only when the response reaches the last byte".
- **Evidence:** Priya's step 6: Northwind shows `downloads: 0` and no `last_download_at` after three failed tries. That reads as "never tried".
- **Fix:** keep the completed-download count; add `last_attempt_at` and `attempts` (started GETs with a valid key) to the list entries. One more field, no new route.

### F6. The key is printed, pasted and typed in plain places (medium-high)
- **Contract line:** H:14, H:17 (key in argv), A:15 (`| jq -r .handoff` prints it), H:27 ("Treat it like a password").
- **Evidence:** CI logs keep the handoff text; the jump host's history and `ps` keep the command. The safe forms (`.netrc`, `read -rs`) are in H:54-81, a file Marco does not get.
- **Fix:** (a) the handoff gets three more lines under "For scripts and shared hosts": the `read -rs` form from H:76. (b) the Quick start writes the handoff to a file in CI (`jq -r .handoff > handoff.txt`) and says to mask the key and attach the file, not print it.

### F7. No runbook or Ansible form, no fan-out guidance (medium)
- **Contract line:** H:13-17 gives curl and wget only; A:305 (64 concurrent downloads, `503 busy`).
- **Evidence:** Marco's step 8. `get_url` does not resume (assumed). 40 hosts × 870 MB each completes a download and each counts (`downloads: 40` on Priya's list).
- **Fix:** add to the handoff a two-line "many servers?" tip: download once to an internal share, then copy. Add a short runbook snippet to `handoff.md` (not to each handoff): `command: curl -fL -C - -O …` with `creates:` and `no_log: true`, plus `retries` for 503. Say plainly that `get_url` does not resume.

### F8. The list cannot find a customer (medium)
- **Contract line:** A:236-275 (no filter), A:111 (`note` optional).
- **Evidence:** three identical rows for the same file, differing only by id, when `note` is missing; 300+ rows in the seed.
- **Fix:** `GET /files?q=helios` (substring over name and note). Add `commands.revoke` and `commands.status` to the 201 JSON for the uploader, filled with the new id, so the revoke line is already in her ticket.

### F10. Nobody to contact (medium-high)
- **Contract line:** H:25-26 ("ask whoever sent you this"), A:88-89 and the 410/401 `next` texts.
- **Evidence:** Marco's step 9; the person running the playbook months later did not read the email.
- **Fix:** one optional environment variable, `CONTACT` (for example `support@orkes.io`), printed in the last line of every handoff and of every `/f/…` error body: "Questions: support@orkes.io, quote request req_…". The service already carries the request id for exactly this (A:47).

### F11. A new link plus an old partial file (low-medium)
- **Contract line:** A:226-228 (If-Range rules), H:23 ("run the same command again").
- **Evidence:** stock `wget -c` and `curl -C -` send no `If-Range`; a re-upload of a rebuilt artifact yields different bytes under the same file name.
- **Fix:** F1's "new link for same file" keeps the bytes identical, which removes the risk for the normal case. In addition the handoff says: "If you got a new link for a file you partly downloaded, delete the old file first, then run the command." And the 416 body (A:91) should say "if the file is already whole, check it with the verify line; delete it only if the check fails", because a finished file re-run sends a start equal to the size.

### F9. The admin key does everything and sits in CI (low, risk)
- **Contract line:** A:28, A:37 (D1 puts upload under the admin key).
- **Evidence:** CI holds a key that can also list every customer and revoke every link.
- **Fix:** no new feature for v1; write it in the decision log as a known risk and keep `ADMIN_KEY` out of build logs (F6).

## What works and should stay

- URL ends in the file name: the right name lands with no flags (T:63).
- 410 and 401 texts say what to do, and wget shows the reason phrase (T:82-83, 107).
- `-f` on the customer command means no error page is saved as a zip (T:100-101).
- Revoke echoes name and note (T:115-124).
- The 401 text "check you copied the whole key … 46 characters" fits the line-wrap failure in F2.
