//! Smoke-test fixture (`smoke_seed`) — integration tests.
//!
//! The harness truncates users/decks/notes/cards/etc. per test (school 1 and the
//! global default preset survive), which is exactly the "empty school" state the
//! fixture is meant to repair. So each test drives `seed_smoke` from scratch and
//! asserts the guarantees the shell's stats smoke suite relies on.

mod common;

use anjuman_server::smoke_seed::{seed_smoke, SmokeOptions};

fn opts(reset: bool) -> SmokeOptions {
    SmokeOptions {
        days: 75,
        seed: 0x5EED,
        reset,
    }
}

#[tokio::test]
async fn smoke_seed_creates_baseline_and_spread_reviews() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;

    let summary = seed_smoke(&app.db, &opts(false))
        .await
        .expect("seed smoke fixture");

    // Baseline content is (re)created exactly as the dev seed defines it.
    let title: Option<String> = sqlx::query_scalar("SELECT title FROM decks WHERE id = 1")
        .fetch_optional(&app.db)
        .await
        .unwrap();
    assert_eq!(title.as_deref(), Some("Biology 101"));

    let cards: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cards WHERE deck_id = 1")
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(cards, 10, "deck 1 should have its 10 seed cards");

    let alice: Option<String> =
        sqlx::query_scalar("SELECT email FROM users WHERE id = 1 AND role = 'teacher'")
            .fetch_optional(&app.db)
            .await
            .unwrap();
    assert_eq!(alice.as_deref(), Some("teacher@school1.com"));

    // Study history guarantees.
    assert!(summary.reviews_added > 0, "should simulate some reviews");
    assert!(summary.reviews_today >= 1, "needs >= 1 review today");
    assert!(
        summary.distinct_days >= 5,
        "reviews should span many days, got {}",
        summary.distinct_days
    );
    assert!(
        summary.review_state_cards >= 1,
        "some cards should be in the review state"
    );
    assert!(
        summary.interval_reviews >= 1,
        "some reviews should have interval_before set (review-state cards)"
    );
    assert!(
        summary.distinct_ratings >= 2,
        "ratings should be mixed, got {}",
        summary.distinct_ratings
    );

    // Spot-check: at least one review-state card has a >= 1 day interval.
    let scheduled: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM student_card_states \
         WHERE student_id = 1 AND state = 'review' AND due_at > last_reviewed_at + INTERVAL '1 day'",
    )
    .fetch_one(&app.db)
    .await
    .unwrap();
    assert!(scheduled >= 1, "at least one card due >= 1 day out");
}

#[tokio::test]
async fn smoke_seed_is_idempotent_without_reset() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;

    let first = seed_smoke(&app.db, &opts(false)).await.expect("first seed");
    assert!(!first.already_seeded);

    let second = seed_smoke(&app.db, &opts(false)).await.expect("second seed");
    assert!(second.already_seeded, "second run should be a no-op");
    assert_eq!(second.reviews_added, 0);
    assert_eq!(
        second.total_reviews, first.total_reviews,
        "no-op must not add reviews"
    );
}

#[tokio::test]
async fn smoke_seed_reset_rebuilds_only_alice() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;

    let _first = seed_smoke(&app.db, &opts(false)).await.expect("first seed");

    // Unrelated data that --reset must NOT touch.
    let other_user: i64 = sqlx::query_scalar(
        "INSERT INTO users (id, school_id, email, password_hash, role, first_name, last_name) \
         VALUES (9001, 1, 'keep@test.local', 'x', 'student', 'Keep', 'Me') RETURNING id",
    )
    .fetch_one(&app.db)
    .await
    .unwrap();

    let rebuilt = seed_smoke(&app.db, &opts(true)).await.expect("reset seed");
    assert!(!rebuilt.already_seeded);
    assert!(rebuilt.reviews_added > 0);
    // Reset clears Alice's history then rebuilds, so totals equal this run.
    assert_eq!(
        rebuilt.total_reviews as usize, rebuilt.reviews_added,
        "reset should rebuild Alice's history from scratch"
    );

    // The unrelated user survives.
    let survived: Option<i64> = sqlx::query_scalar("SELECT id FROM users WHERE id = $1")
        .bind(other_user)
        .fetch_optional(&app.db)
        .await
        .unwrap();
    assert_eq!(survived, Some(other_user), "--reset must not touch other users");
}
