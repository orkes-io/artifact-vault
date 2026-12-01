//! Shared harness for the journey tests: drives the real `av-testserver` child process over HTTP.
//! Not every test file uses every helper.
#![allow(dead_code)]

use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const ADMIN_KEY: &str = "test-admin-key-0123456789abcdef";

/// Test scale: full size only with AV_TEST_BIG=1.
pub fn big() -> bool {
    std::env::var("AV_TEST_BIG").is_ok()
}
pub fn mib(n: u64) -> u64 {
    n << 20
}

/// True when `tool` is installed. A missing tool prints `SKIP <tool>` and the test returns.
pub fn have(tool: &str) -> bool {
    let ok = Command::new("sh")
        .arg("-c")
        .arg(format!("command -v {tool} >/dev/null 2>&1"))
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if !ok {
        println!("SKIP {tool}");
    }
    ok
}

#[derive(Clone, Default)]
pub struct Opts {
    /// `none|named|full` (default none)
    pub seed: Option<String>,
    pub seed_cap: Option<u64>,
    pub seed_big_cap: Option<u64>,
    pub admin_key: Option<String>,
    pub extra_env: Vec<(String, String)>,
}
impl Opts {
    pub fn seed(mode: &str) -> Opts {
        Opts { seed: Some(mode.into()), ..Default::default() }
    }
}

pub struct Server {
    pub child: Child,
    pub base: String,
    pub port: u16,
    pub admin_key: String,
    pub out: Arc<Mutex<String>>,
    pub started: Instant,
    pub first_listen: Duration,
    pub client: reqwest::Client,
    /// Seed keys (id -> api_key), parsed in this process only.
    pub seed_keys: HashMap<String, String>,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn testserver_path() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_av-testserver"))
}

fn pump<R: Read + Send + 'static>(mut r: R, buf: Arc<Mutex<String>>, tx: Option<std::sync::mpsc::Sender<String>>) {
    std::thread::spawn(move || {
        let mut chunk = [0u8; 8192];
        let mut line = String::new();
        loop {
            match r.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let s = String::from_utf8_lossy(&chunk[..n]).to_string();
                    buf.lock().unwrap().push_str(&s);
                    if let Some(tx) = &tx {
                        line.push_str(&s);
                        while let Some(i) = line.find('\n') {
                            let l: String = line.drain(..=i).collect();
                            let _ = tx.send(l.trim_end().to_string());
                        }
                    }
                }
            }
        }
    });
}

impl Server {
    pub fn start(opts: Opts) -> Server {
        let admin_key = opts.admin_key.clone().unwrap_or_else(|| ADMIN_KEY.to_string());
        let mut cmd = Command::new(testserver_path());
        cmd.env("ADMIN_KEY", &admin_key)
            .env("AV_SEED", opts.seed.clone().unwrap_or_else(|| "none".into()))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(c) = opts.seed_cap {
            cmd.env("AV_SEED_CAP", c.to_string());
        }
        if let Some(c) = opts.seed_big_cap {
            cmd.env("AV_SEED_BIG_CAP", c.to_string());
        }
        for (k, v) in &opts.extra_env {
            cmd.env(k, v);
        }
        let started = Instant::now();
        let mut child = cmd.spawn().expect("spawn av-testserver");
        let out = Arc::new(Mutex::new(String::new()));
        let (tx, rx) = std::sync::mpsc::channel();
        pump(child.stdout.take().unwrap(), out.clone(), Some(tx));
        pump(child.stderr.take().unwrap(), out.clone(), None);
        let deadline = Duration::from_secs(10);
        let base = loop {
            match rx.recv_timeout(deadline) {
                Ok(l) => {
                    if let Some(u) = l.strip_prefix("LISTENING ") {
                        break u.trim().to_string();
                    }
                }
                Err(_) => {
                    let _ = child.kill();
                    panic!("av-testserver did not print LISTENING; output:\n{}", out.lock().unwrap());
                }
            }
        };
        let first_listen = started.elapsed();
        let port: u16 = base.rsplit(':').next().unwrap().parse().unwrap();
        let client = reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).build().unwrap();
        let seed_keys = if opts.seed.as_deref().map_or(false, |s| s != "none") { load_seed_keys() } else { HashMap::new() };
        Server { child, base, port, admin_key, out, started, first_listen, client, seed_keys }
    }

    pub fn pid(&self) -> u32 {
        self.child.id()
    }
    pub fn url(&self, path: &str) -> String {
        format!("{}{}", self.base, path)
    }
    /// Everything the child wrote to stdout and stderr so far.
    pub fn captured_output(&self) -> String {
        self.out.lock().unwrap().clone()
    }

    // ---- HTTP helpers --------------------------------------------------------------------
    pub async fn get(&self, path: &str, key: KeyForm<'_>) -> reqwest::Response {
        self.request(reqwest::Method::GET, path, key, &[]).await
    }
    pub async fn request(&self, method: reqwest::Method, path: &str, key: KeyForm<'_>, headers: &[(&str, &str)]) -> reqwest::Response {
        let mut url = self.url(path);
        if let KeyForm::Query(k) = key {
            url.push(if url.contains('?') { '&' } else { '?' });
            url.push_str(&format!("api_key={k}"));
        }
        let mut rb = self.client.request(method, &url);
        match key {
            KeyForm::Header(k) => rb = rb.header("X-Api-Key", k),
            KeyForm::Basic(k) => rb = rb.basic_auth("artifact-vault", Some(k)),
            KeyForm::Query(_) => {}
            KeyForm::None => {}
        }
        for (k, v) in headers {
            rb = rb.header(*k, *v);
        }
        rb.send().await.expect("request failed")
    }
    pub async fn get_range(&self, path: &str, key: &str, range: &str) -> reqwest::Response {
        self.request(reqwest::Method::GET, path, KeyForm::Header(key), &[("Range", range)]).await
    }
    pub async fn delete(&self, id: &str, admin_key: Option<&str>) -> reqwest::Response {
        let mut rb = self.client.delete(self.url(&format!("/files/{id}")));
        if let Some(k) = admin_key {
            rb = rb.header("X-Admin-Key", k);
        }
        rb.send().await.unwrap()
    }

    /// Streamed multipart upload. `ttl`/`name`/`note` go as text parts before `file`.
    pub async fn upload(&self, r: UploadReq) -> UploadResult {
        let start = Instant::now();
        let hash = Arc::new(Mutex::new(Sha256::new()));
        let h2 = hash.clone();
        let upload_finished = Arc::new(Mutex::new(None));
        let upload_finished2 = upload_finished.clone();
        let (seed, len) = (r.seed, r.len);
        let stream = futures::stream::unfold(0u64, move |pos| {
            let h = h2.clone();
            let upload_finished2 = upload_finished2.clone();
            async move {
                if pos >= len {
                    *upload_finished2.lock().unwrap() = Some(Instant::now());
                    return None;
                }
                let n = (1u64 << 20).min(len - pos);
                let chunk = gen_block(seed, pos, n as usize);
                h.lock().unwrap().update(&chunk);
                if pos % (64 << 20) == 0 {
                    tokio::task::yield_now().await;
                }
                Some((Ok::<_, std::io::Error>(bytes::Bytes::from(chunk)), pos + n))
            }
        });
        let mut form = reqwest::multipart::Form::new();
        if let Some(t) = &r.ttl {
            form = form.text("ttl", t.clone());
        }
        if let Some(n) = &r.name_field {
            form = form.text("name", n.clone());
        }
        if let Some(n) = &r.note {
            form = form.text("note", n.clone());
        }
        let part = reqwest::multipart::Part::stream_with_length(reqwest::Body::wrap_stream(stream), len).file_name(r.filename.clone());
        form = form.part("file", part);
        let mut rb = self.client.post(self.url("/files")).multipart(form);
        if let Some(k) = r.admin_key.as_deref().or(if r.no_admin_key { None } else { Some(self.admin_key.as_str()) }) {
            rb = rb.header("X-Admin-Key", k);
        }
        let resp = rb.send().await.expect("upload request failed");
        let sent_done = Instant::now();
        let status = resp.status().as_u16();
        let body = resp.text().await.unwrap_or_default();
        let json = serde_json::from_str(&body).unwrap_or(serde_json::Value::Null);
        let sha256 = hex::encode(hash.lock().unwrap().clone().finalize());
        let last_byte_to_response = sent_done.saturating_duration_since(
            upload_finished.lock().unwrap().unwrap_or(sent_done),
        );
        UploadResult {
            status,
            body,
            json,
            client_sha256: sha256,
            elapsed: start.elapsed(),
            last_byte_to_response,
            // Retain the initial helper name for test authors already using it.
            total_after_send: last_byte_to_response,
            size: len,
        }
    }

    // ---- test-control routes -------------------------------------------------------------
    pub async fn stats(&self) -> serde_json::Value {
        self.client.get(self.url("/__test/stats")).send().await.unwrap().json().await.unwrap()
    }
    pub async fn dump(&self) -> serde_json::Value {
        self.client.get(self.url("/__test/dump")).send().await.unwrap().json().await.unwrap()
    }
    pub async fn dump_text(&self) -> String {
        self.client.get(self.url("/__test/dump")).send().await.unwrap().text().await.unwrap()
    }
    pub async fn advance(&self, secs: i64) {
        let r = self.client.post(self.url(&format!("/__test/advance?secs={secs}"))).send().await.unwrap();
        assert!(r.status().is_success(), "advance failed");
    }
    /// `query` is the raw query string after `/__test/fault?`, e.g. `target=links&kind=throttle&count=1`.
    pub async fn fault(&self, query: &str) {
        let r = self.client.post(self.url(&format!("/__test/fault?{query}"))).send().await.unwrap();
        assert!(r.status().is_success(), "fault failed: {}", r.status());
    }
    pub async fn clear_faults(&self) {
        self.fault("kind=off").await;
    }
    /// Poll `/__test/stats` until `f` is true (≤ `secs`). Returns the last snapshot.
    pub async fn wait_stats<F: Fn(&serde_json::Value) -> bool>(&self, secs: u64, f: F) -> serde_json::Value {
        let end = Instant::now() + Duration::from_secs(secs);
        loop {
            let s = self.stats().await;
            if f(&s) || Instant::now() > end {
                return s;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
    /// Completed-download count for an id from `/__test/stats` (`per-id counts`).
    pub async fn download_count(&self, id: &str) -> u64 {
        let s = self.stats().await;
        for k in ["downloads", "download_counts", "per_id", "per_id_counts"] {
            if let Some(n) = s.get(k).and_then(|m| m.get(id)).and_then(|v| v.as_u64()) {
                return n;
            }
        }
        0
    }

    /// Sample peak RSS (KiB) of the child every 50 ms until the returned handle is stopped.
    pub fn rss_sampler(&self) -> RssSampler {
        RssSampler::start(self.pid())
    }
}

pub enum KeyForm<'a> {
    Header(&'a str),
    Basic(&'a str),
    Query(&'a str),
    None,
}

#[derive(Clone)]
pub struct UploadReq {
    pub filename: String,
    pub len: u64,
    pub seed: u64,
    pub ttl: Option<String>,
    pub name_field: Option<String>,
    pub note: Option<String>,
    pub admin_key: Option<String>,
    pub no_admin_key: bool,
}
impl UploadReq {
    pub fn new(filename: &str, len: u64) -> UploadReq {
        UploadReq { filename: filename.into(), len, seed: 7, ttl: None, name_field: None, note: None, admin_key: None, no_admin_key: false }
    }
    pub fn ttl(mut self, t: &str) -> Self {
        self.ttl = Some(t.into());
        self
    }
    pub fn note(mut self, n: &str) -> Self {
        self.note = Some(n.into());
        self
    }
    pub fn seed(mut self, s: u64) -> Self {
        self.seed = s;
        self
    }
    pub fn without_admin_key(mut self) -> Self {
        self.no_admin_key = true;
        self
    }
    pub fn admin_key(mut self, k: &str) -> Self {
        self.admin_key = Some(k.into());
        self
    }
}

pub struct UploadResult {
    pub status: u16,
    pub body: String,
    pub json: serde_json::Value,
    pub client_sha256: String,
    /// Whole request, start to response.
    pub elapsed: Duration,
    /// Time from the stream's final poll to the HTTP response becoming available.
    pub last_byte_to_response: Duration,
    /// Compatibility alias for `last_byte_to_response`.
    pub total_after_send: Duration,
    pub size: u64,
}
impl UploadResult {
    pub fn s(&self, k: &str) -> String {
        self.json.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string()
    }
    pub fn id(&self) -> String {
        self.s("id")
    }
    pub fn api_key(&self) -> String {
        self.s("api_key")
    }
    /// Path part of `url` (`/f/{id}/{name}`).
    pub fn path(&self) -> String {
        let u = self.s("url");
        match u.find("/f/") {
            Some(i) => u[i..].to_string(),
            None => u,
        }
    }
}

/// Deterministic generator shared with nothing server-side: byte `i` from splitmix64(seed ^ (i/8)).
pub fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E3779B97F4A7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D049BB133111EB);
    x ^ (x >> 31)
}
pub fn gen_block(seed: u64, start: u64, n: usize) -> Vec<u8> {
    let mut v = Vec::with_capacity(n);
    let mut i = start;
    let end = start + n as u64;
    while i < end {
        let w = splitmix64(seed ^ (i / 8)).to_le_bytes();
        let off = (i % 8) as usize;
        let take = (8 - off).min((end - i) as usize);
        v.extend_from_slice(&w[off..off + take]);
        i += take as u64;
    }
    v
}
pub fn gen_sha256(seed: u64, len: u64) -> String {
    let mut h = Sha256::new();
    let mut pos = 0;
    while pos < len {
        let n = (1u64 << 20).min(len - pos);
        h.update(gen_block(seed, pos, n as usize));
        pos += n;
    }
    hex::encode(h.finalize())
}
pub fn sha256_hex(b: &[u8]) -> String {
    hex::encode(Sha256::digest(b))
}

// ---- raw socket client (keeps the HTTP reason phrase) ---------------------------------------
pub struct RawResp {
    pub status: u16,
    pub reason: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}
impl RawResp {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).to_string()
    }
}

fn parse_head(head: &str) -> (u16, String, Vec<(String, String)>) {
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap_or("");
    let mut p = status_line.splitn(3, ' ');
    p.next();
    let status = p.next().unwrap_or("0").parse().unwrap_or(0);
    let reason = p.next().unwrap_or("").to_string();
    let headers = lines.filter_map(|l| l.split_once(':').map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))).collect();
    (status, reason, headers)
}

/// Send a GET (or other method) and read the whole response. `headers` are raw `Name: value` pairs.
pub fn raw_request(port: u16, method: &str, path: &str, headers: &[(&str, &str)]) -> RawResp {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n");
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    s.write_all(req.as_bytes()).unwrap();
    let mut raw = Vec::new();
    let _ = s.read_to_end(&mut raw);
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n").expect("no header end");
    let head = String::from_utf8_lossy(&raw[..split]).to_string();
    let (status, reason, headers) = parse_head(&head);
    let mut body = raw[split + 4..].to_vec();
    if headers.iter().any(|(k, v)| k.eq_ignore_ascii_case("transfer-encoding") && v.contains("chunked")) {
        body = dechunk(&body);
    }
    RawResp { status, reason, headers, body }
}
pub fn raw_get(port: u16, path: &str, headers: &[(&str, &str)]) -> RawResp {
    raw_request(port, "GET", path, headers)
}

fn dechunk(b: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let Some(e) = b[i..].windows(2).position(|w| w == b"\r\n") else { break };
        let n = usize::from_str_radix(String::from_utf8_lossy(&b[i..i + e]).trim(), 16).unwrap_or(0);
        i += e + 2;
        if n == 0 || i + n > b.len() {
            if n != 0 {
                out.extend_from_slice(&b[i..]);
            }
            break;
        }
        out.extend_from_slice(&b[i..i + n]);
        i += n + 2;
    }
    out
}

/// GET, read the head and then at most `limit` body bytes, then drop the connection (a cut transfer).
/// Returns (status, headers, bytes read).
pub fn raw_get_partial(port: u16, path: &str, headers: &[(&str, &str)], limit: usize) -> (u16, Vec<(String, String)>, Vec<u8>) {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
    let mut req = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n");
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    s.write_all(req.as_bytes()).unwrap();
    let mut buf = Vec::new();
    let mut chunk = vec![0u8; 64 * 1024];
    let mut head_end = None;
    loop {
        let n = s.read(&mut chunk).unwrap_or(0);
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if head_end.is_none() {
            head_end = buf.windows(4).position(|w| w == b"\r\n\r\n").map(|p| p + 4);
        }
        if let Some(h) = head_end {
            if buf.len() - h >= limit {
                break;
            }
        }
    }
    let h = head_end.unwrap_or(buf.len());
    let (status, _, hs) = parse_head(String::from_utf8_lossy(&buf[..h.saturating_sub(4)]).as_ref());
    let mut body = buf[h..].to_vec();
    body.truncate(limit);
    (status, hs, body) // socket closes on drop
}

// ---- RSS sampling ----------------------------------------------------------------------------
pub struct RssSampler {
    stop: Arc<std::sync::atomic::AtomicBool>,
    peak: Arc<std::sync::atomic::AtomicU64>,
    th: Option<std::thread::JoinHandle<()>>,
}
pub fn rss_kib(pid: u32) -> u64 {
    Command::new("ps")
        .args(["-o", "rss=", "-p", &pid.to_string()])
        .output()
        .ok()
        .and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse().ok())
        .unwrap_or(0)
}
impl RssSampler {
    pub fn start(pid: u32) -> RssSampler {
        use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
        let stop = Arc::new(AtomicBool::new(false));
        let peak = Arc::new(AtomicU64::new(rss_kib(pid)));
        let (s2, p2) = (stop.clone(), peak.clone());
        let th = std::thread::spawn(move || {
            while !s2.load(Ordering::Relaxed) {
                p2.fetch_max(rss_kib(pid), Ordering::Relaxed);
                std::thread::sleep(Duration::from_millis(50));
            }
        });
        RssSampler { stop, peak, th: Some(th) }
    }
    /// Stop sampling; returns peak RSS in MiB.
    pub fn finish(mut self) -> f64 {
        use std::sync::atomic::Ordering;
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.th.take() {
            let _ = t.join();
        }
        self.peak.load(Ordering::Relaxed) as f64 / 1024.0
    }
}

// ---- seed fixture (parent only) -------------------------------------------------------------
pub fn seed_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../product/ux/data")
}
pub fn load_seed_keys() -> HashMap<String, String> {
    let txt = std::fs::read_to_string(seed_dir().join("links.json")).expect("links.json");
    let v: serde_json::Value = serde_json::from_str(&txt).unwrap();
    v["links"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| (l["id"].as_str().unwrap().to_string(), l["api_key"].as_str().unwrap_or("").to_string()))
        .collect()
}

// ---- running handoff commands ---------------------------------------------------------------
/// Lines of the handoff text that start with `curl`, `wget` or the verify line (`echo ... | sha256sum`).
pub fn handoff_commands(handoff: &str) -> Vec<String> {
    handoff
        .lines()
        .map(|l| l.trim().trim_start_matches("$ ").to_string())
        .filter(|l| l.starts_with("curl") || l.starts_with("wget") || l.contains("sha256sum") || l.contains("shasum"))
        .collect()
}
pub struct Sandbox {
    pub dir: tempfile::TempDir,
    pub home: tempfile::TempDir,
}
impl Sandbox {
    pub fn new() -> Sandbox {
        Sandbox { dir: tempfile::tempdir().unwrap(), home: tempfile::tempdir().unwrap() }
    }
    /// Run `cmd` with `sh -c` in the fresh dir and temp HOME. Returns (exit code, stdout+stderr).
    pub fn run(&self, cmd: &str) -> (i32, String) {
        let o = Command::new("sh")
            .arg("-c")
            .arg(cmd)
            .current_dir(self.dir.path())
            .env("HOME", self.home.path())
            .env_remove("http_proxy")
            .env_remove("https_proxy")
            .env_remove("HTTP_PROXY")
            .env_remove("HTTPS_PROXY")
            .output()
            .expect("sh");
        let mut s = String::from_utf8_lossy(&o.stdout).to_string();
        s.push_str(&String::from_utf8_lossy(&o.stderr));
        (o.status.code().unwrap_or(-1), s)
    }
    pub fn files(&self) -> Vec<String> {
        std::fs::read_dir(self.dir.path()).unwrap().filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().to_string()).collect()
    }
    pub fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }
}

/// Percentile (0..=100) of a set of durations.
pub fn percentile(mut v: Vec<Duration>, p: f64) -> Duration {
    v.sort();
    let i = (((v.len() as f64) * p / 100.0).ceil() as usize).clamp(1, v.len()) - 1;
    v[i]
}
