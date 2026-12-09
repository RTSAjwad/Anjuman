//! Attention dedup semantics: the dashboard emits **per-class** rows. An
//! active-but-low-retention student in two classes must appear once per class
//! (with distinct `class_name`), not once globally. The shell keys by
//! student/class/reason, so per-class is the expected shape.

mod common;

use std::collections::HashSet;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use chrono::{Duration, Utc};
use http_body_util::BodyExt;
use tower::ServiceExt;

#[tokio::test]
async fn low_retention_rows_are_per_class() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;

    let (teacher_id, token) = common::create_user(&app, common::UserRole::Teacher).await;
    let (student_id, _) = common::create_user(&app, common::UserRole::Student).await;

    // Two classes, both owned by the teacher, both containing the student.
    let mut class_names = Vec::new();
    for name in ["Alpha", "Beta"] {
        let cid: i64 = sqlx::query_scalar(
            "INSERT INTO classes (school_id, name, created_by) VALUES (1, $1, $2) RETURNING id",
        )
        .bind(name)
        .bind(teacher_id)
        .fetch_one(&app.db)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO class_members (class_id, user_id, role, joined_at) \
             VALUES ($1, $2, 'student', NOW())",
        )
        .bind(cid)
        .bind(student_id)
        .execute(&app.db)
        .await
        .unwrap();
        class_names.push(name.to_string());
    }

    // A card to attach reviews to.
    let card_id = common::seed_studiable_card(&app, student_id, "review", 0, 5, 0).await;

    // 15 recent reviews (all within ~2 days), 5 good → active but low retention.
    for i in 0..15i64 {
        let rating: i64 = if i % 3 == 0 { 3 } else { 1 };
        let at = Utc::now() - Duration::hours(i * 3);
        sqlx::query(
            "INSERT INTO reviews (student_id, card_id, rating, reviewed_at, \
             state_before, interval_before, stability_before) \
             VALUES ($1, $2, $3, $4, 'review', 5, 8.0)",
        )
        .bind(student_id)
        .bind(card_id)
        .bind(rating)
        .bind(at)
        .execute(&app.db)
        .await
        .unwrap();
    }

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
    assert_eq!(res.status(), StatusCode::OK);
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();

    let rows: Vec<_> = body["attention_needed"]
        .as_array()
        .expect("attention_needed array")
        .iter()
        .filter(|a| a["student_id"] == student_id)
        .collect();

    assert_eq!(
        rows.len(),
        2,
        "one low_retention row per class, body: {body}"
    );
    assert!(
        rows.iter().all(|a| a["reason"] == "low_retention"),
        "student is active, so only low_retention applies, body: {body}"
    );
    let names: HashSet<&str> = rows
        .iter()
        .map(|a| a["class_name"].as_str().expect("class_name"))
        .collect();
    let expected: HashSet<&str> = class_names.iter().map(String::as_str).collect();
    assert_eq!(names, expected, "rows should span both classes");
}
