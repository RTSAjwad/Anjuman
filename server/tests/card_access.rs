//! Card-browser access scoping, input handling, and per-card action auth.
//!
//! Covers the security fixes:
//! - `GET /cards` is scoped to decks the caller can access (owner / collaborator
//!   / class member), so an admin with no grant sees nothing.
//! - The free-text `q` is parameterized (no SQL injection) and LIKE
//!   metacharacters are matched literally; non-integer id filters are rejected.
//! - Per-card actions (suspend/suspend-note/flag/reset/…) require deck access.

mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use tower::ServiceExt;

async fn get_cards(
    app: &common::TestApp,
    token: &str,
    query: &str,
) -> (StatusCode, serde_json::Value) {
    let res = app
        .app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/cards?{query}"))
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null))
}

async fn post_empty(app: &common::TestApp, path: &str, token: &str) -> StatusCode {
    app.app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(path)
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
        .status()
}

async fn patch_json(
    app: &common::TestApp,
    path: &str,
    token: &str,
    body: serde_json::Value,
) -> StatusCode {
    app.app
        .clone()
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri(path)
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap()
        .status()
}

#[tokio::test]
async fn cards_are_scoped_to_accessible_decks() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;

    let (owner_id, owner_token) = common::create_user(&app, common::UserRole::Teacher).await;
    let _card = common::seed_studiable_card(&app, owner_id, "review", 0, 5, 0).await;

    // Owner sees their card.
    let (status, body) = get_cards(&app, &owner_token, "page=1&per_page=50").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["total"], 1);

    // Admin with no owner/collaborator/class grant sees nothing.
    let (_admin_id, admin_token) = common::create_user(&app, common::UserRole::Admin).await;
    let (status, body) = get_cards(&app, &admin_token, "page=1&per_page=50").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["total"], 0, "admin must not see unshared decks: {body}");

    // Unrelated teacher sees nothing either.
    let (_other_id, other_token) = common::create_user(&app, common::UserRole::Teacher).await;
    let (status, body) = get_cards(&app, &other_token, "page=1&per_page=50").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["total"], 0);
}

#[tokio::test]
async fn class_members_see_class_deck_cards() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;

    let (teacher_id, _teacher_token) = common::create_user(&app, common::UserRole::Teacher).await;
    let card_id = common::seed_studiable_card(&app, teacher_id, "review", 0, 5, 0).await;
    let deck_id: i64 = sqlx::query_scalar("SELECT deck_id FROM cards WHERE id = $1")
        .bind(card_id)
        .fetch_one(&app.db)
        .await
        .unwrap();
    let (student_id, student_token) =
        common::create_user(&app, common::UserRole::Student).await;

    let class_id: i64 = sqlx::query_scalar(
        "INSERT INTO classes (school_id, name, created_by) VALUES (1, 'Bio', $1) RETURNING id",
    )
    .bind(teacher_id)
    .fetch_one(&app.db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO class_members (class_id, user_id, role, joined_at) \
         VALUES ($1, $2, 'student', NOW())",
    )
    .bind(class_id)
    .bind(student_id)
    .execute(&app.db)
    .await
    .unwrap();
    sqlx::query("INSERT INTO deck_classes (deck_id, class_id, added_at) VALUES ($1, $2, NOW())")
        .bind(deck_id)
        .bind(class_id)
        .execute(&app.db)
        .await
        .unwrap();

    let (status, body) = get_cards(&app, &student_token, "page=1&per_page=50").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["total"], 1, "class member should see the deck: {body}");
}

#[tokio::test]
async fn card_browser_rejects_invalid_id_filters() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;
    let (_id, token) = common::create_user(&app, common::UserRole::Teacher).await;

    for q in ["deck_id=abc", "note_type_id=1,x", "flag=1;DROP"] {
        let (status, _) = get_cards(&app, &token, q).await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "invalid id filter should be rejected: {q}"
        );
    }
}

#[tokio::test]
async fn card_browser_q_is_parameterized() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;
    let (owner_id, token) = common::create_user(&app, common::UserRole::Teacher).await;
    let _card = common::seed_studiable_card(&app, owner_id, "review", 0, 5, 0).await;

    // Matches the literal front field.
    let (status, body) = get_cards(&app, &token, "q=Q").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["total"], 1);

    // A classic injection payload is treated as a literal (no error, no match).
    let (status, body) = get_cards(&app, &token, "q='%20OR%201=1%20--").await;
    assert_eq!(status, StatusCode::OK, "injection payload must not error");
    assert_eq!(body["total"], 0, "payload must not match all rows: {body}");

    // `%` is escaped, so it does not act as a wildcard (would match all rows if not).
    let (status, body) = get_cards(&app, &token, "q=%25").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["total"], 0, "`%` must be matched literally");
}

#[tokio::test]
async fn per_card_actions_require_deck_access() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;

    let (owner_id, owner_token) = common::create_user(&app, common::UserRole::Teacher).await;
    let card_id = common::seed_studiable_card(&app, owner_id, "review", 0, 5, 0).await;
    let (_stranger_id, stranger_token) =
        common::create_user(&app, common::UserRole::Student).await;
    let (_admin_id, admin_token) = common::create_user(&app, common::UserRole::Admin).await;

    // A user with no deck access cannot mutate the card (suspend / flag / reset).
    for token in [&stranger_token, &admin_token] {
        let s = post_empty(&app, &format!("/cards/{card_id}/suspend"), token).await;
        assert!(s.is_client_error(), "suspend must be forbidden, got {s}");
        let s = patch_json(
            &app,
            &format!("/cards/{card_id}/flag"),
            token,
            serde_json::json!({"flag": 1}),
        )
        .await;
        assert!(s.is_client_error(), "flag must be forbidden, got {s}");
        let s = post_empty(&app, &format!("/cards/{card_id}/reset"), token).await;
        assert!(s.is_client_error(), "reset must be forbidden, got {s}");
    }

    // The owner (teacher) can act on their own card's deck.
    let s = post_empty(&app, &format!("/cards/{card_id}/suspend"), &owner_token).await;
    assert_eq!(s, StatusCode::OK);
    let s = patch_json(
        &app,
        &format!("/cards/{card_id}/flag"),
        &owner_token,
        serde_json::json!({"flag": 2}),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let s = post_empty(&app, &format!("/cards/{card_id}/reset"), &owner_token).await;
    assert_eq!(s, StatusCode::OK);
}
