//! LocalStack interoperability, gated by AV_LOCALSTACK (a URL, or any value for http://localhost:4566).
//! Without the gate it prints `SKIP localstack` and passes at once.
mod common;
use common::*;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct Bin(Child);
impl Drop for Bin {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[tokio::test]
async fn localstack_happy_paths() {
    let Ok(gate) = std::env::var("AV_LOCALSTACK") else {
        println!("SKIP localstack");
        return;
    };
    let endpoint = if gate.starts_with("http") { gate } else { "http://localhost:4566".to_string() };
    let ts = std::path::PathBuf::from(env!("CARGO_BIN_EXE_av-testserver"));
    let exe = ts.parent().unwrap().join("artifact-vault");
    assert!(Command::new("cargo").args(["build", "--release", "-p", "av-app"]).status().unwrap().success());
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let bucket = format!("av-test-{}", std::process::id());
    let r = client.put(format!("{endpoint}/{bucket}")).send().await.expect("create bucket");
    assert!(r.status().is_success(), "create bucket: {}", r.status());

    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let admin = "localstack-admin-key-0123456789";
    let child = Command::new(exe)
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("AWS_REGION", "us-east-1")
        .env("S3_BUCKET", &bucket)
        .env("SSM_PREFIX", format!("/av-test/{}", std::process::id()))
        .env("ADMIN_KEY", admin)
        .env("AWS_ENDPOINT_URL", &endpoint)
        .env("AWS_ACCESS_KEY_ID", "test")
        .env("AWS_SECRET_ACCESS_KEY", "test")
        .env("PORT", port.to_string())
        .env("BASE_URL", format!("http://127.0.0.1:{port}"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn artifact-vault");
    let _guard = Bin(child);
    let base = format!("http://127.0.0.1:{port}");
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        if let Ok(r) = client.get(format!("{base}/health")).send().await {
            if r.status().is_success() {
                break;
            }
        }
        assert!(Instant::now() < end, "service never became healthy");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    // J1: upload
    let len = mib(3) as usize;
    let body = gen_block(5, 0, len);
    let sha = sha256_hex(&body);
    let part = reqwest::multipart::Part::bytes(body.clone()).file_name("ls.bin");
    let form = reqwest::multipart::Form::new().text("ttl", "30d").part("file", part);
    let r = client.post(format!("{base}/files")).header("X-Admin-Key", admin).multipart(form).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 201);
    let j: serde_json::Value = r.json().await.unwrap();
    assert_eq!(j["sha256"].as_str().unwrap(), sha);
    assert_eq!(j["size"].as_u64().unwrap() as usize, len);
    let key = j["api_key"].as_str().unwrap().to_string();
    let url = j["url"].as_str().unwrap();
    let path = &url[url.find("/f/").unwrap()..];

    // J2: download
    let r = client.get(format!("{base}{path}")).header("X-Api-Key", &key).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 200);
    assert_eq!(sha256_hex(&r.bytes().await.unwrap()), sha);

    // J3: resume
    let from = len * 7 / 10;
    let r = client.get(format!("{base}{path}")).header("X-Api-Key", &key).header("Range", format!("bytes={from}-")).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 206);
    assert_eq!(r.bytes().await.unwrap().as_ref(), &body[from..]);
    let r = client.get(format!("{base}{path}")).header("X-Api-Key", &key).header("Range", format!("bytes={len}-")).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 416);

    // J4: wrong key
    let r = client.get(format!("{base}{path}")).header("X-Api-Key", "ak_wrong").send().await.unwrap();
    assert_eq!(r.status().as_u16(), 401);
    println!("localstack ok");
}
