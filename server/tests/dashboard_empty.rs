//! Regression: `GET /dashboard` must not 500 when a teacher's class has no
//! student reviews. Both retention aggregates use `SUM(...)` with no `GROUP BY`,
//! which yields NULL (not 0) over an empty set — `COALESCE(..., 0)` keeps the
//! `i64` decode valid. Surfaced by the seed-smoke fixture.

mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use tower::ServiceExt;

async fn get_dashboard(app: &common::TestApp, token: &str) -> (StatusCode, serde_json::Value) {
    let res = app
        .app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/dashboard")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (status, json)
}

#[tokio::test]
async fn dashboard_with_class_but_no_reviews_is_ok() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;

    let (teacher_id, teacher_token) =
        common::create_user(&app, common::UserRole::Teacher).await;
    let (student_id, _student_token) =
        common::create_user(&app, common::UserRole::Student).await;

    // A class owned by the teacher, with one student and zero reviews.
    let class_id: i64 = sqlx::query_scalar(
        "INSERT INTO classes (school_id, name, created_by) VALUES (1, 'Empty Class', $1) RETURNING id",
    )
    .bind(teacher_id)
    .fetch_one(&app.db)
    .await
    .expect("insert class");
    sqlx::query(
        "INSERT INTO class_members (class_id, user_id, role, joined_at) \
         VALUES ($1, $2, 'student', NOW())",
    )
    .bind(class_id)
    .bind(student_id)
    .execute(&app.db)
    .await
    .expect("insert member");

    let (status, body) = get_dashboard(&app, &teacher_token).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "dashboard must not 500 on a class with no reviews, got body: {body}"
    );

    // Aggregates decode to 0 (not NULL-error).
    assert_eq!(body["average_retention"], 0.0);
    assert_eq!(body["total_students"], 1);
    assert_eq!(body["reviews_today"], 0);

    let class_card = &body["classes"][0];
    assert_eq!(class_card["class_id"], class_id);
    assert_eq!(class_card["student_count"], 1);
    assert_eq!(class_card["avg_retention"], 0.0);
    assert!(class_card["last_activity"].is_null());
}
