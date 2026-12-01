# api-contract: design notes and decision log

Inputs: `product/research/users-alternatives/research.md` (R), `product/technical.md` (T), board lessons from `bar-journeys`. Nothing is built, so nothing was run; the transcripts are written from the tools' documented behaviour, cited in R. No web fetch this round (the earlier lens found only github.com reachable).

## Decisions and the evidence for each

| # | Decision | Evidence | In the request? |
|---|---|---|---|
| D1 | `POST /files` needs `X-Admin-Key` | An open upload makes the Orkes domain an anonymous file host paid from Orkes egress (T cost: egress is the dominant cost). The request protects listing, a lesser act. | **Conflicts** with acceptance item 1's literal command. Posted for the lead. |
| D2 | Canonical URL ends in the filename; `/f/{id}` still works | R pain 2; curl rejects `-J` with `-C -`; wget names files from the path | Additive |
| D3 | Handoff commands use the path name, not `-OJ`/`--content-disposition` | Same as D2. Departs from the charter's wording on purpose. | — |
| D4 | `curl -f`, not `--fail-with-body`, in the handoff; status legend in the handoff text | `--fail-with-body` needs curl 7.76; RHEL 7/8 ship 7.29/7.61 | — |
| D5 | Download errors: text/plain, 3 lines; admin errors: JSON; both with `X-Error-Code` | R §6.5: recipients read terminals; uploaders use jq | Request gives status codes only |
| D6 | HTTP/1.1 reason phrase = the first sentence of the error | wget prints only `ERROR <code>: <reason>` and drops the body (R pain 3) | — |
| D7 | Basic auth (key as password) + `WWW-Authenticate` on 401 | R Y6, pain 4: `.netrc` keeps keys out of argv and history; browsers then prompt | Additive |
| D8 | TTL: bare integer = days; `s/m/h/d` suffixes; 60 s to 365 d | T acceptance note 2: expiry otherwise untestable in under a day | Request says days, default 30, max 365: kept |
| D9 | Wrong key on an expired/revoked link → 401; throttled SSM → 503 never 401 | T §2 (state shown only to key holders); R Y9 | — |
| D10 | Count a download only when the last byte is served | T §2 ledger; R pain 5 | Request asks for a count |
| D11 | `GET /files?all=1` for expired/revoked | T §3 ("what did I revoke?") | Additive |
| D12 | `note` field at upload, shown only to admins | bar-journeys seed: 36 identical rows for one artifact | Additive |
| D13 | Startup reports all config errors at once; exit 2 config, 3 AWS | Principle 4 (forgiving); T acceptance note 4 | Request: env-only, four vars: kept |
| D14 | `ADMIN_KEY` ≥ 16 chars | T §7 | — |
| D15 | Revoke keeps bytes 7 days (`bytes_deleted_after`) | T §6; principle 12 | — |

## Said no

`GET /files/{id}`; expiry extension; several keys per file; per-link download caps; `Repr-Digest`; text/plain upload response; JSON download errors; `?refresh=1`; rate limiting download keys; any query-form command in generated text.

## Open for the lead

1. D1 (admin key on upload) against acceptance item 1.
2. `url` in the upload response now carries the filename. The acceptance check that compares `url` to `http://localhost:8080/f/xK3mQ` must accept either `url` or `short_url`.
3. Acceptance item 2's command (`curl -H … -o out.zip`) writes an error body into `out.zip` and exits 0 on 401/410. The bar should use `-f` or check the status code.
