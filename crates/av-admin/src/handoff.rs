//! The pasteable handoff text. Pure, no I/O. The note and any `?api_key=` form never appear here.

use crate::util::{fmt_utc_minutes, host_of, pct_encode_segment, sh_quote, size_human};
use chrono::{DateTime, Utc};

pub struct HandoffInput<'a> {
    pub base_url: &'a str,
    pub id: &'a str,
    pub name: &'a str,
    pub size: u64,
    pub sha256: &'a str,
    pub api_key: &'a str,
    pub expires_at: &'a DateTime<Utc>,
}

pub struct Handoff {
    pub url: String,
    pub short_url: String,
    pub curl: String,
    pub wget: String,
    pub verify: String,
    pub netrc: String,
    pub text: String,
}

pub fn build(i: &HandoffInput<'_>) -> Handoff {
    let base = i.base_url.trim_end_matches('/');
    let short_url = format!("{}/f/{}", base, i.id);
    let url = format!("{}/{}", short_url, pct_encode_segment(i.name));
    let hdr = format!("\"X-Api-Key: {}\"", i.api_key);
    let curl = format!("curl -fL -C - -O -H {} {}", hdr, url);
    let wget = format!("wget -c --header {} {}", hdr, url);
    let verify_arg = sh_quote(&format!("{}  {}", i.sha256, i.name));
    let verify = format!("echo {} | sha256sum -c -", verify_arg);
    let verify_mac = format!("echo {} | shasum -a 256 -c -", verify_arg);
    let netrc = format!(
        "umask 077; cat >> ~/.netrc <<'EOF'\nmachine {} login key password {}\nEOF",
        host_of(base),
        i.api_key
    );
    let size = size_human(i.size);
    let text = format!(
        "Orkes has shared a file with you: {name} ({size})\n\
The link works until {exp}.\n\
\n\
Download with curl:\n  {curl}\n\
\n\
Or with wget:\n  {wget}\n\
\n\
Then check the file (prints \"OK\" for the file):\n  {verify}\n  (macOS: {verify_mac})\n\
\n\
To keep the key out of your shell history and process list, put it in ~/.netrc once:\n\
{netrc_indented}\n\
  Then run, without any key on the command line:\n\
  wget -c {url}\n\
  curl -fL -C - -O --netrc {url}\n\
Or read it without echo: read -rs AV_KEY, then use \"X-Api-Key: $AV_KEY\" in the header.\n\
\n\
If the download stops, run the same command again: it continues where it stopped.\n\
If it fails: 401 = the key was not copied whole; 410 = the link expired or was\n\
withdrawn; 503 = busy, try again in a minute. For 410, ask whoever sent you this\n\
for a new link.\n\
The key opens this one file only. Treat it like a password.\n",
        name = i.name,
        size = size,
        exp = fmt_utc_minutes(i.expires_at),
        curl = curl,
        wget = wget,
        verify = verify,
        verify_mac = verify_mac,
        netrc_indented = netrc.lines().map(|l| format!("  {}", l)).collect::<Vec<_>>().join("\n"),
        url = url,
    );
    Handoff { url, short_url, curl, wget, verify, netrc, text }
}
