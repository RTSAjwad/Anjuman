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

/// The bundle returns today/month/all for one filter in a single response, with
/// `card_counts` provided once.
#[tokio::test]
async fn stats_bundle_returns_today_month_all() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;
    let (uid, token) = create_user(&app, UserRole::Student).await;
    let card = seed_studiable_card(&app, uid, "review", 0, 1, 0).await;

    insert_review(&app, uid, card, 3, "review", 0, 1000).await; // today
    insert_review(&app, uid, card, 1, "review", 40, 1000).await; // last month+

    let (status, body) = get(&app, "/stats/bundle", &token).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["today"]["period"], "today");
    assert_eq!(body["today"]["reviews"].as_i64(), Some(1));
    assert_eq!(body["month"]["period"], "month");
    assert_eq!(body["month"]["reviews"].as_i64(), Some(1));
    assert_eq!(body["all"]["period"], "all");
    assert_eq!(body["all"]["reviews"].as_i64(), Some(2));
    // card_counts is period-independent, provided once.
    assert_eq!(body["card_counts"]["total"].as_i64(), Some(1));
}

/// A deck filter applies to every period in the bundle.
#[tokio::test]
async fn stats_bundle_filters_apply_to_all_periods() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;
    let (uid, token) = create_user(&app, UserRole::Student).await;
    let card = seed_studiable_card(&app, uid, "review", 0, 1, 0).await;
    let deck_id: i64 = sqlx::query_scalar("SELECT deck_id FROM cards WHERE id = $1")
        .bind(card)
        .fetch_one(&app.db)
        .await
        .expect("deck id");
    insert_review(&app, uid, card, 3, "review", 0, 1000).await;
    insert_review(&app, uid, card, 3, "review", 40, 1000).await;

    // Matching deck → counts present in every period.
    let (status, ok) = get(&app, &format!("/stats/bundle?deck_id={deck_id}"), &token).await;
    assert_eq!(status, StatusCode::OK, "{ok}");
    assert_eq!(ok["all"]["reviews"].as_i64(), Some(2), "{ok}");
    assert_eq!(ok["card_counts"]["total"].as_i64(), Some(1), "{ok}");

    // Non-matching deck → every period empty.
    let (_, none) = get(&app, "/stats/bundle?deck_id=999999", &token).await;
    assert_eq!(none["today"]["reviews"].as_i64(), Some(0));
    assert_eq!(none["month"]["reviews"].as_i64(), Some(0));
    assert_eq!(none["all"]["reviews"].as_i64(), Some(0));
    assert_eq!(none["card_counts"]["total"].as_i64(), Some(0));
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

    assert_eq!(body["state_reviews"]["new_count"].as_i64(), Some(2));
    assert_eq!(body["state_reviews"]["learning"].as_i64(), Some(1));
    assert_eq!(body["state_reviews"]["review"].as_i64(), Some(2));
    assert_eq!(body["state_reviews"]["relearning"].as_i64(), Some(0));

    // average rating = (1+2+3+3+4)/5 = 2.6
    assert_eq!(body["average_rating"].as_f64(), Some(2.6));
}

/// Card-state counts reflect the caller's *current* scheduling state (not the
/// period). Buckets are mutually exclusive (Anki semantics): a suspended review
/// card is counted only as `suspended`.
#[tokio::test]
async fn stats_card_state_counts_reflect_current_state() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;
    let (uid, token) = create_user(&app, UserRole::Student).await;

    seed_studiable_card(&app, uid, "new", 0, 0, 0).await;
    seed_studiable_card(&app, uid, "learning", 0, 1, 0).await;
    let review_card = seed_studiable_card(&app, uid, "review", 0, 3, 0).await;

    // Suspending the review card makes it count *only* as suspended (exclusive
    // buckets), not as review/young.
    sqlx::query("UPDATE student_card_states SET suspended = TRUE WHERE card_id = $1")
        .bind(review_card)
        .execute(&app.db)
        .await
        .expect("suspend card");

    let (status, body) = get(&app, "/stats?period=all", &token).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let cc = &body["card_counts"];
    assert_eq!(cc["new_count"].as_i64(), Some(1));
    assert_eq!(cc["learning"].as_i64(), Some(1));
    assert_eq!(cc["review"].as_i64(), Some(0));
    assert_eq!(cc["young"].as_i64(), Some(0));
    assert_eq!(cc["mature"].as_i64(), Some(0));
    assert_eq!(cc["relearning"].as_i64(), Some(0));
    assert_eq!(cc["suspended"].as_i64(), Some(1));
    assert_eq!(cc["buried"].as_i64(), Some(0));
    assert_eq!(cc["total"].as_i64(), Some(3));
}

/// US-10.x — review cards split into young (< 21 days) and mature (≥ 21 days),
/// and `review` equals `young + mature`.
#[tokio::test]
async fn card_counts_split_review_into_young_mature() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;
    let (uid, token) = create_user(&app, UserRole::Student).await;

    let young = seed_studiable_card(&app, uid, "review", 0, 3, 0).await;
    let mature = seed_studiable_card(&app, uid, "review", 0, 3, 0).await;

    // Give them current intervals: 5 days (young) and 30 days (mature).
    sqlx::query(
        "UPDATE student_card_states SET last_reviewed_at = now() - make_interval(days => $2), due_at = now() WHERE card_id = $1",
    )
    .bind(young)
    .bind(5_i32)
    .execute(&app.db)
    .await
    .expect("set young interval");
    sqlx::query(
        "UPDATE student_card_states SET last_reviewed_at = now() - make_interval(days => $2), due_at = now() WHERE card_id = $1",
    )
    .bind(mature)
    .bind(30_i32)
    .execute(&app.db)
    .await
    .expect("set mature interval");

    let (status, body) = get(&app, "/stats?period=all", &token).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let cc = &body["card_counts"];
    assert_eq!(cc["young"].as_i64(), Some(1), "{body}");
    assert_eq!(cc["mature"].as_i64(), Some(1), "{body}");
    assert_eq!(cc["review"].as_i64(), Some(2), "review == young + mature");
}

/// US-10.x — buckets are mutually exclusive (suspended > buried > state) and the
/// seven buckets sum to `total`.
#[tokio::test]
async fn card_counts_buckets_are_exclusive_and_sum_to_total() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;
    let (uid, token) = create_user(&app, UserRole::Student).await;

    seed_studiable_card(&app, uid, "new", 0, 0, 0).await;
    seed_studiable_card(&app, uid, "learning", 0, 1, 0).await;
    let young = seed_studiable_card(&app, uid, "review", 0, 3, 0).await;
    let suspended = seed_studiable_card(&app, uid, "review", 0, 3, 0).await;
    let buried = seed_studiable_card(&app, uid, "review", 0, 3, 0).await;

    sqlx::query("UPDATE student_card_states SET last_reviewed_at = now() - make_interval(days => 5), due_at = now() WHERE card_id = $1")
        .bind(young)
        .execute(&app.db)
        .await
        .expect("set young interval");
    sqlx::query("UPDATE student_card_states SET suspended = TRUE WHERE card_id = $1")
        .bind(suspended)
        .execute(&app.db)
        .await
        .expect("suspend card");
    sqlx::query("UPDATE student_card_states SET buried_at = now(), bury_reason = 'user' WHERE card_id = $1")
        .bind(buried)
        .execute(&app.db)
        .await
        .expect("bury card");

    let (status, body) = get(&app, "/stats?period=all", &token).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let cc = &body["card_counts"];
    assert_eq!(cc["new_count"].as_i64(), Some(1), "{body}");
    assert_eq!(cc["learning"].as_i64(), Some(1), "{body}");
    assert_eq!(cc["young"].as_i64(), Some(1), "{body}");
    assert_eq!(cc["mature"].as_i64(), Some(0), "{body}");
    assert_eq!(cc["suspended"].as_i64(), Some(1), "{body}");
    assert_eq!(cc["buried"].as_i64(), Some(1), "{body}");
    assert_eq!(cc["total"].as_i64(), Some(5), "{body}");

    // The seven exclusive buckets sum to total.
    let sum = ["new_count", "learning", "relearning", "young", "mature", "suspended", "buried"]
        .iter()
        .map(|k| cc[k].as_i64().unwrap())
        .sum::<i64>();
    assert_eq!(sum, cc["total"].as_i64().unwrap(), "buckets must sum to total");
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

/// US-10.2 — `GET /stats/intervals` reports the current interval/stability/
/// difficulty distributions and the interval/stability trends from the stored
/// pre-review snapshots.
#[tokio::test]
async fn stats_intervals_reports_distributions_and_trends() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;
    let (uid, token) = create_user(&app, UserRole::Student).await;
    let card = seed_studiable_card(&app, uid, "review", 0, 3, 0).await;

    // Make the card a mature review card: a 10-day interval, stability 10,
    // difficulty 5 — so the *current* distributions each have one bucket.
    let last = Utc::now() - Duration::days(10);
    sqlx::query(
        "UPDATE student_card_states \
         SET stability = 10.0, difficulty = 5.0, last_reviewed_at = $3, due_at = $4 \
         WHERE student_id = $1 AND card_id = $2",
    )
    .bind(uid)
    .bind(card)
    .bind(last)
    .bind(Utc::now())
    .execute(&app.db)
    .await
    .expect("update card state");

    // Two reviews *today* with pre-review snapshots (interval 5d, stability 8).
    for _ in 0..2 {
        sqlx::query(
            "INSERT INTO reviews (student_id, card_id, rating, reviewed_at, state_before, interval_before, stability_before) \
             VALUES ($1, $2, 3, $3, 'review', 5, 8.0)",
        )
        .bind(uid)
        .bind(card)
        .bind(Utc::now())
        .execute(&app.db)
        .await
        .expect("insert review snapshot");
    }

    let (status, body) = get(&app, "/stats/intervals", &token).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // Current interval distribution: one card at 10 days.
    let idist = body["interval_distribution"].as_array().expect("interval_distribution");
    assert_eq!(idist.len(), 1, "{body}");
    assert_eq!(idist[0]["value"].as_i64(), Some(10));
    assert_eq!(idist[0]["count"].as_i64(), Some(1));

    // Current stability distribution: one card, stability rounds to 10.
    let sdist = body["stability_distribution"].as_array().expect("stability_distribution");
    assert_eq!(sdist[0]["value"].as_i64(), Some(10));

    // Current difficulty distribution: one card at difficulty 5.
    let ddist = body["difficulty_distribution"].as_array().expect("difficulty_distribution");
    assert_eq!(ddist[0]["value"].as_i64(), Some(5));

    // Trends: one review day each, averaging the snapshots (5.0 / 8.0).
    let itrend = body["interval_trend"].as_array().expect("interval_trend");
    assert_eq!(itrend.len(), 1, "{body}");
    assert!((itrend[0]["average"].as_f64().unwrap() - 5.0).abs() < 1e-9);

    let strend = body["stability_trend"].as_array().expect("stability_trend");
    assert_eq!(strend.len(), 1, "{body}");
    assert!((strend[0]["average"].as_f64().unwrap() - 8.0).abs() < 1e-9);
}

/// US-10.2 — the answer path records `interval_before` (for review-state cards)
/// and `stability_before` on the `reviews` row.
#[tokio::test]
async fn apply_review_records_interval_and_stability_snapshots() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;
    let (uid, _token) = create_user(&app, UserRole::Student).await;
    let card = seed_studiable_card(&app, uid, "review", 0, 3, 0).await;

    let last = Utc::now() - Duration::days(10);
    sqlx::query(
        "UPDATE student_card_states \
         SET stability = 10.0, difficulty = 5.0, last_reviewed_at = $3, due_at = $4 \
         WHERE student_id = $1 AND card_id = $2",
    )
    .bind(uid)
    .bind(card)
    .bind(last)
    .bind(Utc::now())
    .execute(&app.db)
    .await
    .expect("update card state");

    anjuman_server::handlers::reviews::apply_review(&app.db, uid, card, 3, None)
        .await
        .expect("apply review");

    let row: (Option<i64>, Option<f64>) = sqlx::query_as(
        "SELECT interval_before, stability_before FROM reviews \
         WHERE student_id = $1 AND card_id = $2 ORDER BY id DESC LIMIT 1",
    )
    .bind(uid)
    .bind(card)
    .fetch_one(&app.db)
    .await
    .expect("read review snapshot");

    assert_eq!(row.0, Some(10), "interval_before should be the 10-day interval");
    assert!(
        (row.1.expect("stability_before present") - 10.0).abs() < 1e-9,
        "stability_before should be the pre-review stability"
    );
}
