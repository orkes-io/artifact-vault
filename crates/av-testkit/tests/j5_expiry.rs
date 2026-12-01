//! J5: expired and revoked links answer 410; wrong key on a dead link is 401; revoke is immediate and idempotent.
mod common;
use common::*;

fn iso(s: &str) -> bool {
    regex::Regex::new(r"\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}Z").unwrap().is_match(s)
}
fn check_410(r: &RawResp) {
    assert_eq!(r.status, 410);
    let t = r.text();
    assert!(t.len() <= 201 && t.ends_with('\n') && t.trim_end().lines().count() == 1, "body: {t:?}");
    assert!(r.header("content-type").unwrap_or("").starts_with("text/plain"));
    let l = t.to_lowercase();
    assert!(l.contains("ask") || l.contains("new link"), "must say to ask for a new link: {t}");
}

#[tokio::test]
async fn ttl_expiry_gives_410() {
    let s = Server::start(Opts::default());
    let a = s.upload(UploadReq::new("e.bin", mib(1)).ttl("60s")).await;
    assert_eq!(a.status, 201);
    let (path, key) = (a.path(), a.api_key());
    assert_eq!(s.get(&path, KeyForm::Header(&key)).await.status().as_u16(), 200);
    s.advance(61).await;
    let r = raw_get(s.port, &path, &[("X-Api-Key", &key)]);
    check_410(&r);
    assert!(iso(&r.text()), "expiry time in ISO-8601: {}", r.text());
    assert!(r.text().contains(&a.s("expires_at")) || r.text().contains(&a.s("expires")), "states expiry: {}", r.text());
    let w = raw_get(s.port, &path, &[("X-Api-Key", "ak_wrong")]);
    assert_eq!(w.status, 401, "wrong key on expired link is 401");
}

#[tokio::test]
async fn revoke_is_immediate_idempotent_and_guarded() {
    let s = Server::start(Opts::default());
    let a = s.upload(UploadReq::new("r.bin", mib(1))).await;
    let (id, path, key) = (a.id(), a.path(), a.api_key());
    assert_eq!(s.get(&path, KeyForm::Header(&key)).await.status().as_u16(), 200);
    assert_eq!(s.delete(&id, None).await.status().as_u16(), 401, "revoke needs the admin key");
    assert_eq!(s.delete(&id, Some("wrong-admin-key-0123456789")).await.status().as_u16(), 401);
    let d1 = s.delete(&id, Some(&s.admin_key)).await;
    assert!(d1.status().is_success());
    let r = raw_get(s.port, &path, &[("X-Api-Key", &key)]);
    check_410(&r);
    assert!(r.text().to_lowercase().contains("revoked"), "{}", r.text());
    let d2 = s.delete(&id, Some(&s.admin_key)).await;
    assert_eq!(d1.status(), d2.status(), "double revoke returns the same 2xx");
    assert_eq!(raw_get(s.port, &path, &[("X-Api-Key", "ak_wrong")]).status, 401);
    assert_eq!(s.delete("ZZZZZZZZ", Some(&s.admin_key)).await.status().as_u16(), 404);
}

#[tokio::test]
async fn seeded_expired_and_revoked_links() {
    let s = Server::start(Opts::seed("named"));
    for (id, word) in [("EdgEexp1", "expired"), ("EdgErev1", "revoked")] {
        let key = s.seed_keys.get(id).cloned().unwrap_or_else(|| panic!("seed key for {id}"));
        let r = raw_get(s.port, &format!("/f/{id}"), &[("X-Api-Key", &key)]);
        check_410(&r);
        if word == "revoked" {
            assert!(r.text().to_lowercase().contains("revoked"), "{}", r.text());
        } else {
            assert!(iso(&r.text()), "{}", r.text());
        }
        assert_eq!(raw_get(s.port, &format!("/f/{id}"), &[("X-Api-Key", "ak_wrong")]).status, 401);
    }
}
