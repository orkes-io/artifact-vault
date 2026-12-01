//! No key (admin, upload, seeded, or a 12-char prefix of any) ever appears in output or stored metadata;
//! /health is key-free, makes no AWS call and answers within 5 s of spawn.
mod common;
use common::*;
use std::time::Duration;

#[tokio::test]
async fn sweep_leaves_no_key_in_output_or_storage() {
    let s = Server::start(Opts::seed("named"));
    let mut secrets: Vec<String> = vec![s.admin_key.clone()];
    let mut used: Vec<(String, String)> = vec![];
    for i in 0..2u64 {
        let u = s.upload(UploadReq::new(&format!("s{i}.bin"), mib(1)).seed(i + 10).note("n; semi")).await;
        assert_eq!(u.status, 201);
        secrets.push(u.api_key());
        used.push((u.id(), u.path()));
        let (p, k) = (u.path(), u.api_key());
        for kf in [KeyForm::Header(&k), KeyForm::Basic(&k), KeyForm::Query(&k)] {
            assert_eq!(s.get(&p, kf).await.status().as_u16(), 200);
        }
        let wrong = format!("{}X", &k[..k.len() - 1]);
        secrets.push(wrong.clone());
        assert_eq!(s.get(&p, KeyForm::Query(&wrong)).await.status().as_u16(), 401);
        assert_eq!(s.get(&p, KeyForm::Header(&wrong)).await.status().as_u16(), 401);
    }
    for id in ["EdgEexp1", "EdgErev1"] {
        if let Some(k) = s.seed_keys.get(id).filter(|k| !k.is_empty()) {
            secrets.push(k.clone());
            s.get(&format!("/f/{id}"), KeyForm::Query(k)).await;
            s.get(&format!("/f/{id}"), KeyForm::Header(k)).await;
        }
    }
    let bad_admin = "wrong-admin-key-0123456789";
    secrets.push(bad_admin.into());
    s.delete(&used[0].0, Some(bad_admin)).await;
    assert!(s.delete(&used[0].0, Some(&s.admin_key)).await.status().is_success());
    tokio::time::sleep(Duration::from_millis(500)).await;

    let out = s.captured_output();
    let dump = s.dump_text().await;
    for k in &secrets {
        let mut needles = vec![k.clone()];
        if k.len() >= 12 {
            needles.push(k[..12].to_string());
        }
        // `ak_` prefixes are shared by every key and carry no secret: the 12-char prefix is checked only past them.
        for n in needles {
            if n == "ak_" {
                continue;
            }
            assert!(!out.contains(&n), "key material {n:?} found in service output");
            assert!(!dump.contains(&n), "key material {n:?} found in stored metadata");
        }
    }
    println!("secrets ok");
}

#[tokio::test]
async fn health_needs_no_key_and_makes_no_aws_call() {
    let s = Server::start(Opts::default());
    assert!(s.first_listen <= Duration::from_secs(5), "listening after {:?}", s.first_listen);
    let before = s.stats().await;
    for _ in 0..50 {
        let r = s.get("/health", KeyForm::None).await;
        assert_eq!(r.status().as_u16(), 200);
    }
    let after = s.stats().await;
    assert_eq!(before, after, "GET /health changed an AWS call counter");
}
