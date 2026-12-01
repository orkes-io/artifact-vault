//! `POST /files`: validate everything that can be validated before the body, then stream
//! the file to the object store while hashing it, then commit facts and the link record.

use crate::guard::UploadGuard;
use crate::handoff::{self, HandoffInput};
use crate::util::{query_param, size_human};
use av_core::{
    api_error, fmt_ts, generate_api_key, hash_key, parse_ttl, trunc_secs, validate_name, validate_note, ApiError,
    AppState, Facts, LinkId, LinkRecord, ObjectMeta, RequireAdmin, MAX_UPLOAD_BYTES,
};
use axum::body::Body;
use axum::extract::multipart::Field;
use axum::extract::{FromRequest, Multipart, RawQuery, Request, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use chrono::Duration;
use serde_json::{json, Map, Value};
use std::sync::{Arc, OnceLock};
use std::time::Duration as StdDuration;
use tokio::sync::Semaphore;
use tokio::time::timeout;

const MAX_CONCURRENT_UPLOADS: usize = 4;
const STALL: StdDuration = StdDuration::from_secs(60);
const TEXT_FIELD_CAP: usize = 4096;
const BODY_SLACK: u64 = 1024 * 1024;

fn semaphore() -> Arc<Semaphore> {
    static SEM: OnceLock<Arc<Semaphore>> = OnceLock::new();
    SEM.get_or_init(|| Arc::new(Semaphore::new(MAX_CONCURRENT_UPLOADS))).clone()
}

/// Every error answer of this handler asks the client to stop sending.
fn closing(e: ApiError) -> Response {
    let mut r = e.into_response();
    r.headers_mut().insert(header::CONNECTION, HeaderValue::from_static("close"));
    r
}

/// Read a small text field, capped at 4 KiB.
async fn read_text(field: &mut Field<'_>) -> Result<String, ApiError> {
    let mut buf: Vec<u8> = Vec::new();
    loop {
        match timeout(STALL, field.chunk()).await {
            Err(_) => return Err(api_error("upload_interrupted", &[])),
            Ok(Err(_)) => return Err(api_error("multipart_required", &[])),
            Ok(Ok(None)) => break,
            Ok(Ok(Some(c))) => {
                buf.extend_from_slice(&c);
                if buf.len() > TEXT_FIELD_CAP {
                    return Err(api_error("bad_request", &[]));
                }
            }
        }
    }
    String::from_utf8(buf).map_err(|_| api_error("bad_request", &[]))
}

async fn drain(field: &mut Field<'_>) -> Result<(), ApiError> {
    loop {
        match timeout(STALL, field.chunk()).await {
            Err(_) => return Err(api_error("upload_interrupted", &[])),
            Ok(Err(_)) => return Err(api_error("multipart_required", &[])),
            Ok(Ok(None)) => return Ok(()),
            Ok(Ok(Some(_))) => {}
        }
    }
}

struct Opts {
    ttl: Duration,
    name: Option<String>,
    note: Option<String>,
}

pub async fn upload(
    State(state): State<AppState>,
    admin: Result<RequireAdmin, ApiError>,
    RawQuery(query): RawQuery,
    req: Request,
) -> Response {
    // 1. admin key, before anything touches the body
    if let Err(e) = admin {
        return closing(e);
    }
    // 2. announced size, then query options
    if let Some(len) = req
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
    {
        if len > MAX_UPLOAD_BYTES + BODY_SLACK {
            return closing(api_error("file_too_large", &[]));
        }
    }
    let q = query.as_deref();
    let ttl = match parse_ttl(query_param(q, "ttl").as_deref()) {
        Ok(t) => t,
        Err(e) => return closing(e),
    };
    let name = match query_param(q, "name").filter(|s| !s.is_empty()) {
        Some(n) => match validate_name(&n) {
            Ok(n) => Some(n),
            Err(e) => return closing(e),
        },
        None => None,
    };
    let note = match query_param(q, "note").filter(|s| !s.is_empty()) {
        Some(n) => match validate_note(&n) {
            Ok(n) => Some(n),
            Err(e) => return closing(e),
        },
        None => None,
    };
    let mut opts = Opts { ttl, name, note };

    // 3. a permit: the fifth upload waits
    let permit = match semaphore().acquire_owned().await {
        Ok(p) => p,
        Err(_) => return closing(ApiError::internal()),
    };
    let mut guard = UploadGuard::new(permit);
    let result = run(&state, req, &mut opts, &mut guard).await;
    match result {
        Ok(resp) => resp,
        Err(e) => {
            guard.abort().await;
            closing(e)
        }
    }
}

async fn run(state: &AppState, req: Request, opts: &mut Opts, guard: &mut UploadGuard) -> Result<Response, ApiError> {
    // 4. multipart
    let mut mp = Multipart::from_request(req, &()).await.map_err(|_| api_error("multipart_required", &[]))?;

    // 5. reserve the id (a pre-check; `create` without overwrite is the commit point)
    let mut id = None;
    for _ in 0..3 {
        let cand = LinkId::generate();
        match state.links.get(&cand).await.map_err(ApiError::from)? {
            None => {
                id = Some(cand);
                break;
            }
            Some(_) => continue,
        }
    }
    let id = id.ok_or_else(|| ApiError::storage_unavailable(5))?;

    // 6 + 7 + 8. fields in order, then the file
    let uploaded_at;
    let stored_name;
    {
        let mut field = loop {
            let next = timeout(STALL, mp.next_field())
                .await
                .map_err(|_| api_error("upload_interrupted", &[]))?
                .map_err(|_| api_error("multipart_required", &[]))?;
            let mut f = match next {
                None => return Err(api_error("file_missing", &[])),
                Some(f) => f,
            };
            match f.name().unwrap_or("") {
                "file" => break f,
                "ttl" => {
                    let v = read_text(&mut f).await?;
                    if !v.is_empty() {
                        opts.ttl = parse_ttl(Some(&v))?;
                    }
                }
                "name" => {
                    let v = read_text(&mut f).await?;
                    if !v.is_empty() {
                        opts.name = Some(validate_name(&v)?);
                    }
                }
                "note" => {
                    let v = read_text(&mut f).await?;
                    if !v.is_empty() {
                        opts.note = Some(validate_note(&v)?);
                    }
                }
                _ => drain(&mut f).await?,
            }
        };

        let name = match (&opts.name, field.file_name()) {
            (Some(n), _) => n.clone(),
            (None, Some(f)) => validate_name(f)?,
            (None, None) => return Err(api_error("name_invalid", &[])),
        };
        stored_name = name;

        // 7. stream
        let mut began = None;
        loop {
            let chunk = match timeout(STALL, field.chunk()).await {
                Err(_) => return Err(api_error("upload_interrupted", &[])),
                Ok(Err(_)) => return Err(api_error("multipart_required", &[])),
                Ok(Ok(None)) => break,
                Ok(Ok(Some(c))) => c,
            };
            if chunk.is_empty() {
                continue;
            }
            if guard.size + chunk.len() as u64 > MAX_UPLOAD_BYTES {
                return Err(api_error("file_too_large", &[]));
            }
            if !guard.started() {
                let at = trunc_secs(state.clock.now());
                let meta = ObjectMeta { id: id.clone(), name: stored_name.clone(), uploaded_at: at };
                let sink = state.objects.begin_upload(&meta).await.map_err(ApiError::from)?;
                guard.set_sink(sink);
                began = Some(at);
            }
            guard.write(chunk).await.map_err(ApiError::from)?;
        }
        match began {
            Some(at) => uploaded_at = at,
            None => return Err(api_error("file_empty", &[])),
        }
    }

    // 8. nothing may follow the file
    match timeout(STALL, mp.next_field()).await {
        Err(_) => return Err(api_error("upload_interrupted", &[])),
        Ok(Err(_)) => return Err(api_error("multipart_required", &[])),
        Ok(Ok(Some(f))) => {
            let n = f.name().unwrap_or("").to_string();
            let n = if n.is_empty() { "unnamed".to_string() } else { n };
            let mut e = api_error("field_after_file", &[]);
            e.sentence = format!(
                "The field {} came after the file field, so put ttl, name and note before file or send them as query parameters.",
                av_core::sanitize_arg(&n)
            );
            return Err(e);
        }
        Ok(Ok(None)) => {}
    }

    // 9. commit: finish, facts, link record
    let (size, sha256) = guard.finish().await.map_err(ApiError::from)?;
    state
        .objects
        .put_facts(&Facts {
            id: id.as_str().to_string(),
            name: stored_name.clone(),
            size,
            sha256: sha256.clone(),
            uploaded_at,
        })
        .await
        .map_err(ApiError::from)?;

    let api_key = generate_api_key();
    let expires_at = trunc_secs(state.clock.now()) + opts.ttl;
    let rec = LinkRecord {
        v: 1,
        id: id.as_str().to_string(),
        name: stored_name.clone(),
        size,
        sha256: sha256.clone(),
        uploaded_at,
        expires_at,
        key_sha256: hash_key(&api_key),
        note: opts.note.clone(),
        revoked_at: None,
        object: format!("objects/{}", id.as_str()),
    };
    state.links.create(&rec).await.map_err(ApiError::from)?;

    // 201
    let h = handoff::build(&HandoffInput {
        base_url: &state.cfg.base_url,
        id: id.as_str(),
        name: &stored_name,
        size,
        sha256: &sha256,
        api_key: &api_key,
        expires_at: &expires_at,
    });
    let mut body = Map::new();
    body.insert("id".into(), json!(id.as_str()));
    body.insert("url".into(), json!(h.url));
    body.insert("short_url".into(), json!(h.short_url));
    body.insert("name".into(), json!(stored_name));
    body.insert("size".into(), json!(size));
    body.insert("size_human".into(), json!(size_human(size)));
    body.insert("sha256".into(), json!(sha256));
    body.insert("uploaded_at".into(), json!(fmt_ts(&uploaded_at)));
    body.insert("expires".into(), json!(fmt_ts(&expires_at)));
    body.insert("expires_at".into(), json!(fmt_ts(&expires_at)));
    if let Some(n) = &opts.note {
        body.insert("note".into(), json!(n));
    }
    body.insert("api_key".into(), json!(api_key));
    body.insert(
        "commands".into(),
        json!({"curl": h.curl, "wget": h.wget, "verify": h.verify, "netrc": h.netrc}),
    );
    body.insert("handoff".into(), json!(h.text));
    body.insert(
        "warning".into(),
        json!("This is the only time the API key is shown. Store it or send it now."),
    );
    let bytes = serde_json::to_vec(&Value::Object(body)).map_err(|_| ApiError::internal())?;
    let mut resp = Response::new(Body::from(bytes));
    *resp.status_mut() = StatusCode::CREATED;
    let hd = resp.headers_mut();
    hd.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    hd.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if let Ok(v) = HeaderValue::from_str(&h.url) {
        hd.insert(header::LOCATION, v);
    }
    Ok(resp)
}
