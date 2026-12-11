//! `POST /users` is admin-only and school-scoped.
//!
//! Registration is out of scope for the frontend (ROADMAP US-4.2), and the
//! endpoint previously let an **unauthenticated** caller mint a user with any
//! role in any school — a privilege-escalation hole (create an admin, log in as
//! it). These tests pin the fix: auth required, admin required, and the new
//! user is confined to the caller's own school.

mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

use common::{UserRole, create_user};

/// POST a create-user body, optionally with a bearer token.
async fn post_user(
    app: &common::TestApp,
    token: Option<&str>,
    body: Value,
) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .method("POST")
        .uri("/users")
        .header("content-type", "application/json");
    if let Some(t) = token {
        builder = builder.header("authorization", format!("Bearer {t}"));
    }
    let res = app
        .app
        .clone()
        .oneshot(builder.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    let json: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, json)
}

fn create_body(school_id: i64, email: &str, role: &str) -> Value {
    json!({
        "school_id": school_id,
        "email": email,
        "password": "newpass123",
        "role": role,
        "first_name": "New",
        "last_name": "User",
    })
}

/// Unauthenticated creation is rejected (401) — no anonymous signup.
#[tokio::test]
async fn create_user_requires_authentication() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;

    let (status, body) =
        post_user(&app, None, create_body(1, "anon@test.local", "admin")).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "anonymous create must be rejected: {body}"
    );

    // Nothing was created.
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users WHERE email = $1")
        .bind("anon@test.local")
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(count, 0, "no row should be written: {body}");
}

/// Non-admins (teachers, students) are rejected (403); no privilege escalation.
#[tokio::test]
async fn create_user_requires_admin() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;

    let (_tid, teacher_token) = create_user(&app, UserRole::Teacher).await;
    let (_sid, student_token) = create_user(&app, UserRole::Student).await;

    for (token, label) in [
        (&teacher_token, "teacher"),
        (&student_token, "student"),
    ] {
        let email = format!("{label}@test.local");
        let (status, body) = post_user(&app, Some(token), create_body(1, &email, "admin")).await;
        assert_eq!(
            status,
            StatusCode::FORBIDDEN,
            "{label} must not create users: {body}"
        );
    }
}

/// An admin creates a user in their own school; the row persists and can log in.
#[tokio::test]
async fn admin_creates_user_in_own_school() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;

    let (_admin_id, admin_token) = create_user(&app, UserRole::Admin).await;

    let (status, body) =
        post_user(&app, Some(&admin_token), create_body(1, "fresh@test.local", "teacher")).await;
    assert_eq!(status, StatusCode::OK, "admin create should succeed: {body}");
    assert_eq!(body["email"], "fresh@test.local");
    assert_eq!(body["role"], "teacher");
    assert_eq!(body["school_id"], 1);

    // The user was stored in school 1 with the requested role.
    let row: (i64, String) =
        sqlx::query_as("SELECT school_id, role::text FROM users WHERE email = $1")
            .bind("fresh@test.local")
            .fetch_one(&app.db)
            .await
            .unwrap();
    assert_eq!(row.0, 1);
    assert_eq!(row.1, "teacher");

    // The stored Argon2 hash verifies through the real login endpoint.
    let res = app
        .app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/auth/login")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"email": "fresh@test.local", "password": "newpass123"}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK, "created user should be able to log in");
}

/// An admin cannot create a user outside their own school (403, no cross-school).
#[tokio::test]
async fn admin_cannot_create_user_outside_own_school() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;

    let (_admin_id, admin_token) = create_user(&app, UserRole::Admin).await;

    let (status, body) =
        post_user(&app, Some(&admin_token), create_body(2, "elsewhere@test.local", "student")).await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "cross-school create must be rejected: {body}"
    );

    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users WHERE email = $1")
        .bind("elsewhere@test.local")
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(count, 0, "no out-of-school row should be written: {body}");
}
