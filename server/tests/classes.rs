//! Tests for class access control (admin behaves as teacher — no admin trump).
//!
//! Matches the deck-governance model: the `Admin` role grants no special class
//! visibility or management; an admin (like a teacher) can list/see/manage only
//! classes they own or are members of, and can delete only classes they created.

mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::{UserRole, create_user};
use http_body_util::BodyExt;
use tower::ServiceExt;

async fn send(
    app: &common::TestApp,
    method: &str,
    path: &str,
    token: &str,
    body: serde_json::Value,
) -> (StatusCode, serde_json::Value) {
    let res = app
        .app
        .clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(path)
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    let json: serde_json::Value =
        serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (status, json)
}

async fn create_class(app: &common::TestApp, token: &str, name: &str) -> i64 {
    let (status, json) = send(
        app,
        "POST",
        "/classes",
        token,
        serde_json::json!({ "name": name }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create_class: {json}");
    json["id"].as_i64().expect("class id")
}

/// A teacher creates a class. An unrelated admin (and an unrelated teacher) can
/// neither list it, view its roster, nor delete it — admin parity with teachers.
#[tokio::test]
async fn admin_has_no_schoolwide_class_access() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;
    let (owner_id, owner_token) = create_user(&app, UserRole::Teacher).await;
    let (_admin_id, admin_token) = create_user(&app, UserRole::Admin).await;
    let (_other_id, other_token) = create_user(&app, UserRole::Teacher).await;

    let class_id = create_class(&app, &owner_token, "Biology 101").await;

    // Admin list sees no class (not an owner/member).
    let (status, list) = send(&app, "GET", "/classes", &admin_token, serde_json::Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    let ids: Vec<i64> = list
        .as_array()
        .map(|a| a.iter().filter_map(|c| c["id"].as_i64()).collect())
        .unwrap_or_default();
    assert!(
        !ids.contains(&class_id),
        "admin must not see another teacher's class: {list}"
    );

    // Admin cannot view the roster.
    let (status, _) = send(
        &app,
        "GET",
        &format!("/classes/{class_id}/roster"),
        &admin_token,
        serde_json::Value::Null,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Admin cannot delete it (only the creator may).
    let (status, _) = send(
        &app,
        "DELETE",
        &format!("/classes/{class_id}"),
        &admin_token,
        serde_json::Value::Null,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // An unrelated teacher likewise cannot delete/see it.
    let (status, _) = send(
        &app,
        "DELETE",
        &format!("/classes/{class_id}"),
        &other_token,
        serde_json::Value::Null,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // The owner still can (delete succeeds).
    let (status, _) = send(
        &app,
        "DELETE",
        &format!("/classes/{class_id}"),
        &owner_token,
        serde_json::Value::Null,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let _ = owner_id;
}

/// An admin who **creates** a class can manage it (roster) and delete it,
/// exactly like a teacher-owner.
#[tokio::test]
async fn admin_creator_manages_own_class() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;
    let (_admin_id, admin_token) = create_user(&app, UserRole::Admin).await;

    let class_id = create_class(&app, &admin_token, "Physics").await;

    // Admin-owner sees it in their list.
    let (status, list) = send(&app, "GET", "/classes", &admin_token, serde_json::Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    let ids: Vec<i64> = list
        .as_array()
        .map(|a| a.iter().filter_map(|c| c["id"].as_i64()).collect())
        .unwrap_or_default();
    assert!(ids.contains(&class_id), "admin-owner must see their class");

    // Admin-owner can view roster and delete.
    let (status, _) = send(
        &app,
        "GET",
        &format!("/classes/{class_id}/roster"),
        &admin_token,
        serde_json::Value::Null,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, _) = send(
        &app,
        "DELETE",
        &format!("/classes/{class_id}"),
        &admin_token,
        serde_json::Value::Null,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}
