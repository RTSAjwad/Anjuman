//! Stage 12, Phase 8 (core surface) — `POST /import` integration tests.
//!
//! Uploads a synthetic `.apkg` as a raw body and asserts: the row counts + the
//! package feature report come back, the decks land in the caller's school owned
//! by the caller, and the endpoint is teacher/admin-gated (students → 403) and
//! rejects an empty body (400).

mod common;

use std::io::Write;

use anjuman_contracts::import::ImportDeckResponse;
use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use http_body_util::BodyExt;
use tower::ServiceExt;

/// Build a small `.apkg` entirely in memory (never the real gitignored deck):
/// one standard + one cloze note type, a `Parent::Child` deck tree, one basic
/// note, one two-cloze note, and one media file.
fn apkg_bytes() -> Vec<u8> {
    let db_path = std::env::temp_dir().join(format!(
        "anjuman_import_ep_{}_{}.sqlite",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE col (id INTEGER PRIMARY KEY, models TEXT, decks TEXT);
             CREATE TABLE notes (id INTEGER PRIMARY KEY, guid TEXT, mid INTEGER, flds TEXT, tags TEXT);
             CREATE TABLE cards (id INTEGER PRIMARY KEY, nid INTEGER, did INTEGER, ord INTEGER);
             CREATE TABLE revlog (id INTEGER PRIMARY KEY, cid INTEGER);",
        )
        .unwrap();
        let models = r#"{
            "10": {"id":10,"name":"Basic","type":0,"sortf":0,
                   "flds":[{"name":"Front"},{"name":"Back"}],
                   "css":".card {}",
                   "tmpls":[{"ord":0,"name":"Card 1","qfmt":"{{Front}}","afmt":"{{FrontSide}}<hr>{{Back}}"}]},
            "11": {"id":11,"name":"Cloze","type":1,"sortf":0,
                   "flds":[{"name":"Text"}],
                   "css":".card {}",
                   "tmpls":[{"ord":0,"name":"Cloze","qfmt":"{{cloze:Text}}","afmt":"{{cloze:Text}}"}]}
        }"#;
        let decks = r#"{
            "1":{"id":1,"name":"Default"},
            "2":{"id":2,"name":"Parent"},
            "3":{"id":3,"name":"Parent::Child"}
        }"#;
        conn.execute(
            "INSERT INTO col (id, models, decks) VALUES (1, ?1, ?2)",
            rusqlite::params![models, decks],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO notes (id, guid, mid, flds, tags) VALUES \
             (1, 'g-basic', 10, 'front\u{1f}back', 'bio cells')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO notes (id, guid, mid, flds, tags) VALUES \
             (2, 'g-cloze', 11, 'x {{c1::one}} {{c2::two}}', 'clinical')",
            [],
        )
        .unwrap();
        conn.execute_batch(
            "INSERT INTO cards (id, nid, did, ord) VALUES (1, 1, 1, 0);\
             INSERT INTO cards (id, nid, did, ord) VALUES (2, 2, 3, 0);\
             INSERT INTO cards (id, nid, did, ord) VALUES (3, 2, 3, 1);",
        )
        .unwrap();
    }
    let db_bytes = std::fs::read(&db_path).unwrap();
    let _ = std::fs::remove_file(&db_path);

    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut buf);
        let opts = zip::write::SimpleFileOptions::default();
        zip.start_file("collection.anki21", opts).unwrap();
        zip.write_all(&db_bytes).unwrap();
        zip.start_file("media", opts).unwrap();
        zip.write_all(br#"{"0":"pic.png"}"#).unwrap();
        zip.start_file("0", opts).unwrap();
        zip.write_all(b"PNGDATA").unwrap();
        zip.finish().unwrap();
    }
    buf.into_inner()
}

async fn post_import(app: &common::TestApp, token: Option<&str>, body: Vec<u8>) -> StatusCode {
    let mut builder = Request::builder()
        .method("POST")
        .uri("/import?filename=deck.apkg")
        .header(header::CONTENT_TYPE, "application/octet-stream");
    if let Some(t) = token {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {t}"));
    }
    let res = app
        .app
        .clone()
        .oneshot(builder.body(Body::from(body)).unwrap())
        .await
        .unwrap();
    res.status()
}

#[tokio::test]
async fn import_endpoint_imports_into_callers_school_and_reports() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;
    let (owner_id, token) = common::create_user(&app, common::UserRole::Teacher).await;

    // Isolated media dir for this test process.
    let dir = std::env::temp_dir().join(format!("anjuman_import_ep_media_{}", std::process::id()));
    // SAFETY: DB tests are serialized by `db_guard`, and no other test in this
    // binary reads this variable.
    unsafe {
        std::env::set_var("ANJUMAN_MEDIA_DIR", &dir);
    }

    let req = Request::builder()
        .method("POST")
        .uri("/import?filename=deck.apkg")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .body(Body::from(apkg_bytes()))
        .unwrap();
    let res = app.app.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    let resp: ImportDeckResponse = serde_json::from_slice(&bytes).expect("parse response");

    // Written row counts.
    assert_eq!(resp.summary.note_types, 2);
    assert_eq!(resp.summary.decks, 3);
    assert_eq!(resp.summary.notes, 2);
    assert_eq!(resp.summary.cards, 3, "1 basic + 2 cloze cards");
    assert_eq!(resp.summary.tags, 3);
    assert_eq!(resp.summary.media, 1);

    // Richer feature report.
    assert_eq!(resp.report.container, "collection.anki21");
    assert_eq!(resp.report.notes, 2);
    assert_eq!(resp.report.cards, 3);
    assert_eq!(resp.report.media_files, 1);
    assert!(
        resp.report.note_types.iter().any(|nt| nt.kind == "cloze"),
        "cloze note type should be reported"
    );
    assert!(
        resp.report
            .tokens
            .special_fields
            .iter()
            .any(|s| s == "FrontSide"),
        "FrontSide special field should be tokenized"
    );
    assert!(
        resp.report.tokens.filters.iter().any(|f| f == "cloze"),
        "cloze filter should be tokenized"
    );
    assert!(resp.report.media_refs.images >= 0);

    // Decks land in the caller's school, owned by the caller.
    let owned: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM decks WHERE created_by = $1")
        .bind(owner_id)
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(owned, 3, "all imported decks owned by the uploader");

    // Media bytes were written under the media dir.
    let media_rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM media")
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(media_rows, 1);

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn import_endpoint_rejects_students_and_empty_body() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;

    // Student → 403.
    let (_sid, student_token) = common::create_user(&app, common::UserRole::Student).await;
    let status = post_import(&app, Some(&student_token), apkg_bytes()).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Teacher + empty body → 400.
    let (_tid, teacher_token) = common::create_user(&app, common::UserRole::Teacher).await;
    let status = post_import(&app, Some(&teacher_token), Vec::new()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // No bearer → 401 (auth extractor rejects before the handler).
    let status = post_import(&app, None, apkg_bytes()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}
