//! Stage 10 (US-10.3..10.10) — analytics/statistics endpoints beyond US-10.1/10.2.

mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use chrono::{Timelike, Utc};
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

/// Insert one review now with the given rating/state, plus snapshots.
async fn review_now(
    app: &common::TestApp,
    student_id: i64,
    card_id: i64,
    rating: i64,
    state_before: &str,
) {
    sqlx::query(
        "INSERT INTO reviews (student_id, card_id, rating, reviewed_at, state_before, interval_before, stability_before) \
         VALUES ($1, $2, $3, $4, $5, 5, 8.0)",
    )
    .bind(student_id)
    .bind(card_id)
    .bind(rating)
    .bind(Utc::now())
    .bind(state_before)
    .execute(&app.db)
    .await
    .expect("insert review");
}

/// The card's deck_id / note_type_id / note_id.
async fn card_context(app: &common::TestApp, card_id: i64) -> (i64, i64, i64) {
    let row: (i64, i64, i64) = sqlx::query_as(
        "SELECT c.deck_id, n.note_type_id, c.note_id FROM cards c JOIN notes n ON n.id = c.note_id WHERE c.id = $1",
    )
    .bind(card_id)
    .fetch_one(&app.db)
    .await
    .expect("card context");
    row
}

/// Insert one review with explicit state/rating/interval/age.
async fn insert_ab_review(
    app: &common::TestApp,
    student_id: i64,
    card_id: i64,
    rating: i64,
    state_before: &str,
    interval_before: Option<i64>,
    age_days: i64,
) {
    let reviewed_at = Utc::now() - chrono::Duration::days(age_days);
    sqlx::query(
        "INSERT INTO reviews (student_id, card_id, rating, reviewed_at, state_before, interval_before, stability_before) \
         VALUES ($1, $2, $3, $4, $5, $6, 8.0)",
    )
    .bind(student_id)
    .bind(card_id)
    .bind(rating)
    .bind(reviewed_at)
    .bind(state_before)
    .bind(interval_before)
    .execute(&app.db)
    .await
    .expect("insert ab review");
}

fn find_bucket<'a>(body: &'a Value, name: &str) -> &'a Value {
    body["buckets"]
        .as_array()
        .expect("buckets")
        .iter()
        .find(|b| b["bucket"].as_str() == Some(name))
        .unwrap_or_else(|| panic!("bucket {name} present in {body}"))
}

/// Answer buttons cross-tab by state bucket × rating (relearning folds into
/// learning; review splits by interval at 21 days).
#[tokio::test]
async fn answer_buttons_buckets_by_state_and_rating() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;
    let (uid, token) = create_user(&app, UserRole::Student).await;
    let card = seed_studiable_card(&app, uid, "review", 0, 3, 0).await;

    insert_ab_review(&app, uid, card, 3, "learning", None, 0).await; // learning.good
    insert_ab_review(&app, uid, card, 4, "review", Some(10), 0).await; // young.easy
    insert_ab_review(&app, uid, card, 2, "review", Some(30), 0).await; // mature.hard
    insert_ab_review(&app, uid, card, 1, "relearning", None, 0).await; // learning.again

    let (status, body) = get(&app, "/stats/answer-buttons?period=all", &token).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let learning = find_bucket(&body, "learning");
    assert_eq!(learning["good"].as_i64(), Some(1), "{body}");
    assert_eq!(learning["again"].as_i64(), Some(1), "{body}");
    let young = find_bucket(&body, "young");
    assert_eq!(young["easy"].as_i64(), Some(1), "{body}");
    let mature = find_bucket(&body, "mature");
    assert_eq!(mature["hard"].as_i64(), Some(1), "{body}");
}

/// New (first-time) reviews are excluded; a deck filter narrows every bucket.
#[tokio::test]
async fn answer_buttons_excludes_new_and_applies_filters() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;
    let (uid, token) = create_user(&app, UserRole::Student).await;
    let card = seed_studiable_card(&app, uid, "review", 0, 3, 0).await;
    let (deck_id, _, _) = card_context(&app, card).await;

    insert_ab_review(&app, uid, card, 3, "new", None, 0).await; // excluded
    insert_ab_review(&app, uid, card, 3, "review", Some(5), 0).await; // young.good

    let (_, body) = get(&app, "/stats/answer-buttons?period=all", &token).await;
    let total: i64 = body["buckets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| {
            ["again", "hard", "good", "easy"]
                .iter()
                .map(|k| b[k].as_i64().unwrap())
                .sum::<i64>()
        })
        .sum();
    assert_eq!(total, 1, "new is excluded, only the review counts: {body}");

    // Non-matching deck filter → all zero.
    let (_, none) = get(
        &app,
        &format!("/stats/answer-buttons?period=all&deck_id=999999"),
        &token,
    )
    .await;
    assert_eq!(find_bucket(&none, "young")["good"].as_i64(), Some(0), "{none}");

    // Matching deck filter → the review counts.
    let (_, ok) = get(
        &app,
        &format!("/stats/answer-buttons?period=all&deck_id={deck_id}"),
        &token,
    )
    .await;
    assert_eq!(find_bucket(&ok, "young")["good"].as_i64(), Some(1), "{ok}");
}

/// The 3-month and 1-year ranges bound `reviewed_at`.
#[tokio::test]
async fn answer_buttons_year_and_three_month_ranges() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;
    let (uid, token) = create_user(&app, UserRole::Student).await;
    let card = seed_studiable_card(&app, uid, "review", 0, 3, 0).await;

    insert_ab_review(&app, uid, card, 3, "review", Some(5), 10).await; // within 3m + 1y
    insert_ab_review(&app, uid, card, 3, "review", Some(5), 200).await; // only within 1y

    let sum = |body: &Value| -> i64 {
        body["buckets"]
            .as_array()
            .unwrap()
            .iter()
            .map(|b| {
                ["again", "hard", "good", "easy"]
                    .iter()
                    .map(|k| b[k].as_i64().unwrap())
                    .sum::<i64>()
            })
            .sum()
    };

    let (_, three) = get(&app, "/stats/answer-buttons?period=threemonths", &token).await;
    assert_eq!(sum(&three), 1, "{three}");
    let (_, year) = get(&app, "/stats/answer-buttons?period=year", &token).await;
    assert_eq!(sum(&year), 2, "{year}");
    let (_, all) = get(&app, "/stats/answer-buttons?period=all", &token).await;
    assert_eq!(sum(&all), 2, "{all}");
}

/// US-10.3 — retention overall + daily series.
#[tokio::test]
async fn retention_reports_overall_and_series() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;
    let (uid, token) = create_user(&app, UserRole::Student).await;
    let card = seed_studiable_card(&app, uid, "review", 0, 3, 0).await;

    // 3 good (>=3) + 1 again → 75% retention.
    review_now(&app, uid, card, 3, "review").await;
    review_now(&app, uid, card, 4, "review").await;
    review_now(&app, uid, card, 3, "review").await;
    review_now(&app, uid, card, 1, "review").await;

    let (status, body) = get(&app, "/stats/retention", &token).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["total_reviews"].as_i64(), Some(4));
    assert!((body["overall_retention"].as_f64().unwrap() - 0.75).abs() < 1e-9);
    let series = body["series"].as_array().expect("series");
    assert!(!series.is_empty());
    assert!((series[0]["retention"].as_f64().unwrap() - 0.75).abs() < 1e-9);
}

/// US-10.4 — `/stats` narrows by deck, note type, and tag.
#[tokio::test]
async fn stats_filter_by_deck_note_type_and_tag() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;
    let (uid, token) = create_user(&app, UserRole::Student).await;
    let card = seed_studiable_card(&app, uid, "review", 0, 3, 0).await;
    let (deck_id, note_type_id, note_id) = card_context(&app, card).await;
    review_now(&app, uid, card, 3, "review").await;

    // Attach the tag "biology" to the note.
    let tag_id: i64 = sqlx::query_scalar(
        "INSERT INTO tags (name) VALUES ('biology') RETURNING id",
    )
    .fetch_one(&app.db)
    .await
    .expect("insert tag");
    sqlx::query("INSERT INTO note_tags (note_id, tag_id) VALUES ($1, $2)")
        .bind(note_id)
        .bind(tag_id)
        .execute(&app.db)
        .await
        .expect("link tag");

    // Matching filters → 1 review; non-matching → 0.
    let (_, ok) = get(&app, &format!("/stats?period=all&deck_id={deck_id}"), &token).await;
    assert_eq!(ok["reviews"].as_i64(), Some(1), "{ok}");

    let (_, ok) = get(
        &app,
        &format!("/stats?period=all&note_type_id={note_type_id}"),
        &token,
    )
    .await;
    assert_eq!(ok["reviews"].as_i64(), Some(1), "{ok}");

    let (_, ok) = get(&app, "/stats?period=all&tag=biology", &token).await;
    assert_eq!(ok["reviews"].as_i64(), Some(1), "{ok}");

    let (_, none) = get(&app, "/stats?period=all&deck_id=999999", &token).await;
    assert_eq!(none["reviews"].as_i64(), Some(0), "{none}");

    let (_, none) = get(&app, "/stats?period=all&tag=nope", &token).await;
    assert_eq!(none["reviews"].as_i64(), Some(0), "{none}");
}

/// US-10.5 — activity reports hourly counts, the daily series, and streaks.
#[tokio::test]
async fn activity_reports_hourly_daily_and_streaks() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;
    let (uid, token) = create_user(&app, UserRole::Student).await;
    let card = seed_studiable_card(&app, uid, "review", 0, 3, 0).await;
    review_now(&app, uid, card, 3, "review").await;
    review_now(&app, uid, card, 3, "review").await;

    let (status, body) = get(&app, "/stats/activity", &token).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let hourly = body["hourly"].as_array().expect("hourly");
    let now_hour = Utc::now().hour() as i64;
    let bucket = hourly
        .iter()
        .find(|h| h["hour"].as_i64() == Some(now_hour))
        .expect("current hour bucket");
    assert_eq!(bucket["count"].as_i64(), Some(2));

    let daily = body["daily"].as_array().expect("daily");
    assert_eq!(daily.len(), 1);
    assert_eq!(daily[0]["reviews"].as_i64(), Some(2));
    assert_eq!(body["current_streak"].as_i64(), Some(1));
    assert_eq!(body["longest_streak"].as_i64(), Some(1));
}

/// US-10.7 — student detail carries per-deck/per-note-type breakdowns + attention.
#[tokio::test]
async fn student_detail_includes_breakdowns_and_attention() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;
    let (teacher_id, teacher_token) = create_user(&app, UserRole::Teacher).await;
    let (student_id, _student_token) = create_user(&app, UserRole::Student).await;

    // Teacher-owned class with the student enrolled.
    let class_id: i64 = sqlx::query_scalar(
        "INSERT INTO classes (school_id, name, created_by) VALUES (1, 'Bio', $1) RETURNING id",
    )
    .bind(teacher_id)
    .fetch_one(&app.db)
    .await
    .expect("insert class");
    sqlx::query(
        "INSERT INTO class_members (class_id, user_id, role, joined_at) VALUES ($1, $2, 'student'::membership_role, now())",
    )
    .bind(class_id)
    .bind(student_id)
    .execute(&app.db)
    .await
    .expect("enroll student");

    let card = seed_studiable_card(&app, student_id, "review", 0, 3, 0).await;
    for _ in 0..3 {
        review_now(&app, student_id, card, 4, "review").await;
    }

    let (status, body) = get(
        &app,
        &format!("/analytics/classes/{class_id}/students/{student_id}"),
        &teacher_token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    assert!(!body["per_deck"].as_array().expect("per_deck").is_empty());
    assert!(!body["per_note_type"].as_array().expect("per_note_type").is_empty());
    // Fresh reviews today → not inactive; high retention → likely no signals,
    // but the `attention` array must exist.
    assert!(body["attention"].is_array());
}

/// US-10.8 — class analytics carries retention series, state distribution, and
/// deck coverage.
#[tokio::test]
async fn class_analytics_includes_series_states_and_coverage() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;
    let (teacher_id, teacher_token) = create_user(&app, UserRole::Teacher).await;
    let (student_id, _student_token) = create_user(&app, UserRole::Student).await;

    let class_id: i64 = sqlx::query_scalar(
        "INSERT INTO classes (school_id, name, created_by) VALUES (1, 'Bio', $1) RETURNING id",
    )
    .bind(teacher_id)
    .fetch_one(&app.db)
    .await
    .expect("insert class");
    sqlx::query(
        "INSERT INTO class_members (class_id, user_id, role, joined_at) VALUES ($1, $2, 'student'::membership_role, now())",
    )
    .bind(class_id)
    .bind(student_id)
    .execute(&app.db)
    .await
    .expect("enroll student");

    // Student studies a card; the deck is assigned to the class.
    let card = seed_studiable_card(&app, student_id, "review", 0, 3, 0).await;
    let (deck_id, _, _) = card_context(&app, card).await;
    sqlx::query(
        "INSERT INTO deck_classes (deck_id, class_id, added_at) VALUES ($1, $2, now())",
    )
    .bind(deck_id)
    .bind(class_id)
    .execute(&app.db)
    .await
    .expect("assign deck to class");
    review_now(&app, student_id, card, 3, "review").await;

    let (status, body) = get(&app, &format!("/analytics/classes/{class_id}"), &teacher_token).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    assert!(!body["retention_series"].as_array().expect("retention_series").is_empty());
    assert_eq!(body["student_state_distribution"]["review"].as_i64(), Some(1));
    let coverage = body["deck_coverage"].as_array().expect("deck_coverage");
    assert_eq!(coverage.len(), 1);
    assert_eq!(coverage[0]["deck_id"].as_i64(), Some(deck_id));
}

/// US-10.9 — per-card difficulty report for a deck the teacher owns.
#[tokio::test]
async fn card_difficulty_ranks_cards_for_owner() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;
    let (teacher_id, teacher_token) = create_user(&app, UserRole::Teacher).await;
    let (student_id, _student_token) = create_user(&app, UserRole::Student).await;

    // Deck owned by the teacher.
    let card = seed_studiable_card(&app, teacher_id, "review", 0, 1, 0).await;
    let (deck_id, _, _) = card_context(&app, card).await;

    // A student answers the card "Again" a lot.
    for _ in 0..5 {
        review_now(&app, student_id, card, 1, "review").await;
    }

    let (status, body) = get(
        &app,
        &format!("/analytics/cards?deck_id={deck_id}"),
        &teacher_token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["deck_id"].as_i64(), Some(deck_id));
    let cards = body["cards"].as_array().expect("cards");
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0]["again_count"].as_i64(), Some(5));
    assert_eq!(cards[0]["stuck"].as_bool(), Some(true));
}

/// US-10.9 — a non-owner teacher cannot read another teacher's deck difficulty.
#[tokio::test]
async fn card_difficulty_forbidden_for_non_owner() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;
    let (owner_id, _owner_token) = create_user(&app, UserRole::Teacher).await;
    let (_other_id, other_token) = create_user(&app, UserRole::Teacher).await;

    let card = seed_studiable_card(&app, owner_id, "review", 0, 1, 0).await;
    let (deck_id, _, _) = card_context(&app, card).await;

    let (status, _) = get(
        &app,
        &format!("/analytics/cards?deck_id={deck_id}"),
        &other_token,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

/// US-10.10 — the export endpoint returns a CSV payload.
#[tokio::test]
async fn export_returns_csv() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;
    let (uid, token) = create_user(&app, UserRole::Student).await;
    let card = seed_studiable_card(&app, uid, "review", 0, 3, 0).await;
    review_now(&app, uid, card, 3, "review").await;
    review_now(&app, uid, card, 1, "review").await;

    let (status, body) = get(&app, "/stats/export?period=all", &token).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body["filename"].as_str().unwrap().ends_with(".csv"));
    let csv = body["csv"].as_str().expect("csv");
    assert!(csv.starts_with("date,reviews,retention"), "{csv}");
    assert_eq!(csv.lines().count(), 2, "header + one day: {csv}");
}

// ---------------------------------------------------------------------------
// Anki "Reviews" per-day graph (review counts)
// ---------------------------------------------------------------------------

async fn insert_rc_review(
    app: &common::TestApp,
    student_id: i64,
    card_id: i64,
    rating: i64,
    state_before: &str,
    interval_before: Option<i64>,
    age_days: i64,
    response_ms: Option<i64>,
) {
    let reviewed_at = Utc::now() - chrono::Duration::days(age_days);
    sqlx::query(
        "INSERT INTO reviews (student_id, card_id, rating, reviewed_at, response_time_ms, state_before, interval_before) \
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(student_id)
    .bind(card_id)
    .bind(rating)
    .bind(reviewed_at)
    .bind(response_ms)
    .bind(state_before)
    .bind(interval_before)
    .execute(&app.db)
    .await
    .expect("insert rc review");
}

fn day_at<'a>(body: &'a Value, offset: i64) -> &'a Value {
    body["days"]
        .as_array()
        .expect("days")
        .iter()
        .find(|d| d["day_offset"].as_i64() == Some(offset))
        .unwrap_or_else(|| panic!("day_offset {offset} present in {body}"))
}

/// Buckets: new+learning→learn, relearning→relearn, review split at 21 days.
#[tokio::test]
async fn review_counts_buckets_by_state() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;
    let (uid, token) = create_user(&app, UserRole::Student).await;
    let card = seed_studiable_card(&app, uid, "review", 0, 3, 0).await;

    insert_rc_review(&app, uid, card, 3, "new", None, 0, Some(1000)).await; // learn
    insert_rc_review(&app, uid, card, 3, "learning", None, 0, Some(1000)).await; // learn
    insert_rc_review(&app, uid, card, 1, "relearning", None, 0, Some(1000)).await; // relearn
    insert_rc_review(&app, uid, card, 3, "review", Some(10), 0, Some(1000)).await; // young
    insert_rc_review(&app, uid, card, 3, "review", Some(30), 0, Some(1000)).await; // mature

    let (status, body) = get(&app, "/stats/review-counts?period=month", &token).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["period_days"].as_i64(), Some(30));
    assert_eq!(body["days"].as_array().expect("days").len(), 30);
    assert_eq!(body["days"].as_array().unwrap()[29]["day_offset"].as_i64(), Some(0));
    assert_eq!(body["total_reviews"].as_i64(), Some(5));
    assert_eq!(body["days_studied"].as_i64(), Some(1));

    let today = day_at(&body, 0);
    assert_eq!(today["learn"].as_i64(), Some(2), "{body}");
    assert_eq!(today["relearn"].as_i64(), Some(1), "{body}");
    assert_eq!(today["young"].as_i64(), Some(1), "{body}");
    assert_eq!(today["mature"].as_i64(), Some(1), "{body}");
}

/// Time sums with `COALESCE`, and an old review lands at its `day_offset`.
#[tokio::test]
async fn review_counts_sums_time_and_places_days() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;
    let (uid, token) = create_user(&app, UserRole::Student).await;
    let card = seed_studiable_card(&app, uid, "review", 0, 3, 0).await;

    insert_rc_review(&app, uid, card, 3, "learning", None, 0, Some(2000)).await;
    insert_rc_review(&app, uid, card, 3, "learning", None, 0, None).await; // NULL time
    insert_rc_review(&app, uid, card, 3, "review", Some(5), 10, Some(3000)).await;

    let (status, body) = get(&app, "/stats/review-counts?period=month", &token).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["total_reviews"].as_i64(), Some(3));
    assert_eq!(body["total_time_ms"].as_i64(), Some(5000)); // 2000 + 0 + 3000
    assert_eq!(body["days_studied"].as_i64(), Some(2));

    let today = day_at(&body, 0);
    assert_eq!(today["learn"].as_i64(), Some(2), "{body}");
    assert_eq!(today["learn_ms"].as_i64(), Some(2000), "{body}");

    let ten = day_at(&body, -10);
    assert_eq!(ten["young"].as_i64(), Some(1), "{body}");
    assert_eq!(ten["young_ms"].as_i64(), Some(3000), "{body}");
}

/// Period lengths: month=30, threemonths=90, year=365; Today/All rejected.
#[tokio::test]
async fn review_counts_period_lengths() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;
    let (_uid, token) = create_user(&app, UserRole::Student).await;

    for (period, len) in [("month", 30), ("threemonths", 90), ("year", 365)] {
        let (status, body) = get(
            &app,
            &format!("/stats/review-counts?period={period}"),
            &token,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["period_days"].as_i64(), Some(len), "{body}");
        assert_eq!(body["days"].as_array().unwrap().len() as i64, len, "{body}");
    }

    let (status, _) = get(&app, "/stats/review-counts?period=today", &token).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

// ---------------------------------------------------------------------------
// Anki "Hours" graph (hourly breakdown)
// ---------------------------------------------------------------------------

/// Insert one review at a fixed UTC clock hour, `age_days` ago.
async fn insert_hour_review(
    app: &common::TestApp,
    student_id: i64,
    card_id: i64,
    rating: i64,
    hour_utc: i64,
    age_days: i64,
) {
    let reviewed_at = (Utc::now() - chrono::Duration::days(age_days))
        .date_naive()
        .and_hms_opt(hour_utc as u32, 0, 0)
        .expect("valid hour")
        .and_utc();
    sqlx::query(
        "INSERT INTO reviews (student_id, card_id, rating, reviewed_at, state_before, interval_before) \
         VALUES ($1, $2, $3, $4, 'review', 5)",
    )
    .bind(student_id)
    .bind(card_id)
    .bind(rating)
    .bind(reviewed_at)
    .execute(&app.db)
    .await
    .expect("insert hour review");
}

fn hour_at<'a>(body: &'a Value, hour: i64) -> &'a Value {
    body["hours"]
        .as_array()
        .expect("hours")
        .iter()
        .find(|h| h["hour"].as_i64() == Some(hour))
        .unwrap_or_else(|| panic!("hour {hour} present in {body}"))
}

/// Hourly totals + correct counts (`rating > 1`), bucketed by local clock hour,
/// dense 24 slots. Default prefs → UTC.
#[tokio::test]
async fn hours_buckets_by_local_hour() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;
    let (uid, token) = create_user(&app, UserRole::Student).await;
    let card = seed_studiable_card(&app, uid, "review", 0, 3, 0).await;

    // 09:00 UTC → 2 reviews, 1 correct.
    insert_hour_review(&app, uid, card, 3, 9, 1).await; // correct
    insert_hour_review(&app, uid, card, 1, 9, 1).await; // incorrect
    // 14:00 UTC → 1 review, correct.
    insert_hour_review(&app, uid, card, 4, 14, 1).await;

    let (status, body) = get(&app, "/stats/hours?period=month", &token).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["period"].as_str(), Some("month"));
    assert_eq!(body["hours"].as_array().expect("hours").len(), 24);
    assert_eq!(body["hours"].as_array().unwrap()[0]["hour"].as_i64(), Some(0));

    assert_eq!(hour_at(&body, 9)["total"].as_i64(), Some(2), "{body}");
    assert_eq!(hour_at(&body, 9)["correct"].as_i64(), Some(1), "{body}");
    assert_eq!(hour_at(&body, 14)["total"].as_i64(), Some(1), "{body}");
    assert_eq!(hour_at(&body, 14)["correct"].as_i64(), Some(1), "{body}");
}

/// Dense 24 slots; reviews older than the window are excluded; Today/All
/// rejected.
#[tokio::test]
async fn hours_dense_and_period_windows() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;
    let (uid, token) = create_user(&app, UserRole::Student).await;
    let card = seed_studiable_card(&app, uid, "review", 0, 3, 0).await;

    insert_hour_review(&app, uid, card, 3, 10, 5).await; // within month
    insert_hour_review(&app, uid, card, 3, 10, 200).await; // only within year

    let (status, body) = get(&app, "/stats/hours?period=month", &token).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["hours"].as_array().unwrap().len(), 24);
    assert_eq!(hour_at(&body, 10)["total"].as_i64(), Some(1), "{body}");

    let (status, body) = get(&app, "/stats/hours?period=year", &token).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(hour_at(&body, 10)["total"].as_i64(), Some(2), "{body}");

    let (status, _) = get(&app, "/stats/hours?period=today", &token).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

// ---------------------------------------------------------------------------
// True-retention table (US-10.14)
// ---------------------------------------------------------------------------

/// Insert one review `age_days` ago with the given rating and previous interval.
async fn insert_retention_review(
    app: &common::TestApp,
    student_id: i64,
    card_id: i64,
    rating: i64,
    interval_before: Option<i64>,
    age_days: i64,
) {
    let reviewed_at = Utc::now() - chrono::Duration::days(age_days);
    sqlx::query(
        "INSERT INTO reviews (student_id, card_id, rating, reviewed_at, state_before, interval_before) \
         VALUES ($1, $2, $3, $4, 'review', $5)",
    )
    .bind(student_id)
    .bind(card_id)
    .bind(rating)
    .bind(reviewed_at)
    .bind(interval_before)
    .execute(&app.db)
    .await
    .expect("insert retention review");
}

fn retention_row<'a>(body: &'a Value, mode: &str, period: &str) -> &'a Value {
    body[mode]
        .as_array()
        .unwrap_or_else(|| panic!("{mode} present in {body}"))
        .iter()
        .find(|r| r["period"].as_str() == Some(period))
        .unwrap_or_else(|| panic!("{mode}/{period} present in {body}"))
}

fn assert_pf(body: &Value, mode: &str, period: &str, pass: i64, fail: i64) {
    let r = retention_row(body, mode, period);
    assert_eq!(r["pass"].as_i64(), Some(pass), "{mode}/{period} pass: {body}");
    assert_eq!(r["fail"].as_i64(), Some(fail), "{mode}/{period} fail: {body}");
}

/// Pass = rating > 1, fail = rating = 1; only `interval_before >= 1` counts;
/// windows are cumulative and split by age (< 21 young, >= 21 mature).
#[tokio::test]
async fn retention_table_buckets_age_and_windows() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;
    let (uid, token) = create_user(&app, UserRole::Student).await;
    let card = seed_studiable_card(&app, uid, "review", 0, 3, 0).await;

    insert_retention_review(&app, uid, card, 3, Some(5), 0).await; // young pass, today
    insert_retention_review(&app, uid, card, 1, Some(30), 0).await; // mature fail, today
    insert_retention_review(&app, uid, card, 4, Some(5), 3).await; // young pass, 3d
    insert_retention_review(&app, uid, card, 2, Some(30), 3).await; // mature pass, 3d
    insert_retention_review(&app, uid, card, 1, Some(5), 10).await; // young fail, 10d
    insert_retention_review(&app, uid, card, 3, Some(30), 100).await; // mature pass, 100d
    insert_retention_review(&app, uid, card, 3, Some(5), 400).await; // out of range
    insert_retention_review(&app, uid, card, 3, None, 0).await; // excluded (NULL interval)
    insert_retention_review(&app, uid, card, 1, Some(0), 0).await; // excluded (interval < 1)

    let (status, body) = get(&app, "/stats/retention-table", &token).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["all"].as_array().unwrap().len(), 5);
    assert_eq!(body["young"].as_array().unwrap().len(), 5);
    assert_eq!(body["mature"].as_array().unwrap().len(), 5);

    // All: cumulative windows over both age buckets.
    assert_pf(&body, "all", "today", 1, 1);
    assert_pf(&body, "all", "yesterday", 0, 0);
    assert_pf(&body, "all", "last_week", 3, 1);
    assert_pf(&body, "all", "last_month", 3, 2);
    assert_pf(&body, "all", "last_year", 4, 2);

    // Young (< 21 days).
    assert_pf(&body, "young", "today", 1, 0);
    assert_pf(&body, "young", "yesterday", 0, 0);
    assert_pf(&body, "young", "last_week", 2, 0);
    assert_pf(&body, "young", "last_month", 2, 1);
    assert_pf(&body, "young", "last_year", 2, 1);

    // Mature (>= 21 days).
    assert_pf(&body, "mature", "today", 0, 1);
    assert_pf(&body, "mature", "yesterday", 0, 0);
    assert_pf(&body, "mature", "last_week", 1, 1);
    assert_pf(&body, "mature", "last_month", 1, 1);
    assert_pf(&body, "mature", "last_year", 2, 1);
}

/// Young/mature boundary at a 21-day previous interval, and the `interval_before
/// >= 1` scope filter.
#[tokio::test]
async fn retention_table_young_mature_boundary_at_21() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;
    let (uid, token) = create_user(&app, UserRole::Student).await;
    let card = seed_studiable_card(&app, uid, "review", 0, 3, 0).await;

    insert_retention_review(&app, uid, card, 3, Some(20), 0).await; // young pass
    insert_retention_review(&app, uid, card, 3, Some(21), 0).await; // mature pass
    insert_retention_review(&app, uid, card, 3, Some(0), 0).await; // excluded
    insert_retention_review(&app, uid, card, 3, None, 0).await; // excluded

    let (status, body) = get(&app, "/stats/retention-table", &token).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_pf(&body, "all", "today", 2, 0);
    assert_pf(&body, "young", "today", 1, 0);
    assert_pf(&body, "mature", "today", 1, 0);
}

// ---------------------------------------------------------------------------
// Anki "Future due" graph (US-10.15)
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
async fn set_card_schedule(
    app: &common::TestApp,
    student_id: i64,
    card_id: i64,
    due_at: Option<chrono::DateTime<Utc>>,
    last_reviewed_at: Option<chrono::DateTime<Utc>>,
    suspended: bool,
    buried_at: Option<chrono::DateTime<Utc>>,
) {
    sqlx::query(
        "UPDATE student_card_states SET due_at = $3, last_reviewed_at = $4, suspended = $5, buried_at = $6 \
         WHERE student_id = $1 AND card_id = $2",
    )
    .bind(student_id)
    .bind(card_id)
    .bind(due_at)
    .bind(last_reviewed_at)
    .bind(suspended)
    .bind(buried_at)
    .execute(&app.db)
    .await
    .expect("set card schedule");
}

fn due_count(body: &Value, day: i64) -> i64 {
    body["due"]
        .as_array()
        .expect("due")
        .iter()
        .find(|d| d["day"].as_i64() == Some(day))
        .and_then(|d| d["count"].as_i64())
        .unwrap_or(0)
}

/// Day mapping (today=0, tomorrow=1, past negative), exclusions (new,
/// suspended, buried-due-today; buried-future kept), `have_backlog`, and
/// `daily_load` (Σ 1/interval).
#[tokio::test]
async fn future_due_maps_days_excludes_and_daily_load() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;
    let (uid, token) = create_user(&app, UserRole::Student).await;
    let now = Utc::now();

    let c_today = seed_studiable_card(&app, uid, "review", 0, 1, 0).await;
    let c_tomorrow = seed_studiable_card(&app, uid, "review", 0, 1, 0).await;
    let c_backlog = seed_studiable_card(&app, uid, "review", 0, 1, 0).await;
    let c_load_a = seed_studiable_card(&app, uid, "review", 0, 1, 0).await;
    let c_load_b = seed_studiable_card(&app, uid, "review", 0, 1, 0).await;
    let c_buried_future = seed_studiable_card(&app, uid, "review", 0, 1, 0).await;
    let c_buried_today = seed_studiable_card(&app, uid, "review", 0, 1, 0).await;
    let c_suspended = seed_studiable_card(&app, uid, "review", 0, 1, 0).await;
    let c_new = seed_studiable_card(&app, uid, "new", 0, 0, 0).await;

    set_card_schedule(&app, uid, c_today, Some(now), None, false, None).await;
    set_card_schedule(
        &app,
        uid,
        c_tomorrow,
        Some(now + chrono::Duration::days(1)),
        None,
        false,
        None,
    )
    .await;
    set_card_schedule(
        &app,
        uid,
        c_backlog,
        Some(now - chrono::Duration::days(2)),
        None,
        false,
        None,
    )
    .await;

    // Two cards with a 2-day interval → daily_load 0.5 + 0.5 = 1.
    set_card_schedule(
        &app,
        uid,
        c_load_a,
        Some(now + chrono::Duration::days(2)),
        Some(now),
        false,
        None,
    )
    .await;
    set_card_schedule(
        &app,
        uid,
        c_load_b,
        Some(now + chrono::Duration::days(2)),
        Some(now),
        false,
        None,
    )
    .await;

    // Buried due-future is kept; buried due-today is excluded.
    set_card_schedule(
        &app,
        uid,
        c_buried_future,
        Some(now + chrono::Duration::days(5)),
        None,
        false,
        Some(now),
    )
    .await;
    set_card_schedule(&app, uid, c_buried_today, Some(now), None, false, Some(now)).await;

    // Suspended and new are excluded.
    set_card_schedule(&app, uid, c_suspended, Some(now), None, true, None).await;
    set_card_schedule(&app, uid, c_new, Some(now), None, false, None).await;

    let (status, body) = get(&app, "/stats/future-due", &token).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    assert_eq!(due_count(&body, -2), 1, "{body}");
    assert_eq!(due_count(&body, 0), 1, "{body}");
    assert_eq!(due_count(&body, 1), 1, "{body}");
    assert_eq!(due_count(&body, 2), 2, "{body}");
    assert_eq!(due_count(&body, 5), 1, "{body}");
    assert_eq!(body["have_backlog"].as_bool(), Some(true), "{body}");
    assert_eq!(body["daily_load"].as_i64(), Some(1), "{body}");

    let days: Vec<i64> = body["due"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["day"].as_i64().unwrap())
        .collect();
    assert_eq!(days, vec![-2, 0, 1, 2, 5], "{body}");
}

// ---------------------------------------------------------------------------
// Anki "Added" graph (US-10.16)
// ---------------------------------------------------------------------------

async fn set_card_created_at(
    app: &common::TestApp,
    card_id: i64,
    created_at: chrono::DateTime<Utc>,
) {
    sqlx::query("UPDATE cards SET created_at = $2 WHERE id = $1")
        .bind(card_id)
        .bind(created_at)
        .execute(&app.db)
        .await
        .expect("set card created_at");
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

/// `created_at` grouped into local day offsets (0 today, negative past), scoped
/// to decks the caller can study (owner / collaborator / class-member), sparse +
/// ascending; inaccessible decks excluded.
#[tokio::test]
async fn added_groups_days_and_scopes_to_accessible_decks() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;
    let (a_id, a_token) = create_user(&app, UserRole::Student).await;
    let (b_id, _b_token) = create_user(&app, UserRole::Student).await;
    let now = Utc::now();

    // A owns this deck → accessible.
    let c_own = seed_studiable_card(&app, a_id, "review", 0, 1, 0).await;

    // B owns this deck, shared to A as a collaborator → accessible.
    let c_collab = seed_studiable_card(&app, b_id, "review", 0, 1, 0).await;
    let (collab_deck, _, _) = card_context(&app, c_collab).await;
    sqlx::query(
        "INSERT INTO deck_collaborators (deck_id, user_id, shared_at) VALUES ($1, $2, NOW())",
    )
    .bind(collab_deck)
    .bind(a_id)
    .execute(&app.db)
    .await
    .expect("collaborator");

    // B owns this deck, linked to a class A is a member of → accessible.
    let c_class = seed_studiable_card(&app, b_id, "review", 0, 1, 0).await;
    let (class_deck, _, _) = card_context(&app, c_class).await;
    let class_id: i64 = sqlx::query_scalar(
        "INSERT INTO classes (school_id, name, created_by, created_at) VALUES (1, 'Bio', $1, NOW()) RETURNING id",
    )
    .bind(b_id)
    .fetch_one(&app.db)
    .await
    .expect("class");
    sqlx::query(
        "INSERT INTO class_members (class_id, user_id, role, joined_at) VALUES ($1, $2, 'student'::membership_role, NOW())",
    )
    .bind(class_id)
    .bind(a_id)
    .execute(&app.db)
    .await
    .expect("class member");
    sqlx::query("INSERT INTO deck_classes (deck_id, class_id, added_at) VALUES ($1, $2, NOW())")
        .bind(class_deck)
        .bind(class_id)
        .execute(&app.db)
        .await
        .expect("deck class");

    // B owns this deck; NOT shared and no class → excluded for A.
    let c_stranger = seed_studiable_card(&app, b_id, "review", 0, 1, 0).await;

    set_card_created_at(&app, c_own, now).await; // day 0
    set_card_created_at(&app, c_collab, now - chrono::Duration::days(1)).await; // day -1
    set_card_created_at(&app, c_class, now - chrono::Duration::days(3)).await; // day -3
    set_card_created_at(&app, c_stranger, now).await; // excluded (would be day 0)

    let (status, body) = get(&app, "/stats/added", &a_token).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    assert_eq!(added_count(&body, 0), 1, "{body}");
    assert_eq!(added_count(&body, -1), 1, "{body}");
    assert_eq!(added_count(&body, -3), 1, "{body}");

    let offsets: Vec<i64> = body["days"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["day_offset"].as_i64().unwrap())
        .collect();
    assert_eq!(offsets, vec![-3, -1, 0], "{body}");
}

// ---------------------------------------------------------------------------
// Anki "Card retrievability" histogram (US-10.17)
// ---------------------------------------------------------------------------

async fn set_memory_state(
    app: &common::TestApp,
    student_id: i64,
    card_id: i64,
    state: &str,
    stability: f64,
    difficulty: f64,
    last_reviewed_at: Option<chrono::DateTime<Utc>>,
) {
    sqlx::query(
        "UPDATE student_card_states SET state = $3::text::card_state, stability = $4, difficulty = $5, last_reviewed_at = $6 \
         WHERE student_id = $1 AND card_id = $2",
    )
    .bind(student_id)
    .bind(card_id)
    .bind(state)
    .bind(stability)
    .bind(difficulty)
    .bind(last_reviewed_at)
    .execute(&app.db)
    .await
    .expect("set memory state");
}

fn ret_bin_count(body: &Value, percent: i64) -> i64 {
    body["retrievability"]
        .as_array()
        .expect("retrievability")
        .iter()
        .find(|b| b["percent"].as_i64() == Some(percent))
        .and_then(|b| b["count"].as_i64())
        .unwrap_or(0)
}

/// FSRS R via the engine: known stability/elapsed → expected bins, excludes
/// non-memory cards, and average/sum math (note denominator counts every card).
#[tokio::test]
async fn retrievability_histogram_and_sums() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;
    let (uid, token) = create_user(&app, UserRole::Student).await;
    let now = Utc::now();

    // Note A: one review card (memory state) + one new card (no memory state).
    let a_card = seed_studiable_card(&app, uid, "review", 0, 1, 0).await;
    let (deck_a, note_type_a, note_a) = card_context(&app, a_card).await;
    // A note may have at most one card per template, so add a second template to
    // the note type and create the second (new/studied=0) card with it.
    let template_a: i64 = sqlx::query_scalar(
        "INSERT INTO note_type_templates (note_type_id, ord, name, front_pattern, back_pattern) \
         SELECT $1, COALESCE(MAX(ord), 0) + 1, 'Card 2', '{{Front}}', '{{Back}}' FROM note_type_templates WHERE note_type_id = $1 \
         RETURNING id",
    )
    .bind(note_type_a)
    .fetch_one(&app.db)
    .await
    .expect("second template");
    let b_card: i64 = sqlx::query_scalar(
        "INSERT INTO cards (note_id, deck_id, template_id) VALUES ($1, $2, $3) RETURNING id",
    )
    .bind(note_a)
    .bind(deck_a)
    .bind(template_a)
    .fetch_one(&app.db)
    .await
    .expect("second card");
    sqlx::query(
        "INSERT INTO student_card_states (student_id, card_id, state, stability, difficulty, reps, lapses) \
         VALUES ($1, $2, 'new', 0.0, 0.0, 0, 0)",
    )
    .bind(uid)
    .bind(b_card)
    .execute(&app.db)
    .await
    .expect("new state");

    // Note C: a single review card.
    let c_card = seed_studiable_card(&app, uid, "review", 0, 1, 0).await;

    // stability 10, elapsed 20d → R ≈ 0.846 (bin 84); elapsed 5d → R ≈ 0.940 (bin 94).
    set_memory_state(
        &app,
        uid,
        a_card,
        "review",
        10.0,
        5.0,
        Some(now - chrono::Duration::days(20)),
    )
    .await;
    set_memory_state(
        &app,
        uid,
        c_card,
        "review",
        10.0,
        5.0,
        Some(now - chrono::Duration::days(5)),
    )
    .await;

    let (status, body) = get(&app, "/stats/retrievability", &token).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    assert_eq!(ret_bin_count(&body, 84), 1, "{body}");
    assert_eq!(ret_bin_count(&body, 94), 1, "{body}");

    let average = body["average"].as_f64().unwrap();
    let sum_by_card = body["sum_by_card"].as_f64().unwrap();
    let sum_by_note = body["sum_by_note"].as_f64().unwrap();

    // sum_by_card ≈ 0.846 + 0.940 = 1.786; average ≈ 89.3.
    assert!((sum_by_card - 1.786).abs() < 0.02, "{body}");
    assert!((average - 89.3).abs() < 1.0, "{body}");
    // note A avg = R_a / 2 (the new card adds 0 but +1 to denominator);
    // note C avg = R_c → sum_by_note ≈ 0.423 + 0.940 = 1.363.
    assert!((sum_by_note - 1.363).abs() < 0.03, "{body}");
}

/// No cards → empty histogram and zeroed sums.
#[tokio::test]
async fn retrievability_empty() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;
    let (_uid, token) = create_user(&app, UserRole::Student).await;

    let (status, body) = get(&app, "/stats/retrievability", &token).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["retrievability"].as_array().unwrap().len(), 0, "{body}");
    assert_eq!(body["average"].as_f64(), Some(0.0), "{body}");
    assert_eq!(body["sum_by_card"].as_f64(), Some(0.0), "{body}");
    assert_eq!(body["sum_by_note"].as_f64(), Some(0.0), "{body}");
}

// ---------------------------------------------------------------------------
// Difficulty percent histogram (US-10.2 extension)
// ---------------------------------------------------------------------------

/// Normalized difficulty (D-1)/9*100 → 1% bins + median, memory-state cards only.
#[tokio::test]
async fn difficulty_percent_distribution_and_median() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;
    let (uid, token) = create_user(&app, UserRole::Student).await;

    let c1 = seed_studiable_card(&app, uid, "review", 0, 1, 0).await;
    let c2 = seed_studiable_card(&app, uid, "review", 0, 1, 0).await;
    // Excluded: not a memory-state card (state 'new', stability 0).
    let _c3 = seed_studiable_card(&app, uid, "new", 0, 0, 0).await;

    // (D-1)/9*100: D=4.555 → 39.5% (bin 39); D=8.155 → 79.5% (bin 79); median 59.5.
    set_memory_state(&app, uid, c1, "review", 10.0, 4.555, None).await;
    set_memory_state(&app, uid, c2, "review", 10.0, 8.155, None).await;

    let (status, body) = get(&app, "/stats/intervals", &token).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let dist = body["difficulty_percent_distribution"]
        .as_array()
        .expect("difficulty_percent_distribution");
    let bin = |v: i64| {
        dist.iter()
            .find(|b| b["value"].as_i64() == Some(v))
            .and_then(|b| b["count"].as_i64())
            .unwrap_or(0)
    };
    assert_eq!(bin(39), 1, "{body}");
    assert_eq!(bin(79), 1, "{body}");

    let median = body["difficulty_median_percent"].as_f64().unwrap();
    assert!((median - 59.5).abs() < 1.0, "median {median}: {body}");
}

/// No memory-state cards → empty percent distribution and median 0.
#[tokio::test]
async fn difficulty_percent_empty() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;
    let (_uid, token) = create_user(&app, UserRole::Student).await;

    let (status, body) = get(&app, "/stats/intervals", &token).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["difficulty_percent_distribution"].as_array().unwrap().len(),
        0,
        "{body}"
    );
    assert_eq!(body["difficulty_median_percent"].as_f64(), Some(0.0), "{body}");
}
