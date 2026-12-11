//! Per-deck daily-limit scoping (regression).
//!
//! Bug: `deck_counts_for_student` and `next_due_card` clamped each deck's
//! new/review count with a **collection-wide** `seen_today` budget, so after a
//! user exhausted their new quota in one deck, every other deck reported
//! `new=0` and could not be studied. Anki's limits are per deck (per preset):
//! studying one deck's quota must not zero — or block — another.

mod common;

use anjuman_server::handlers::study::deck_counts_for_student;
use chrono::{Duration, Utc};

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::Value;
use tower::ServiceExt;

use common::{UserRole, create_user};

/// Seed a fresh deck with `n_new` new cards and `n_review` due review cards.
async fn seed_deck(
    app: &common::TestApp,
    student_id: i64,
    title: &str,
    n_new: i64,
    n_review: i64,
) -> i64 {
    let deck_id: i64 = sqlx::query_scalar(
        "INSERT INTO decks (school_id, title, created_by) VALUES (1, $1, $2) RETURNING id",
    )
    .bind(title)
    .bind(student_id)
    .fetch_one(&app.db)
    .await
    .expect("insert deck");

    let note_type_id: i64 = sqlx::query_scalar(
        "INSERT INTO note_types (school_id, name, field_names) VALUES (1, $1, '[\"Front\",\"Back\"]') RETURNING id",
    )
    .bind(uuid::Uuid::new_v4().to_string())
    .fetch_one(&app.db)
    .await
    .expect("insert note type");
    let template_id: i64 = sqlx::query_scalar(
        "INSERT INTO note_type_templates (note_type_id, ord, name, front_pattern, back_pattern) VALUES ($1, 0, 'Card 1', '{{Front}}', '{{Back}}') RETURNING id",
    )
    .bind(note_type_id)
    .fetch_one(&app.db)
    .await
    .expect("insert template");

    let past = Utc::now() - Duration::hours(1);
    let plan: [(i64, &str, Option<chrono::DateTime<Utc>>); 2] =
        [(n_new, "new", None), (n_review, "review", Some(past))];
    for (count, state, due_at) in plan {
        for _ in 0..count {
            let note_id: i64 = sqlx::query_scalar(
                "INSERT INTO notes (note_type_id, fields_json) VALUES ($1, '{\"Front\":\"Q\",\"Back\":\"A\"}') RETURNING id",
            )
            .bind(note_type_id)
            .fetch_one(&app.db)
            .await
            .expect("insert note");
            let card_id: i64 = sqlx::query_scalar(
                "INSERT INTO cards (note_id, deck_id, template_id) VALUES ($1, $2, $3) RETURNING id",
            )
            .bind(note_id)
            .bind(deck_id)
            .bind(template_id)
            .fetch_one(&app.db)
            .await
            .expect("insert card");
            sqlx::query(
                "INSERT INTO student_card_states (student_id, card_id, state, stability, difficulty, reps, lapses, due_at) \
                 VALUES ($1, $2, $3::text::card_state, 10.0, 5.0, 3, 0, $4)",
            )
            .bind(student_id)
            .bind(card_id)
            .bind(state)
            .bind(due_at)
            .execute(&app.db)
            .await
            .expect("insert state");
        }
    }

    deck_id
}

/// Insert `count` reviews dated today for cards in `deck_id`, with the given
/// `state_before` (e.g. `"new"` or `"review"`).
async fn insert_reviews(
    app: &common::TestApp,
    student_id: i64,
    deck_id: i64,
    count: i64,
    state_before: &str,
) {
    let cards: Vec<i64> = sqlx::query_scalar("SELECT id FROM cards WHERE deck_id = $1 ORDER BY id")
        .bind(deck_id)
        .fetch_all(&app.db)
        .await
        .expect("cards");
    assert!(!cards.is_empty(), "deck {deck_id} has no cards to review");
    for i in 0..count {
        let card = cards[(i as usize) % cards.len()];
        sqlx::query(
            "INSERT INTO reviews (student_id, card_id, rating, reviewed_at, state_before, interday) \
             VALUES ($1, $2, 3, NOW(), $3, FALSE)",
        )
        .bind(student_id)
        .bind(card)
        .bind(state_before)
        .execute(&app.db)
        .await
        .expect("insert review");
    }
}

async fn list_decks(app: &common::TestApp, token: &str) -> Vec<Value> {
    let res = app
        .app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/decks")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap()
}

async fn get_json(app: &common::TestApp, token: &str, path: &str) -> Value {
    let res = app
        .app
        .clone()
        .oneshot(
            Request::builder()
                .uri(path)
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK, "GET {path}");
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap()
}

fn deck_field(decks: &[Value], deck_id: i64, field: &str) -> Option<i64> {
    decks
        .iter()
        .find(|d| d["id"].as_i64() == Some(deck_id))
        .and_then(|d| d[field].as_i64())
}

async fn study_next(app: &common::TestApp, token: &str, deck_id: i64) -> Value {
    let res = app
        .app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/decks/{deck_id}/study"))
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK, "study GET should succeed");
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap()
}

/// Exhausting deck A's new quota must not zero deck B's new count, and B must
/// still be studyable — the reported "every deck shows new=0" bug.
#[tokio::test]
async fn exhausting_new_in_one_deck_does_not_zero_another() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;
    let (student_id, token) = create_user(&app, UserRole::Student).await;

    // A has a few new cards; B has 25 (≫ the default new-per-day of 20).
    let deck_a = seed_deck(&app, student_id, "Deck A", 5, 0).await;
    let deck_b = seed_deck(&app, student_id, "Deck B", 25, 0).await;

    // Spend the default 20-new budget in deck A only.
    insert_reviews(&app, student_id, deck_a, 20, "new").await;

    let a = deck_counts_for_student(&app.db, student_id, deck_a)
        .await
        .expect("counts A");
    let b = deck_counts_for_student(&app.db, student_id, deck_b)
        .await
        .expect("counts B");
    assert_eq!(a.new_count, 0, "deck A exhausted its own new quota");
    assert_eq!(b.new_count, 20, "deck B unaffected: min(25 physical, 20 limit)");

    // The deck list (GET /decks) agrees — the reported symptom.
    let decks = list_decks(&app, &token).await;
    assert_eq!(deck_field(&decks, deck_a, "new_count"), Some(0), "{decks:?}");
    assert_eq!(
        deck_field(&decks, deck_b, "new_count"),
        Some(20),
        "deck B must still show 20 new: {decks:?}"
    );

    // And deck B is still studyable (the queue is not blocked).
    let next = study_next(&app, &token, deck_b).await;
    assert!(
        next["next_card"].is_object(),
        "deck B must still serve a card: {next}"
    );
}

/// A deck with far more unstudied cards than the limit reports the limit, never
/// zero, even when new cards were studied elsewhere today.
#[tokio::test]
async fn large_deck_reports_the_limit_never_zero() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;
    let (student_id, _token) = create_user(&app, UserRole::Student).await;

    let other = seed_deck(&app, student_id, "Other", 3, 0).await;
    let big = seed_deck(&app, student_id, "Big", 30, 0).await;
    // Spend the whole default budget in an unrelated deck.
    insert_reviews(&app, student_id, other, 25, "new").await;

    let counts = deck_counts_for_student(&app.db, student_id, big)
        .await
        .expect("counts");
    assert_eq!(counts.new_count, 20, "min(30 physical, 20 limit), never 0");
}

/// `GET /decks/counts` (the refresh endpoint) and `GET /decks` agree with the
/// study queue for the same deck — the exact teacher repro (`/decks` showed
/// new=0 on every deck).
#[tokio::test]
async fn deck_counts_endpoint_agrees_after_exhausting_another_deck() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;
    let (teacher_id, token) = create_user(&app, UserRole::Teacher).await;

    let deck_a = seed_deck(&app, teacher_id, "A", 5, 0).await;
    let deck_b = seed_deck(&app, teacher_id, "B", 25, 0).await;
    insert_reviews(&app, teacher_id, deck_a, 20, "new").await;

    // The lightweight counts endpoint (teacher branch) reports per-deck budgets.
    let counts = get_json(&app, &token, "/decks/counts").await;
    let decks = counts["decks"].as_array().expect("decks array");
    let count = |id: i64| {
        decks
            .iter()
            .find(|d| d["deck_id"].as_i64() == Some(id))
            .and_then(|d| d["new_count"].as_i64())
    };
    assert_eq!(count(deck_a), Some(0), "{counts}");
    assert_eq!(count(deck_b), Some(20), "{counts}");

    // And the deck list agrees.
    let list = list_decks(&app, &token).await;
    assert_eq!(deck_field(&list, deck_a, "new_count"), Some(0), "{list:?}");
    assert_eq!(deck_field(&list, deck_b, "new_count"), Some(20), "{list:?}");
}
#[tokio::test]
async fn exhausting_reviews_in_one_deck_does_not_zero_another() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;
    let (student_id, _token) = create_user(&app, UserRole::Student).await;

    let deck_a = seed_deck(&app, student_id, "Deck A", 0, 3).await;
    let deck_b = seed_deck(&app, student_id, "Deck B", 0, 3).await;

    // Give both decks a low review-per-day of 2 via a `this_deck` override.
    for deck in [deck_a, deck_b] {
        sqlx::query(
            "UPDATE decks SET review_per_day_mode = 'this_deck', review_per_day_override = 2 WHERE id = $1",
        )
        .bind(deck)
        .execute(&app.db)
        .await
        .expect("review override");
    }

    // Spend deck A's 2-review budget.
    insert_reviews(&app, student_id, deck_a, 2, "review").await;

    let a = deck_counts_for_student(&app.db, student_id, deck_a)
        .await
        .expect("counts A");
    let b = deck_counts_for_student(&app.db, student_id, deck_b)
        .await
        .expect("counts B");
    assert_eq!(a.review_count, 0, "deck A exhausted its own review quota");
    assert_eq!(b.review_count, 2, "deck B unaffected: min(3 due, 2 limit)");
}
