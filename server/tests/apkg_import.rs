//! Stage 12, Phase 7 — `.apkg` import integration tests.
//!
//! Builds a tiny synthetic `.apkg` at test time (never the real gitignored
//! deck), imports it into the real Postgres test DB, and asserts:
//!
//! - the mapping counts (note types, templates, deck tree, notes, cards, tags,
//!   media) land in the schema;
//! - cloze cards share one template and are distinguished by `cloze_ord`;
//! - the deck hierarchy (`Parent::Child`) is reconstructed with `parent_id`;
//! - a second identical import is a **no-op** for content (idempotent by
//!   GUID/ordinal/media key) while still recording a new `import_batches` row.

mod common;

use std::io::Write;
use std::path::PathBuf;

use anjuman_server::apkg::read_package;
use anjuman_server::apkg_import::{import_package, ImportOptions};

fn unique_temp_path(ext: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!(
        "anjuman_import_it_{}_{nanos}.{ext}",
        std::process::id()
    ))
}

/// Build a small but non-trivial `.apkg`:
/// - a standard note type + a cloze note type;
/// - a 3-deck tree `Default`, `Parent`, `Parent::Child`;
/// - one basic note (tagged `bio cells`) and one cloze note (tagged
///   `clinical`) whose two clozes produce two cards sharing one template;
/// - one media file.
fn build_fixture() -> PathBuf {
    let db_path = unique_temp_path("sqlite");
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
                   "css":".card { font-family: sans-serif; }",
                   "tmpls":[{"ord":0,"name":"Card 1","qfmt":"{{Front}}","afmt":"{{FrontSide}}<hr>{{Back}}"}]},
            "11": {"id":11,"name":"Cloze","type":1,"sortf":0,
                   "flds":[{"name":"Text"}],
                   "css":".card { color: teal; }",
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
             (1, 'guid-basic', 10, 'front\u{1f}back with <img src=\"a.png\">', 'bio cells')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO notes (id, guid, mid, flds, tags) VALUES \
             (2, 'guid-cloze', 11, 'cloze {{c1::one}} and {{c2::two}}', 'clinical')",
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

    let apkg_path = unique_temp_path("apkg");
    {
        let f = std::fs::File::create(&apkg_path).unwrap();
        let mut zip = zip::ZipWriter::new(f);
        let opts = zip::write::SimpleFileOptions::default();
        zip.start_file("collection.anki21", opts).unwrap();
        zip.write_all(&db_bytes).unwrap();
        zip.start_file("media", opts).unwrap();
        zip.write_all(br#"{"0":"a.png"}"#).unwrap();
        zip.start_file("0", opts).unwrap();
        zip.write_all(b"PNGDATA").unwrap();
        zip.finish().unwrap();
    }
    let _ = std::fs::remove_file(&db_path);
    apkg_path
}

async fn count(db: &sqlx::PgPool, table: &str) -> i64 {
    sqlx::query_scalar(&format!("SELECT COUNT(*) FROM {table}"))
        .fetch_one(db)
        .await
        .unwrap_or_else(|e| panic!("count {table}: {e}"))
}

#[tokio::test]
async fn import_maps_counts_tree_and_cloze_ordinals() {
    // The importer writes many dependent rows; hold the shared-DB guard for the
    // whole body so a parallel test's truncate can't delete a half-written row.
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;

    let (owner_id, _token) = common::create_user(&app, common::UserRole::Teacher).await;

    let apkg = build_fixture();
    let package = read_package(&apkg).expect("parse fixture");

    let media_dir = unique_temp_path("media_dir");
    let opts = ImportOptions {
        school_id: 1,
        created_by: owner_id,
        media_dir: media_dir.clone(),
        source_name: "fixture.apkg".to_string(),
    };

    let summary = import_package(&apkg, &package, &app.db, &opts)
        .await
        .expect("import");

    assert_eq!(summary.note_types, 2, "two note types");
    assert_eq!(summary.decks, 3, "Default + Parent + Parent::Child");
    assert_eq!(summary.notes, 2);
    assert_eq!(summary.cards, 3, "1 basic + 2 cloze cards");
    assert_eq!(summary.tags, 3, "bio, cells, clinical");
    assert_eq!(summary.media, 1);

    // --- note types + templates + kind ---
    assert_eq!(count(&app.db, "note_types").await, 2);
    assert_eq!(count(&app.db, "note_type_templates").await, 2);

    let (basic_kind, basic_sort): (String, String) = sqlx::query_as(
        "SELECT kind::text, sort_field FROM note_types WHERE name = 'Basic'",
    )
    .fetch_one(&app.db)
    .await
    .unwrap();
    assert_eq!(basic_kind, "standard");
    assert_eq!(basic_sort, "Front");

    let (cloze_kind, cloze_sort): (String, String) = sqlx::query_as(
        "SELECT kind::text, sort_field FROM note_types WHERE name = 'Cloze'",
    )
    .fetch_one(&app.db)
    .await
    .unwrap();
    assert_eq!(cloze_kind, "cloze");
    assert_eq!(cloze_sort, "Text");

    // --- deck tree: Parent::Child must hang off Parent ---
    assert_eq!(count(&app.db, "decks").await, 3);
    let child_parent: Option<i64> =
        sqlx::query_scalar("SELECT parent_id FROM decks WHERE title = 'Child'")
            .fetch_one(&app.db)
            .await
            .unwrap();
    let parent_id: i64 = sqlx::query_scalar("SELECT id FROM decks WHERE title = 'Parent'")
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(
        child_parent,
        Some(parent_id),
        "Parent::Child should have Parent as its parent deck"
    );

    // --- notes: guid recorded, fields mapped by name ---
    assert_eq!(count(&app.db, "notes").await, 2);
    let basic_fields: serde_json::Value =
        sqlx::query_scalar("SELECT fields_json FROM notes WHERE guid = 'guid-basic'")
            .fetch_one(&app.db)
            .await
            .unwrap();
    assert_eq!(basic_fields["Front"], "front");
    assert_eq!(basic_fields["Back"], "back with <img src=\"a.png\">");

    // --- cloze cards share one template, distinct cloze_ord ---
    assert_eq!(count(&app.db, "cards").await, 3);
    let cloze_cards: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT template_id, cloze_ord FROM cards c \
         JOIN notes n ON n.id = c.note_id \
         WHERE n.guid = 'guid-cloze' ORDER BY cloze_ord",
    )
    .fetch_all(&app.db)
    .await
    .unwrap();
    assert_eq!(cloze_cards.len(), 2);
    assert_eq!(
        cloze_cards[0].0, cloze_cards[1].0,
        "both cloze cards reuse the same template"
    );
    assert_eq!(cloze_cards[0].1, 0);
    assert_eq!(cloze_cards[1].1, 1);

    // --- tags + note_tags ---
    assert_eq!(count(&app.db, "tags").await, 3);
    assert_eq!(count(&app.db, "note_tags").await, 3);

    // --- media row + bytes on disk ---
    assert_eq!(count(&app.db, "media").await, 1);
    let (name, storage_path): (String, String) =
        sqlx::query_as("SELECT original_name, storage_path FROM media")
            .fetch_one(&app.db)
            .await
            .unwrap();
    assert_eq!(name, "a.png");
    assert!(
        media_dir.join(&storage_path).exists(),
        "media bytes should be written under {}",
        media_dir.display()
    );

    let first_batch_rows = count(&app.db, "import_batches").await;
    assert_eq!(first_batch_rows, 1);

    // --- second identical import: content is a no-op, provenance grows ---
    let summary2 = import_package(&apkg, &package, &app.db, &opts)
        .await
        .expect("re-import");
    // The summary reports processed rows each run (so it matches), but the DB
    // must not duplicate any content.
    assert_eq!(summary2.notes, 2);
    assert_eq!(summary2.cards, 3);

    assert_eq!(count(&app.db, "note_types").await, 2, "no dup note types");
    assert_eq!(
        count(&app.db, "note_type_templates").await,
        2,
        "no dup templates"
    );
    assert_eq!(count(&app.db, "decks").await, 3, "no dup decks");
    assert_eq!(count(&app.db, "notes").await, 2, "no dup notes (guid key)");
    assert_eq!(count(&app.db, "cards").await, 3, "no dup cards (cloze_ord key)");
    assert_eq!(count(&app.db, "tags").await, 3, "no dup tags");
    assert_eq!(count(&app.db, "note_tags").await, 3, "no dup note_tags");
    assert_eq!(count(&app.db, "media").await, 1, "no dup media");
    assert_eq!(
        count(&app.db, "import_batches").await,
        2,
        "each run records a provenance row"
    );

    let _ = std::fs::remove_file(&apkg);
    let _ = std::fs::remove_dir_all(&media_dir);
}
