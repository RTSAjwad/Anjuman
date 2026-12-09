//! Phase 5 — media serving (`GET /media/{id}` via signed capability URLs).

mod common;

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use http_body_util::BodyExt;
use tower::ServiceExt;

async fn get(app: &common::TestApp, uri: &str, range: Option<&str>) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let mut builder = Request::builder().method("GET").uri(uri);
    if let Some(r) = range {
        builder = builder.header(header::RANGE, r);
    }
    let res = app
        .app
        .clone()
        .oneshot(builder.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    let bytes = res.into_body().collect().await.unwrap().to_bytes().to_vec();
    (status, headers, bytes)
}

#[tokio::test]
async fn media_route_signature_bytes_and_range() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;

    // Isolated media dir for this test process.
    let dir = std::env::temp_dir().join(format!("anjuman_media_it_{}", std::process::id()));
    // SAFETY: only this test sets ANJUMAN_MEDIA_DIR, and DB tests are serialized
    // by `db_guard`; no other test reads this variable.
    unsafe {
        std::env::set_var("ANJUMAN_MEDIA_DIR", &dir);
    }

    let storage_path = "1/blobbin";
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO media (school_id, original_name, mime, size, sha256, storage_path) \
         VALUES (1, 'pic.png', 'image/png', 10, 'hashblob', $1) \
         ON CONFLICT (school_id, original_name) DO UPDATE SET \
             mime = EXCLUDED.mime, storage_path = EXCLUDED.storage_path \
         RETURNING id",
    )
    .bind(storage_path)
    .fetch_one(&app.db)
    .await
    .expect("insert media");

    let file = dir.join(storage_path);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, b"0123456789").unwrap();

    // Missing signature → 403.
    let (status, _, _) = get(&app, &format!("/media/{id}"), None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Tampered signature → 403.
    let (status, _, _) = get(
        &app,
        &format!("/media/{id}?exp=9999999999&sig=deadbeef"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Valid signature → 200 with content type + bytes.
    let url = anjuman_server::media::signed_url(id);
    let (status, headers, body) = get(&app, &url, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()),
        Some("image/png")
    );
    assert_eq!(
        headers.get(header::ACCEPT_RANGES).and_then(|v| v.to_str().ok()),
        Some("bytes")
    );
    assert_eq!(&body[..], b"0123456789");

    // Range request → 206 Partial Content.
    let (status, headers, body) = get(&app, &url, Some("bytes=2-5")).await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        headers
            .get(header::CONTENT_RANGE)
            .and_then(|v| v.to_str().ok()),
        Some("bytes 2-5/10")
    );
    assert_eq!(&body[..], b"2345");

    // Missing media row (valid signature) → 404.
    let missing = anjuman_server::media::signed_url(id + 9_999_999);
    let (status, _, _) = get(&app, &missing, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let _ = std::fs::remove_dir_all(&dir);
}
