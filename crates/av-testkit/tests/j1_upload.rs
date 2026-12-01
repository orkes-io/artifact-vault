//! J1: one upload returns everything needed to hand the file off; bad requests store nothing.
mod common;
use common::*;
use std::io::Write;
use std::net::TcpStream;
use std::time::Duration;

#[tokio::test(flavor = "multi_thread")]
async fn upload_returns_full_handoff() {
    let s = Server::start(Opts::default());
    let before = chrono::Utc::now();
    let r = s.upload(UploadReq::new("orkes-conductor-5.6.3.zip", mib(8)).ttl("30d").note("Helios Bank; ticket 4711")).await;
    assert_eq!(r.status, 201, "body: {}", r.body);
    let id = r.id();
    assert_eq!(id.len(), 8);
    assert!(r.s("url").ends_with(&format!("/f/{id}/orkes-conductor-5.6.3.zip")), "url {}", r.s("url"));
    assert!(r.api_key().starts_with("ak_"));
    assert_eq!(r.json["size"].as_u64(), Some(mib(8)));
    assert_eq!(r.s("sha256"), r.client_sha256);
    assert_eq!(r.s("note"), "Helios Bank; ticket 4711");
    let exp = chrono::DateTime::parse_from_rfc3339(&r.s("expires_at")).expect("expires_at");
    let want = before + chrono::Duration::days(30);
    assert!((exp.timestamp() - want.timestamp()).abs() <= 60, "expires {exp} want {want}");
    let h = r.s("handoff");
    assert!(h.contains("curl") && h.contains("wget"), "no download command:\n{h}");
    assert!(h.contains("sha256sum"), "no verify command:\n{h}");
    assert!(h.contains("netrc"), "no key-out-of-history form:\n{h}");
    assert!(h.contains(&r.s("sha256")));
    // a download started at once succeeds
    let d = s.get(&r.path(), KeyForm::Header(&r.api_key())).await;
    assert_eq!(d.status().as_u16(), 200);
    let body = d.bytes().await.unwrap();
    assert_eq!(sha256_hex(&body), r.client_sha256);
    println!("j1 handoff ok");
}

#[tokio::test(flavor = "multi_thread")]
async fn refused_uploads_store_nothing() {
    let s = Server::start(Opts::default());
    let r = s.upload(UploadReq::new("a.bin", 256 << 10).without_admin_key()).await;
    assert_eq!(r.status, 401, "{}", r.body);
    for ttl in ["0", "59s", "366", "abc"] {
        let r = s.upload(UploadReq::new("a.bin", 256 << 10).ttl(ttl)).await;
        assert_eq!(r.status, 400, "ttl {ttl}: {}", r.body);
        assert!(
            r.body.contains("60") && r.body.contains("365"),
            "ttl {ttl} body must name the allowed range: {}",
            r.body
        );
    }
    let st = s.stats().await;
    assert_eq!(st["uploads_begun"].as_u64(), Some(0), "{st}");
    assert_eq!(st["links"].as_u64(), Some(0));
    assert_eq!(st["objects"].as_u64(), Some(0));
    println!("j1 refused ok");
}

#[tokio::test(flavor = "multi_thread")]
async fn dropped_upload_leaves_no_link() {
    let s = Server::start(Opts::default());
    let total = mib(8) as usize;
    let boundary = "XBOUNDARYX";
    let head = format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"cut.bin\"\r\nContent-Type: application/octet-stream\r\n\r\n");
    let tail = format!("\r\n--{boundary}--\r\n");
    let len = head.len() + total + tail.len();
    {
        let mut c = TcpStream::connect(("127.0.0.1", s.port)).unwrap();
        let req = format!(
            "POST /files HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Admin-Key: {}\r\nContent-Type: multipart/form-data; boundary={boundary}\r\nContent-Length: {len}\r\n\r\n{head}",
            s.admin_key
        );
        c.write_all(req.as_bytes()).unwrap();
        let chunk = vec![7u8; 1 << 20];
        for _ in 0..3 {
            c.write_all(&chunk).unwrap();
        }
        std::thread::sleep(Duration::from_millis(300));
    } // dropped halfway
    let st = s.wait_stats(10, |v| {
        let b = v["uploads_begun"].as_u64().unwrap_or(0);
        b == v["uploads_aborted"].as_u64().unwrap_or(0) + v["uploads_finished"].as_u64().unwrap_or(0)
    })
    .await;
    assert_eq!(st["links"].as_u64(), Some(0), "{st}");
    assert_eq!(st["objects"].as_u64(), Some(0), "{st}");
    assert_eq!(st["uploads_finished"].as_u64(), Some(0), "{st}");
    let h = s.get("/health", KeyForm::None).await;
    assert_eq!(h.status().as_u16(), 200);
    println!("j1 dropped ok");
}

#[tokio::test(flavor = "multi_thread")]
async fn upload_time_and_memory_bounds() {
    let s = Server::start(Opts::default());
    let (len, limit) = if big() { (1u64 << 30, 3.0) } else { (mib(100), 2.0) };
    let rss = s.rss_sampler();
    let r = s.upload(UploadReq::new("big.bin", len).ttl("30d")).await;
    let peak = rss.finish();
    assert_eq!(r.status, 201, "{}", r.body);
    assert_eq!(r.s("sha256"), r.client_sha256);
    println!("last byte to 201: {:?}, elapsed {:?}, peak rss {peak:.1} MiB", r.last_byte_to_response, r.elapsed);
    assert!(r.last_byte_to_response.as_secs_f64() <= limit, "last byte to 201 took {:?}", r.last_byte_to_response);
    assert!(peak < 128.0, "peak RSS {peak} MiB");
}
