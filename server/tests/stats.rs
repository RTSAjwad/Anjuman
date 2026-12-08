//! US-10.1 — single-user statistics (`GET /stats`).
//!
//! Verifies the period filter, answer-button histogram, prior-state histogram,
//! and current card-state counts against a real Postgres test database.

mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use chrono::{Duration, Utc};
use common::{UserRole, create_user, seed_studiable_card};
use http_body_util::BodyExt;
use serde_json::Value;
use tower::ServiceExt;

async fn get(app: &common::TestApp, path: &str, token: &str) -> (StatusCode, Value) {
    let res = app
        .app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(path)
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    let json: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, json)
}

/// Insert one review row at `age_days` days in the past.
async fn insert_review(
    app: &common::TestApp,
    student_id: i64,
    card_id: i64,
    rating: i64,
    state_before: &str,
    age_days: i64,
    response_time_ms: i64,
) {
    let reviewed_at = Utc::now() - Duration::days(age_days);
    sqlx::query(
        "INSERT INTO reviews (student_id, card_id, rating, reviewed_at, response_time_ms, state_before) \
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(student_id)
    .bind(card_id)
    .bind(rating)
    .bind(reviewed_at)
    .bind(response_time_ms)
    .bind(state_before)
    .execute(&app.db)
    .await
    .expect("insert review");
}

/// `period` filters the review count: today excludes older reviews, all includes
/// everything. Default is `month`.
#[tokio::test]
async fn stats_period_filters_reviews() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;
    let (uid, token) = create_user(&app, UserRole::Student).await;
    let card = seed_studiable_card(&app, uid, "review", 0, 1, 0).await;

    insert_review(&app, uid, card, 3, "review", 0, 2000).await; // today
    insert_review(&app, uid, card, 3, "review", 0, 2000).await; // today
    insert_review(&app, uid, card, 3, "review", 40, 2000).await; // last month+

    let (status, today) = get(&app, "/stats?period=today", &token).await;
    assert_eq!(status, StatusCode::OK, "{today}");
    assert_eq!(today["period"], "today");
    assert_eq!(today["reviews"].as_i64(), Some(2));
    assert_eq!(today["time_spent_seconds"].as_i64(), Some(4)); // 2 × 2000ms

    let (_, all) = get(&app, "/stats?period=all", &token).await;
    assert_eq!(all["reviews"].as_i64(), Some(3));
    assert_eq!(all["time_spent_seconds"].as_i64(), Some(6));

    // No `period` defaults to `month`, which includes today's two reviews and
    // excludes the 40-day-old one.
    let (_, defaulted) = get(&app, "/stats", &token).await;
    assert_eq!(defaulted["period"], "month");
    assert_eq!(defaulted["reviews"].as_i64(), Some(2));
}

/// Answer-button histogram buckets ratings 1..=4 into Again/Hard/Good/Easy, and
/// the prior-state histogram buckets by `state_before`.
#[tokio::test]
async fn stats_histograms_bucket_by_rating_and_state() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;
    let (uid, token) = create_user(&app, UserRole::Student).await;
    let card = seed_studiable_card(&app, uid, "review", 0, 1, 0).await;

    insert_review(&app, uid, card, 1, "review", 0, 1000).await; // Again / review
    insert_review(&app, uid, card, 2, "learning", 0, 1000).await; // Hard / learning
    insert_review(&app, uid, card, 3, "new", 0, 1000).await; // Good / new
    insert_review(&app, uid, card, 3, "new", 0, 1000).await; // Good / new
    insert_review(&app, uid, card, 4, "review", 0, 1000).await; // Easy / review

    let (status, body) = get(&app, "/stats?period=all", &token).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    assert_eq!(body["answer_buttons"]["again"].as_i64(), Some(1));
    assert_eq!(body["answer_buttons"]["hard"].as_i64(), Some(1));
    assert_eq!(body["answer_buttons"]["good"].as_i64(), Some(2));
    assert_eq!(body["answer_buttons"]["easy"].as_i64(), Some(1));

    assert_eq!(body["state_reviews"]["new"].as_i64(), Some(2));
    assert_eq!(body["state_reviews"]["learning"].as_i64(), Some(1));
    assert_eq!(body["state_reviews"]["review"].as_i64(), Some(2));
    assert_eq!(body["state_reviews"]["relearning"].as_i64(), Some(0));

    // average rating = (1+2+3+3+4)/5 = 2.6
    assert_eq!(body["average_rating"].as_f64(), Some(2.6));
}

/// Card-state counts reflect the caller's *current* scheduling state (not the
/// period), including suspended and buried.
#[tokio::test]
async fn stats_card_state_counts_reflect_current_state() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;
    let (uid, token) = create_user(&app, UserRole::Student).await;

    seed_studiable_card(&app, uid, "new", 0, 0, 0).await;
    seed_studiable_card(&app, uid, "learning", 0, 1, 0).await;
    let review_card = seed_studiable_card(&app, uid, "review", 0, 3, 0).await;

    // Suspend the review card so it also counts under `suspended`.
    sqlx::query("UPDATE student_card_states SET suspended = TRUE WHERE card_id = $1")
        .bind(review_card)
        .execute(&app.db)
        .await
        .expect("suspend card");

    let (status, body) = get(&app, "/stats?period=all", &token).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let cc = &body["card_counts"];
    assert_eq!(cc["new"].as_i64(), Some(1));
    assert_eq!(cc["learning"].as_i64(), Some(1));
    assert_eq!(cc["review"].as_i64(), Some(1));
    assert_eq!(cc["relearning"].as_i64(), Some(0));
    assert_eq!(cc["suspended"].as_i64(), Some(1));
    assert_eq!(cc["buried"].as_i64(), Some(0));
    assert_eq!(cc["total"].as_i64(), Some(3));
}

/// An unknown `period` is a 400.
#[tokio::test]
async fn stats_invalid_period_is_rejected() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;
    let (_uid, token) = create_user(&app, UserRole::Student).await;

    let (status, _) = get(&app, "/stats?period=decade", &token).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}
