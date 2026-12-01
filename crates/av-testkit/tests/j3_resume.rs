//! J3: an interrupted download resumes with 206, wastes at most 1 MiB, and is counted once.
mod common;
use common::*;
use std::time::Duration;

#[tokio::test(flavor = "multi_thread")]
async fn interrupted_download_resumes() {
    let s = Server::start(Opts::default());
    let len = mib(20);
    let r = s.upload(UploadReq::new("resume.bin", len)).await;
    assert_eq!(r.status, 201, "{}", r.body);
    let (id, key, path) = (r.id(), r.api_key(), r.path());
    let cut = (len as f64 * 0.7) as usize;
    let (st, _h, mut got) = raw_get_partial(s.port, &path, &[("X-Api-Key", &key)], cut);
    assert_eq!(st, 200);
    assert_eq!(got.len(), cut);
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(s.download_count(&id).await, 0, "abandoned attempt must add 0");
    let resp = s.get_range(&path, &key, &format!("bytes={cut}-")).await;
    assert_eq!(resp.status().as_u16(), 206);
    let cr = resp.headers()["content-range"].to_str().unwrap().to_string();
    assert!(cr.starts_with(&format!("bytes {cut}-")), "{cr}");
    let rest = resp.bytes().await.unwrap();
    let total_sent = got.len() + rest.len();
    assert!(total_sent as u64 <= len + mib(1), "sent {total_sent}");
    got.extend_from_slice(&rest);
    assert_eq!(got.len() as u64, len);
    assert_eq!(sha256_hex(&got), r.client_sha256);
    let stt = s.wait_stats(5, |v| v["downloads"][&id].as_u64() == Some(1)).await;
    assert_eq!(stt["downloads"][&id].as_u64(), Some(1), "{stt}");
    tokio::time::sleep(Duration::from_millis(1000)).await;
    assert_eq!(s.download_count(&id).await, 1);
    println!("j3 resume ok");
}

#[tokio::test(flavor = "multi_thread")]
async fn curl_killed_then_resumed() {
    if !have("curl") {
        return;
    }
    let s = Server::start(Opts::default());
    let len = mib(8);
    let r = s.upload(UploadReq::new("curl-resume.bin", len)).await;
    let (id, key, url) = (r.id(), r.api_key(), r.s("url"));
    let sb = Sandbox::new();
    let mut child = std::process::Command::new("curl")
        .args(["-fsS", "--limit-rate", "2M", "-O", "-H", &format!("X-Api-Key: {key}"), &url])
        .current_dir(sb.dir.path())
        .env("HOME", sb.home.path())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let f = sb.path("curl-resume.bin");
    let t0 = std::time::Instant::now();
    loop {
        let n = std::fs::metadata(&f).map(|m| m.len()).unwrap_or(0);
        if n >= len * 6 / 10 || t0.elapsed() > Duration::from_secs(30) {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = child.kill();
    let _ = child.wait();
    let partial = std::fs::metadata(&f).map(|m| m.len()).unwrap_or(0);
    assert!(partial > 0 && partial < len, "partial {partial}");
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(s.download_count(&id).await, 0);
    let (code, out) = sb.run(&format!("curl -fsS -C - -O -H 'X-Api-Key: {key}' '{url}'"));
    assert_eq!(code, 0, "{out}");
    assert_eq!(sha256_hex(&std::fs::read(&f).unwrap()), r.client_sha256);
    let st = s.wait_stats(5, |v| v["downloads"][&id].as_u64() == Some(1)).await;
    assert_eq!(st["downloads"][&id].as_u64(), Some(1), "{st}");
}

#[tokio::test(flavor = "multi_thread")]
async fn unsatisfiable_ranges_are_416() {
    let s = Server::start(Opts::seed("named"));
    let r = s.upload(UploadReq::new("small.bin", mib(1))).await;
    let (id, key, path) = (r.id(), r.api_key(), r.path());
    for range in [format!("bytes={}-", mib(1)), "bytes=999999999-".to_string()] {
        let resp = s.get_range(&path, &key, &range).await;
        assert_eq!(resp.status().as_u16(), 416, "{range}");
        assert_eq!(resp.headers()["content-range"], format!("bytes */{}", mib(1)).as_str());
    }
    // last byte range is satisfiable
    let resp = s.get_range(&path, &key, &format!("bytes={}-", mib(1) - 1)).await;
    assert_eq!(resp.status().as_u16(), 206);
    assert_eq!(resp.bytes().await.unwrap().len(), 1);
    // empty file: every range is 416, a plain GET is an empty 200
    let ek = s.seed_keys["EdgEZero"].clone();
    for range in ["bytes=0-", "bytes=0-0", "bytes=1-"] {
        let resp = s.get_range("/f/EdgEZero", &ek, range).await;
        assert_eq!(resp.status().as_u16(), 416, "empty {range}");
    }
    let resp = s.get("/f/EdgEZero", KeyForm::Header(&ek)).await;
    assert_eq!(resp.status().as_u16(), 200);
    assert_eq!(resp.bytes().await.unwrap().len(), 0);
    // 416s and the abandoned/partial reads never count: only the last-byte 206 above (1 byte tail) may
    tokio::time::sleep(Duration::from_millis(1000)).await;
    assert!(s.download_count(&id).await <= 1);
}
