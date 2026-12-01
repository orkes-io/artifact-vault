//! J2: the pasted command saves the exact file under its real name; headers; counting; memory.
mod common;
use common::*;

fn pct_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut o = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() + 0 && i + 2 <= b.len() - 1 {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                o.push(v);
                i += 3;
                continue;
            }
        }
        o.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&o).to_string()
}
fn cd_name(cd: &str) -> Option<String> {
    cd.split(';').map(|p| p.trim()).find_map(|p| p.strip_prefix("filename*=UTF-8''").map(pct_decode))
}

#[tokio::test(flavor = "multi_thread")]
async fn pasted_command_saves_exact_file() {
    let s = Server::start(Opts::default());
    let name = "orkes-conductor-5.6.3.zip";
    let r = s.upload(UploadReq::new(name, mib(3)).ttl("30d")).await;
    assert_eq!(r.status, 201, "{}", r.body);
    let key = r.api_key();
    let handoff = r.s("handoff");
    let url = r.s("url");
    let find = |p: &str| handoff.lines().map(|l| l.trim()).find(|l| l.starts_with(p)).map(|l| l.to_string());
    let verify = handoff.lines().map(|l| l.trim()).find(|l| l.starts_with("echo") && l.contains("sha256sum -c")).map(|l| l.to_string());
    let mut ran = 0;
    let check = |sb: &Sandbox| {
        assert_eq!(sb.files(), vec![name.to_string()], "files on disk");
        assert!(sb.files().iter().all(|f| !f.contains(&key)));
        let got = std::fs::read(sb.path(name)).unwrap();
        assert_eq!(sha256_hex(&got), r.client_sha256);
    };
    if have("curl") {
        let sb = Sandbox::new();
        let (code, out) = sb.run(&find("curl").expect("curl line in handoff"));
        assert_eq!(code, 0, "curl handoff: {out}");
        check(&sb);
        if have("sha256sum") {
            let (c, o) = sb.run(&verify.clone().expect("verify line"));
            assert_eq!(c, 0, "{o}");
            assert!(o.contains("OK"), "{o}");
        }
        let sb2 = Sandbox::new();
        let (code, out) = sb2.run(&format!("curl -fsS -O -u 'x:{key}' '{url}'"));
        assert_eq!(code, 0, "curl -O basic: {out}");
        check(&sb2);
        ran += 1;
    }
    if have("wget") {
        let sb = Sandbox::new();
        let (code, out) = sb.run(&find("wget").expect("wget line in handoff"));
        assert_eq!(code, 0, "wget handoff: {out}");
        check(&sb);
        let sb2 = Sandbox::new();
        let (code, out) = sb2.run(&format!("wget -q --user=x --password='{key}' '{url}'"));
        assert_eq!(code, 0, "wget basic: {out}");
        check(&sb2);
        ran += 1;
    }
    println!("j2 pasted ok (tools run: {ran})");
}

#[tokio::test(flavor = "multi_thread")]
async fn headers_and_awkward_names() {
    let s = Server::start(Opts::seed("named"));
    for id in ["EdgEutf8", "EdgEquot", "EdgEZero"] {
        let key = s.seed_keys[id].clone();
        let resp = s.get(&format!("/f/{id}"), KeyForm::Header(&key)).await;
        assert_eq!(resp.status().as_u16(), 200, "{id}");
        let h = resp.headers().clone();
        assert_eq!(h.get_all("content-disposition").iter().count(), 1, "{id}");
        assert_eq!(h["accept-ranges"], "bytes");
        let cl: usize = h["content-length"].to_str().unwrap().parse().unwrap();
        let sha = h["x-checksum-sha256"].to_str().unwrap().to_string();
        let cd = h["content-disposition"].to_str().unwrap().to_string();
        let body = resp.bytes().await.unwrap();
        assert_eq!(cl, body.len(), "{id}");
        assert_eq!(sha, sha256_hex(&body), "{id}");
        let want = match id {
            "EdgEutf8" => "Orkes Conductor – notes de version 4.1.0 (été).pdf",
            "EdgEquot" => "conductor \"patched\" build;v2.jar",
            _ => "empty-placeholder.txt",
        };
        assert_eq!(cd_name(&cd).as_deref(), Some(want), "{id}: {cd}");
        assert!(!cd.contains('\n') && !cd.contains('\r'));
    }
    // upload with an awkward filename: no header injection, name round-trips
    let s2 = Server::start(Opts::default());
    let r = s2.upload(UploadReq::new("we\"ird;name.bin", 1024)).await;
    assert_eq!(r.status, 201, "{}", r.body);
    let resp = s2.get(&r.path(), KeyForm::Header(&r.api_key())).await;
    assert_eq!(resp.status().as_u16(), 200);
    let cd = resp.headers()["content-disposition"].to_str().unwrap().to_string();
    assert_eq!(resp.headers().get_all("content-disposition").iter().count(), 1);
    assert_eq!(cd_name(&cd), Some(r.s("name")), "{cd}");
    assert!(resp.headers().keys().all(|k| !k.as_str().contains("ird")));
    // all three key forms work
    for kf in [KeyForm::Header(&r.api_key()), KeyForm::Basic(&r.api_key()), KeyForm::Query(&r.api_key())] {
        assert_eq!(s2.get(&r.path(), kf).await.status().as_u16(), 200);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn completed_download_counted_once() {
    let s = Server::start(Opts::default());
    let r = s.upload(UploadReq::new("one.bin", mib(1))).await;
    let id = r.id();
    assert_eq!(s.download_count(&id).await, 0);
    let d = s.get(&r.path(), KeyForm::Header(&r.api_key())).await;
    assert_eq!(d.bytes().await.unwrap().len() as u64, mib(1));
    let st = s.wait_stats(5, |v| v["downloads"][&id].as_u64() == Some(1)).await;
    assert_eq!(st["downloads"][&id].as_u64(), Some(1), "{st}");
    tokio::time::sleep(std::time::Duration::from_millis(1000)).await;
    assert_eq!(s.download_count(&id).await, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_downloads_stay_in_memory_bounds() {
    let s = Server::start(Opts::default());
    let len = if big() { 1u64 << 30 } else { mib(64) };
    let r = s.upload(UploadReq::new("large.bin", len)).await;
    assert_eq!(r.status, 201, "{}", r.body);
    let rss = s.rss_sampler();
    let mut tasks = Vec::new();
    for _ in 0..20 {
        let (url, key, c) = (s.url(&r.path()), r.api_key(), s.client.clone());
        tasks.push(tokio::spawn(async move {
            let mut resp = c.get(&url).header("X-Api-Key", key).send().await.unwrap();
            assert_eq!(resp.status().as_u16(), 200);
            let mut h = <sha2::Sha256 as sha2::Digest>::new();
            let mut n = 0u64;
            while let Some(ch) = resp.chunk().await.unwrap() {
                sha2::Digest::update(&mut h, &ch);
                n += ch.len() as u64;
            }
            (n, hex::encode(sha2::Digest::finalize(h)))
        }));
    }
    for t in tasks {
        let (n, h) = t.await.unwrap();
        assert_eq!(n, len);
        assert_eq!(h, r.client_sha256);
    }
    let peak = rss.finish();
    println!("20 concurrent downloads, peak rss {peak:.1} MiB");
    assert!(peak < 128.0, "peak RSS {peak} MiB");
}
