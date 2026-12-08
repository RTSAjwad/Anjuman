// Single-user statistics (US-10.1).
//
// `GET /stats?period=today|month|all` returns the caller's own review summary:
// review count, time spent, answer-button histogram, prior-state histogram, and
// current card-state counts — the core of Anki's stats screen, scoped to the
// authenticated user.
//
// Time bucketing here uses UTC day/month boundaries (`start_of_today` /
// `start_of_month`), matching the existing v1 analytics. Honouring the user's
// `day_start_hour`/timezone is US-10.6 (decision D4), deliberately out of scope
// for this story.

use axum::{
    Json,
    extract::{Query, State},
    http::StatusCode,
};
use chrono::{Datelike, Utc};
use sqlx::FromRow;

use anjuman_contracts::analytics::{
    AnswerButtonCounts, CardStateCounts, StatsPeriod, StatsSummary, StateReviewCounts,
};

use crate::{auth::AuthUser, state::AppState};

/// Query parameters for `GET /stats`.
#[derive(Debug, Default, serde::Deserialize)]
pub struct StatsQuery {
    /// `today` | `month` | `all` (defaults to `month`, Anki's default view).
    pub period: Option<String>,
}

#[derive(FromRow)]
struct AnswerRow {
    rating: i64,
    count: i64,
}

#[derive(FromRow)]
struct StateRow {
    state_before: String,
    count: i64,
}

#[derive(FromRow)]
struct CardCountRow {
    new_count: i64,
    learning_count: i64,
    review_count: i64,
    relearning_count: i64,
    suspended_count: i64,
    buried_count: i64,
    total_count: i64,
}

fn start_of_today() -> chrono::DateTime<Utc> {
    Utc::now()
        .date_naive()
        .and_hms_opt(0, 0, 0)
        .unwrap()
        .and_utc()
}

fn start_of_month() -> chrono::DateTime<Utc> {
    let now = Utc::now();
    now.date_naive()
        .with_day(1)
        .unwrap()
        .and_hms_opt(0, 0, 0)
        .unwrap()
        .and_utc()
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

/// The lower bound of the period, or `None` for "all time".
fn period_start(period: StatsPeriod) -> Option<chrono::DateTime<Utc>> {
    match period {
        StatsPeriod::Today => Some(start_of_today()),
        StatsPeriod::Month => Some(start_of_month()),
        StatsPeriod::All => None,
    }
}

/// `GET /stats` — the caller's single-user statistics summary.
pub async fn stats(
    AuthUser(claims): AuthUser,
    State(state): State<AppState>,
    Query(params): Query<StatsQuery>,
) -> Result<Json<StatsSummary>, (StatusCode, &'static str)> {
    let period = match params.period.as_deref() {
        None | Some("") => StatsPeriod::Month,
        Some(s) => StatsPeriod::parse(s)
            .ok_or((StatusCode::BAD_REQUEST, "period must be today, month, or all"))?,
    };
    let since = period_start(period);

    let reviews: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM reviews \
         WHERE student_id = $1 AND ($2::timestamptz IS NULL OR reviewed_at >= $2)",
    )
    .bind(claims.sub)
    .bind(since)
    .fetch_one(&state.db)
    .await
    .map_err(|e| {
        eprintln!("stats reviews query error: {e}");
        (StatusCode::INTERNAL_SERVER_ERROR, "Database error")
    })?;

    let time_spent_seconds: i64 = sqlx::query_scalar(
        "SELECT CAST(COALESCE(SUM(response_time_ms), 0) / 1000 AS BIGINT) FROM reviews \
         WHERE student_id = $1 AND ($2::timestamptz IS NULL OR reviewed_at >= $2)",
    )
    .bind(claims.sub)
    .bind(since)
    .fetch_one(&state.db)
    .await
    .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;

    let average_rating: f64 = sqlx::query_scalar(
        "SELECT COALESCE(AVG(CAST(rating AS REAL)), 0.0) FROM reviews \
         WHERE student_id = $1 AND ($2::timestamptz IS NULL OR reviewed_at >= $2)",
    )
    .bind(claims.sub)
    .bind(since)
    .fetch_one(&state.db)
    .await
    .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;

    // Answer-button histogram (rating 1..=4 → Again/Hard/Good/Easy).
    let answer_rows: Vec<AnswerRow> = sqlx::query_as(
        "SELECT rating, COUNT(*) AS count FROM reviews \
         WHERE student_id = $1 AND ($2::timestamptz IS NULL OR reviewed_at >= $2) \
         GROUP BY rating",
    )
    .bind(claims.sub)
    .bind(since)
    .fetch_all(&state.db)
    .await
    .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;

    let mut answer_buttons = AnswerButtonCounts::default();
    for row in answer_rows {
        match row.rating {
            1 => answer_buttons.again = row.count,
            2 => answer_buttons.hard = row.count,
            3 => answer_buttons.good = row.count,
            4 => answer_buttons.easy = row.count,
            _ => {}
        }
    }

    // Reviews grouped by prior state.
    let state_rows: Vec<StateRow> = sqlx::query_as(
        "SELECT state_before, COUNT(*) AS count FROM reviews \
         WHERE student_id = $1 AND ($2::timestamptz IS NULL OR reviewed_at >= $2) \
         GROUP BY state_before",
    )
    .bind(claims.sub)
    .bind(since)
    .fetch_all(&state.db)
    .await
    .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;

    let mut state_reviews = StateReviewCounts::default();
    for row in state_rows {
        match row.state_before.as_str() {
            "new" => state_reviews.new = row.count,
            "learning" => state_reviews.learning = row.count,
            "review" => state_reviews.review = row.count,
            "relearning" => state_reviews.relearning = row.count,
            _ => {}
        }
    }

    // Current card-state counts (not period-scoped).
    let counts: CardCountRow = sqlx::query_as(
        "SELECT \
            COUNT(*) FILTER (WHERE state = 'new') AS new_count, \
            COUNT(*) FILTER (WHERE state = 'learning') AS learning_count, \
            COUNT(*) FILTER (WHERE state = 'review') AS review_count, \
            COUNT(*) FILTER (WHERE state = 'relearning') AS relearning_count, \
            COUNT(*) FILTER (WHERE suspended) AS suspended_count, \
            COUNT(*) FILTER (WHERE buried_at IS NOT NULL) AS buried_count, \
            COUNT(*) AS total_count \
         FROM student_card_states WHERE student_id = $1",
    )
    .bind(claims.sub)
    .fetch_one(&state.db)
    .await
    .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;

    Ok(Json(StatsSummary {
        period,
        reviews,
        time_spent_seconds,
        average_rating: round2(average_rating),
        answer_buttons,
        state_reviews,
        card_counts: CardStateCounts {
            new: counts.new_count,
            learning: counts.learning_count,
            review: counts.review_count,
            relearning: counts.relearning_count,
            suspended: counts.suspended_count,
            buried: counts.buried_count,
            total: counts.total_count,
        },
    }))
}
