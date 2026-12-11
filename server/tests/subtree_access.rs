//! Deck-access cascade: a grant on a parent deck covers its whole subtree
//! across the teacher deck list, the card browser, the notes browser, and the
//! statistics endpoints.
//!
//! `deck_sharing.rs` already covers the *student* class-grant case for
//! `GET /decks`. This suite exercises the *teacher collaborator / owner* case and
//! the list/browse/stats surfaces that previously scoped to the card/note's
//! exact deck only:
//!
//! - `GET /decks` lists the subdeck (studyable).
//! - `GET /cards` and `GET /notes` include the subdeck's content.
//! - `GET /stats/added` includes the subdeck's cards.
//! - An admin with no grant sees none of it (regression: no admin trump).
//! - A parent owner sees the whole subtree.

mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::Value;
use tower::ServiceExt;

use common::{UserRole, create_user};

fn get(path: &str, token: &str) -> Request<Body> {
    Request::builder()
        .uri(path)
        .header("authorization", format!("Bearer {token}"))
        .body(Body::empty())
        .unwrap()
}

async fn get_json(app: &common::TestApp, path: &str, token: &str) -> (StatusCode, Value) {
    let res = app.app.clone().oneshot(get(path, token)).await.unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    let json: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, json)
}

/// Seed a teacher-owned parent deck with one child. Returns (parent_id, child_id).
async fn seed_parent_child(app: &common::TestApp, owner_id: i64) -> (i64, i64) {
    let parent = sqlx::query!(
        "INSERT INTO decks (school_id, title, created_by) VALUES (1, 'Parent', $1) RETURNING id",
        owner_id
    )
    .fetch_one(&app.db)
    .await
    .expect("insert parent")
    .id;

    let child = sqlx::query!(
        "INSERT INTO decks (school_id, title, created_by, parent_id) VALUES (1, 'Child', $1, $2) RETURNING id",
        owner_id,
        parent
    )
    .fetch_one(&app.db)
    .await
    .expect("insert child")
    .id;

    (parent, child)
}

/// Seed a note + single card in `deck_id`. Returns the note id.
async fn seed_note_in_deck(app: &common::TestApp, deck_id: i64, front: &str) -> i64 {
    let note_type_id = sqlx::query!(
        "INSERT INTO note_types (school_id, name, field_names) VALUES (1, $1, '[\"Front\",\"Back\"]') RETURNING id",
        uuid::Uuid::new_v4().to_string()
    )
    .fetch_one(&app.db)
    .await
    .expect("insert note type")
    .id;

    let template_id = sqlx::query!(
        "INSERT INTO note_type_templates (note_type_id, ord, name, front_pattern, back_pattern) VALUES ($1, 0, 'Card 1', '{{Front}}', '{{Back}}') RETURNING id",
        note_type_id
    )
    .fetch_one(&app.db)
    .await
    .expect("insert template")
    .id;

    let note_id = sqlx::query!(
        "INSERT INTO notes (note_type_id, fields_json) VALUES ($1, jsonb_build_object('Front', $2::text, 'Back', 'A')) RETURNING id",
        note_type_id,
        front
    )
    .fetch_one(&app.db)
    .await
    .expect("insert note")
    .id;

    sqlx::query!(
        "INSERT INTO cards (note_id, deck_id, template_id) VALUES ($1, $2, $3)",
        note_id,
        deck_id,
        template_id
    )
    .execute(&app.db)
    .await
    .expect("insert card");

    note_id
}

async fn share_deck(app: &common::TestApp, deck_id: i64, user_id: i64) {
    sqlx::query!(
        "INSERT INTO deck_collaborators (deck_id, user_id, shared_at) VALUES ($1, $2, NOW())",
        deck_id,
        user_id
    )
    .execute(&app.db)
    .await
    .expect("insert collaborator");
}

fn added_count(body: &Value, day_offset: i64) -> i64 {
    body["days"]
        .as_array()
        .expect("days")
        .iter()
        .find(|d| d["day_offset"].as_i64() == Some(day_offset))
        .and_then(|d| d["count"].as_i64())
        .unwrap_or(0)
}

/// A collaborator on the **parent** deck sees the subdeck and its content on
/// every list/browse/stats surface.
#[tokio::test]
async fn collaborator_on_parent_sees_subtree_everywhere() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;

    let (owner_id, _owner_token) = create_user(&app, UserRole::Teacher).await;
    let (collab_id, collab_token) = create_user(&app, UserRole::Teacher).await;
    let (parent, child) = seed_parent_child(&app, owner_id).await;
    share_deck(&app, parent, collab_id).await;

    seed_note_in_deck(&app, parent, "parent-q").await;
    seed_note_in_deck(&app, child, "child-q").await;

    // GET /decks — the subdeck is listed and studyable (inherited grant).
    let (status, decks) = get_json(&app, "/decks", &collab_token).await;
    assert_eq!(status, StatusCode::OK, "{decks}");
    let child_v = decks
        .as_array()
        .expect("decks array")
        .iter()
        .find(|d| d["id"].as_i64() == Some(child))
        .unwrap_or_else(|| panic!("subdeck should be listed, got {decks}"));
    assert_eq!(child_v["studyable"], true, "subdeck inherits the grant: {decks}");

    // GET /cards — both the parent's and the subdeck's cards are visible.
    let (status, cards) = get_json(&app, "/cards?page=1&per_page=50", &collab_token).await;
    assert_eq!(status, StatusCode::OK, "{cards}");
    assert_eq!(cards["total"], 2, "subdeck card should be included: {cards}");

    // GET /notes — likewise both notes.
    let (status, notes) =
        get_json(&app, "/notes?sort=created_at&page=1&per_page=50", &collab_token).await;
    assert_eq!(status, StatusCode::OK, "{notes}");
    assert_eq!(notes["total"], 2, "subdeck note should be included: {notes}");

    // GET /stats/added — the subdeck's card counts toward today's additions.
    let (status, added) = get_json(&app, "/stats/added", &collab_token).await;
    assert_eq!(status, StatusCode::OK, "{added}");
    assert_eq!(
        added_count(&added, 0),
        2,
        "subdeck card should count in added stats: {added}"
    );
}

/// The owner of the parent deck sees the whole subtree's content.
#[tokio::test]
async fn owner_of_parent_sees_subtree_content() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;

    let (owner_id, owner_token) = create_user(&app, UserRole::Teacher).await;
    let (parent, child) = seed_parent_child(&app, owner_id).await;
    seed_note_in_deck(&app, parent, "parent-q").await;
    seed_note_in_deck(&app, child, "child-q").await;

    let (status, cards) = get_json(&app, "/cards?page=1&per_page=50", &owner_token).await;
    assert_eq!(status, StatusCode::OK, "{cards}");
    assert_eq!(cards["total"], 2, "owner should see the subdeck's card: {cards}");

    let (status, notes) =
        get_json(&app, "/notes?sort=created_at&page=1&per_page=50", &owner_token).await;
    assert_eq!(status, StatusCode::OK, "{notes}");
    assert_eq!(notes["total"], 2, "owner should see the subdeck's note: {notes}");
}

/// An admin with no owner/collaborator/class grant still sees nothing — the
/// cascade must not weaken the no-admin-trump regression.
#[tokio::test]
async fn ungranted_admin_sees_no_subtree_content() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;

    let (owner_id, _owner_token) = create_user(&app, UserRole::Teacher).await;
    let (_admin_id, admin_token) = create_user(&app, UserRole::Admin).await;
    let (parent, child) = seed_parent_child(&app, owner_id).await;
    seed_note_in_deck(&app, parent, "parent-q").await;
    seed_note_in_deck(&app, child, "child-q").await;

    let (status, cards) = get_json(&app, "/cards?page=1&per_page=50", &admin_token).await;
    assert_eq!(status, StatusCode::OK, "{cards}");
    assert_eq!(cards["total"], 0, "admin must not see unshared decks: {cards}");

    let (status, notes) =
        get_json(&app, "/notes?sort=created_at&page=1&per_page=50", &admin_token).await;
    assert_eq!(status, StatusCode::OK, "{notes}");
    assert_eq!(notes["total"], 0, "admin must not see unshared decks: {notes}");

    let (status, added) = get_json(&app, "/stats/added", &admin_token).await;
    assert_eq!(status, StatusCode::OK, "{added}");
    assert_eq!(added_count(&added, 0), 0, "admin must see no added cards: {added}");
}
