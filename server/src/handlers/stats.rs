// Single-user statistics (stage 10: US-10.1..10.5, 10.6, 10.10).
//
//   GET /stats?period=today|month|all&deck_id&note_type_id&tag
//   GET /stats/intervals
//   GET /stats/retention
//   GET /stats/activity
//   GET /stats/export?period=...
//
// All scoped to the authenticated user. Daily bucketing respects the student's
// `day_start_hour` + IANA timezone (US-10.6 / D4) via `AT TIME ZONE`, matching
// the scheduler's `day_start_local` in `study.rs`; period *boundaries* are
// computed in Rust with the same wall-clock rule.

use axum::{
    Json,
    extract::{Query, State},
    http::StatusCode,
};
use chrono::{Datelike, Duration, Utc};
use chrono_tz::Tz;
use sqlx::FromRow;
use std::collections::HashMap;
use std::str::FromStr;

use anjuman_contracts::analytics::{
    ActivityStats, AddedDay, AddedStats, AnswerButtonBucket, AnswerButtonCounts, AnswerButtonsStats,
    CardStateCounts, DayCount, ExportResponse, FutureDueDay, FutureDueStats, HourBucket, HourCount,
    HourlyStats, IntervalStats, RetrievabilityBin, RetrievabilityStats, RetentionPoint, RetentionRow,
    RetentionStats, RetentionTable, ReviewCountDay, ReviewCounts, StatBucket, StatsBundle,
    StatsPeriod, StatsPeriodSummary, StatsSummary, StateReviewCounts, TrendPoint,
};

use crate::{auth::AuthUser, state::AppState};

/// Query parameters for `GET /stats` and `GET /stats/export`.
#[derive(Debug, Default, serde::Deserialize)]
pub struct StatsQuery {
    /// `today` | `month` | `all` (defaults to `month`, Anki's default view).
    pub period: Option<String>,
    /// US-10.4 — restrict to one deck.
    pub deck_id: Option<i64>,
    /// US-10.4 — restrict to one note type.
    pub note_type_id: Option<i64>,
    /// US-10.4 — restrict to notes carrying this tag (exact name).
    pub tag: Option<String>,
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
    relearning_count: i64,
    young_count: i64,
    mature_count: i64,
    suspended_count: i64,
    buried_count: i64,
    total_count: i64,
}

#[derive(FromRow)]
struct ValueCountRow {
    value: i64,
    count: i64,
}

#[derive(FromRow)]
struct TrendRow {
    day: chrono::DateTime<Utc>,
    average: f64,
}

#[derive(FromRow)]
struct RetentionDayRow {
    day: String,
    reviews: i64,
    good: i64,
}

// ---------------------------------------------------------------------------
// Timezone-aware day boundaries (US-10.6 / D4)
// ---------------------------------------------------------------------------

/// The most recent `day_start_hour` wall-clock boundary in `tz`, as a UTC
/// instant. Mirrors `study::day_start_local` (kept local to this module so the
/// stats surface owns its own tested copy — the AC asks to mirror those tests).
pub(crate) fn day_start_local(now: chrono::DateTime<Utc>, day_start_hour: i64, tz: Tz) -> chrono::DateTime<Utc> {
    let local = now.with_timezone(&tz);
    let local_date = local.date_naive();
    let candidate = local_date.and_hms_opt(day_start_hour as u32, 0, 0).unwrap();
    let boundary = if local.time() >= candidate.time() {
        candidate
    } else {
        candidate - Duration::days(1)
    };
    boundary
        .and_local_timezone(tz)
        .earliest()
        .map(|d| d.with_timezone(&Utc))
        .unwrap_or(now)
}

/// Read the student's `(day_start_hour, timezone string)`; defaults (4, "UTC").
pub(crate) async fn day_start_prefs(db: &sqlx::PgPool, user_id: i64) -> (i64, String) {
    let row = sqlx::query!(
        "SELECT day_start_hour, timezone FROM user_preferences WHERE user_id = $1",
        user_id
    )
    .fetch_optional(db)
    .await
    .ok()
    .flatten();
    row.map(|r| (r.day_start_hour, r.timezone))
        .unwrap_or((4, "UTC".to_string()))
}

pub(crate) fn parse_tz(s: &str) -> Tz {
    Tz::from_str(s).unwrap_or(Tz::UTC)
}

/// The label (`YYYY-MM-DD`) of the local study day that `now` falls in.
pub(crate) fn today_label(now: chrono::DateTime<Utc>, day_start_hour: i64, tz: Tz) -> chrono::NaiveDate {
    let boundary = day_start_local(now, day_start_hour, tz);
    boundary.with_timezone(&tz).date_naive()
}

fn start_of_today(today: chrono::NaiveDate) -> chrono::DateTime<Utc> {
    today.and_hms_opt(0, 0, 0).unwrap().and_utc()
}

fn start_of_month(today: chrono::NaiveDate) -> chrono::DateTime<Utc> {
    today.with_day(1).unwrap().and_hms_opt(0, 0, 0).unwrap().and_utc()
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

/// Resolve the period boundary. `today`/`month` are anchored to the local
/// study day (`today`), `all` is unbounded.
fn period_start(
    period: StatsPeriod,
    today: chrono::NaiveDate,
) -> Option<chrono::DateTime<Utc>> {
    match period {
        StatsPeriod::Today => Some(start_of_today(today)),
        StatsPeriod::Month => Some(start_of_month(today)),
        StatsPeriod::ThreeMonths => Some(start_of_today(today) - Duration::days(90)),
        StatsPeriod::Year => Some(start_of_today(today) - Duration::days(365)),
        StatsPeriod::All => None,
    }
}

fn parse_period(raw: Option<&str>) -> Result<StatsPeriod, (StatusCode, &'static str)> {
    match raw {
        None | Some("") => Ok(StatsPeriod::Month),
        Some(s) => StatsPeriod::parse(s)
            .ok_or((StatusCode::BAD_REQUEST, "period must be today, month, or all")),
    }
}

// ---------------------------------------------------------------------------
// Shared SQL fragments for the review/card filters (US-10.4)
// ---------------------------------------------------------------------------

/// `FROM`/`WHERE` for review aggregates. Binds: `$1` student, `$2` since,
/// `$3` deck_id, `$4` note_type_id, `$5` tag.
const REVIEW_SCOPE: &str = "FROM reviews r \
    JOIN cards c ON c.id = r.card_id \
    JOIN notes n ON n.id = c.note_id \
    WHERE r.student_id = $1 \
      AND ($2::timestamptz IS NULL OR r.reviewed_at >= $2) \
      AND ($3::bigint IS NULL OR c.deck_id = $3) \
      AND ($4::bigint IS NULL OR n.note_type_id = $4) \
      AND ($5::text IS NULL OR EXISTS ( \
            SELECT 1 FROM note_tags nt JOIN tags tg ON tg.id = nt.tag_id \
            WHERE nt.note_id = n.id AND tg.name = $5))";

/// `FROM`/`WHERE` for current card-state counts. Binds: `$1` student,
/// `$2` deck_id, `$3` note_type_id, `$4` tag.
const CARD_SCOPE: &str = "FROM student_card_states scs \
    JOIN cards c ON c.id = scs.card_id \
    JOIN notes n ON n.id = c.note_id \
    WHERE scs.student_id = $1 \
      AND ($2::bigint IS NULL OR c.deck_id = $2) \
      AND ($3::bigint IS NULL OR n.note_type_id = $3) \
      AND ($4::text IS NULL OR EXISTS ( \
            SELECT 1 FROM note_tags nt JOIN tags tg ON tg.id = nt.tag_id \
            WHERE nt.note_id = n.id AND tg.name = $4))";

/// `GET /stats` — the caller's single-user statistics summary for one period.
pub async fn stats(
    AuthUser(claims): AuthUser,
    State(state): State<AppState>,
    Query(params): Query<StatsQuery>,
) -> Result<Json<StatsSummary>, (StatusCode, &'static str)> {
    let period = parse_period(params.period.as_deref())?;
    let (hour, tz_str) = day_start_prefs(&state.db, claims.sub).await;
    let today = today_label(Utc::now(), hour, parse_tz(&tz_str));
    let since = period_start(period, today);

    let summary = summarize_period(
        &state.db,
        claims.sub,
        period,
        since,
        params.deck_id,
        params.note_type_id,
        params.tag.as_deref(),
    )
    .await?;
    let card_counts = card_counts(
        &state.db,
        claims.sub,
        params.deck_id,
        params.note_type_id,
        params.tag.as_deref(),
    )
    .await?;

    Ok(Json(StatsSummary {
        period: summary.period,
        reviews: summary.reviews,
        time_spent_seconds: summary.time_spent_seconds,
        average_rating: summary.average_rating,
        answer_buttons: summary.answer_buttons,
        state_reviews: summary.state_reviews,
        card_counts,
    }))
}

/// `GET /stats/bundle` — all three periods (today/month/all) for one filter in a
/// single response, so the shell can drive independent per-card period toggles
/// with one fetch. `card_counts` is period-independent and provided once.
pub async fn stats_bundle(
    AuthUser(claims): AuthUser,
    State(state): State<AppState>,
    Query(params): Query<StatsQuery>,
) -> Result<Json<StatsBundle>, (StatusCode, &'static str)> {
    let (hour, tz_str) = day_start_prefs(&state.db, claims.sub).await;
    let today = today_label(Utc::now(), hour, parse_tz(&tz_str));
    let (deck, nt, tag) = (params.deck_id, params.note_type_id, params.tag.as_deref());

    let today_summary =
        summarize_period(&state.db, claims.sub, StatsPeriod::Today, period_start(StatsPeriod::Today, today), deck, nt, tag)
            .await?;
    let month_summary =
        summarize_period(&state.db, claims.sub, StatsPeriod::Month, period_start(StatsPeriod::Month, today), deck, nt, tag)
            .await?;
    let all_summary =
        summarize_period(&state.db, claims.sub, StatsPeriod::All, None, deck, nt, tag).await?;
    let card_counts = card_counts(&state.db, claims.sub, deck, nt, tag).await?;

    Ok(Json(StatsBundle {
        card_counts,
        today: today_summary,
        month: month_summary,
        all: all_summary,
    }))
}

/// The period-scoped aggregates for one `(period, filter)` — the shared core of
/// both `stats()` and `stats_bundle()`.
async fn summarize_period(
    db: &sqlx::PgPool,
    student_id: i64,
    period: StatsPeriod,
    since: Option<chrono::DateTime<Utc>>,
    deck: Option<i64>,
    nt: Option<i64>,
    tag: Option<&str>,
) -> Result<StatsPeriodSummary, (StatusCode, &'static str)> {
    let db_err = |_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error");

    let reviews: i64 = sqlx::query_scalar(&format!("SELECT COUNT(*) {}", REVIEW_SCOPE))
        .bind(student_id)
        .bind(since)
        .bind(deck)
        .bind(nt)
        .bind(tag)
        .fetch_one(db)
        .await
        .map_err(db_err)?;

    let time_spent_seconds: i64 = sqlx::query_scalar(&format!(
        "SELECT CAST(COALESCE(SUM(r.response_time_ms), 0) / 1000 AS BIGINT) {}",
        REVIEW_SCOPE
    ))
    .bind(student_id)
    .bind(since)
    .bind(deck)
    .bind(nt)
    .bind(tag)
    .fetch_one(db)
    .await
    .map_err(db_err)?;

    let average_rating: f64 = sqlx::query_scalar(&format!(
        "SELECT COALESCE(AVG(CAST(r.rating AS REAL)), 0.0) {}",
        REVIEW_SCOPE
    ))
    .bind(student_id)
    .bind(since)
    .bind(deck)
    .bind(nt)
    .bind(tag)
    .fetch_one(db)
    .await
    .map_err(db_err)?;

    let answer_rows: Vec<AnswerRow> = sqlx::query_as(&format!(
        "SELECT r.rating AS rating, COUNT(*) AS count {} GROUP BY r.rating",
        REVIEW_SCOPE
    ))
    .bind(student_id)
    .bind(since)
    .bind(deck)
    .bind(nt)
    .bind(tag)
    .fetch_all(db)
    .await
    .map_err(db_err)?;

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

    let state_rows: Vec<StateRow> = sqlx::query_as(&format!(
        "SELECT r.state_before AS state_before, COUNT(*) AS count {} GROUP BY r.state_before",
        REVIEW_SCOPE
    ))
    .bind(student_id)
    .bind(since)
    .bind(deck)
    .bind(nt)
    .bind(tag)
    .fetch_all(db)
    .await
    .map_err(db_err)?;

    let mut state_reviews = StateReviewCounts::default();
    for row in state_rows {
        match row.state_before.as_str() {
            "new" => state_reviews.new_count = row.count,
            "learning" => state_reviews.learning = row.count,
            "review" => state_reviews.review = row.count,
            "relearning" => state_reviews.relearning = row.count,
            _ => {}
        }
    }

    Ok(StatsPeriodSummary {
        period,
        reviews,
        time_spent_seconds,
        average_rating: round2(average_rating),
        answer_buttons,
        state_reviews,
    })
}

/// Current exclusive card-state counts for one filter (period-independent).
async fn card_counts(
    db: &sqlx::PgPool,
    student_id: i64,
    deck: Option<i64>,
    nt: Option<i64>,
    tag: Option<&str>,
) -> Result<CardStateCounts, (StatusCode, &'static str)> {
    let counts: CardCountRow = sqlx::query_as(&format!(
        "SELECT \
            COUNT(*) FILTER (WHERE NOT scs.suspended AND scs.buried_at IS NULL AND scs.state = 'new') AS new_count, \
            COUNT(*) FILTER (WHERE NOT scs.suspended AND scs.buried_at IS NULL AND scs.state = 'learning') AS learning_count, \
            COUNT(*) FILTER (WHERE NOT scs.suspended AND scs.buried_at IS NULL AND scs.state = 'relearning') AS relearning_count, \
            COUNT(*) FILTER (WHERE NOT scs.suspended AND scs.buried_at IS NULL AND scs.state = 'review' \
                AND COALESCE(ROUND(EXTRACT(EPOCH FROM (scs.due_at - scs.last_reviewed_at)) / 86400.0), 0) < 21) AS young_count, \
            COUNT(*) FILTER (WHERE NOT scs.suspended AND scs.buried_at IS NULL AND scs.state = 'review' \
                AND COALESCE(ROUND(EXTRACT(EPOCH FROM (scs.due_at - scs.last_reviewed_at)) / 86400.0), 0) >= 21) AS mature_count, \
            COUNT(*) FILTER (WHERE scs.suspended) AS suspended_count, \
            COUNT(*) FILTER (WHERE NOT scs.suspended AND scs.buried_at IS NOT NULL) AS buried_count, \
            COUNT(*) AS total_count \
         {}",
        CARD_SCOPE
    ))
    .bind(student_id)
    .bind(deck)
    .bind(nt)
    .bind(tag)
    .fetch_one(db)
    .await
    .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;

    Ok(CardStateCounts {
        new_count: counts.new_count,
        learning: counts.learning_count,
        review: counts.young_count + counts.mature_count,
        relearning: counts.relearning_count,
        young: counts.young_count,
        mature: counts.mature_count,
        suspended: counts.suspended_count,
        buried: counts.buried_count,
        total: counts.total_count,
    })
}

// ---------------------------------------------------------------------------
// Intervals (US-10.2)
// ---------------------------------------------------------------------------

async fn fetch_distribution(
    db: &sqlx::PgPool,
    student_id: i64,
    sql: &str,
) -> Result<Vec<StatBucket>, (StatusCode, &'static str)> {
    let rows: Vec<ValueCountRow> = sqlx::query_as(sql)
        .bind(student_id)
        .fetch_all(db)
        .await
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;
    Ok(rows
        .into_iter()
        .map(|r| StatBucket {
            value: r.value,
            count: r.count,
        })
        .collect())
}

async fn fetch_trend(
    db: &sqlx::PgPool,
    student_id: i64,
    sql: &str,
) -> Result<Vec<TrendPoint>, (StatusCode, &'static str)> {
    let rows: Vec<TrendRow> = sqlx::query_as(sql)
        .bind(student_id)
        .fetch_all(db)
        .await
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;
    Ok(rows
        .into_iter()
        .map(|r| TrendPoint {
            date: r.day.format("%Y-%m-%d").to_string(),
            average: round2(r.average),
        })
        .collect())
}

/// `GET /stats/intervals` — interval/stability/difficulty histograms plus the
/// interval/stability trends from the pre-review snapshots (US-10.2).
pub async fn intervals(
    AuthUser(claims): AuthUser,
    State(state): State<AppState>,
) -> Result<Json<IntervalStats>, (StatusCode, &'static str)> {
    let interval_distribution = fetch_distribution(
        &state.db,
        claims.sub,
        "SELECT GREATEST(0, ROUND(EXTRACT(EPOCH FROM (due_at - last_reviewed_at)) / 86400.0))::bigint AS value, \
                COUNT(*) AS count \
         FROM student_card_states \
         WHERE student_id = $1 AND state = 'review' AND due_at IS NOT NULL AND last_reviewed_at IS NOT NULL \
         GROUP BY value ORDER BY value",
    )
    .await?;

    let stability_distribution = fetch_distribution(
        &state.db,
        claims.sub,
        "SELECT GREATEST(0, ROUND(stability))::bigint AS value, COUNT(*) AS count \
         FROM student_card_states \
         WHERE student_id = $1 AND state IN ('review', 'relearning') AND stability > 0 \
         GROUP BY value ORDER BY value",
    )
    .await?;

    let difficulty_distribution = fetch_distribution(
        &state.db,
        claims.sub,
        "SELECT GREATEST(1, ROUND(difficulty))::bigint AS value, COUNT(*) AS count \
         FROM student_card_states \
         WHERE student_id = $1 AND reps > 0 \
         GROUP BY value ORDER BY value",
    )
    .await?;

    // Anki-parity "Difficulty" graph: stored FSRS difficulty D (1..=10)
    // normalized to 0..=100% via (D - 1) / 9 * 100, in 1% bins (100 folds to
    // 99). Only memory-state cards (review/relearning with stability > 0).
    let difficulty_percent_distribution = fetch_distribution(
        &state.db,
        claims.sub,
        "SELECT GREATEST(0, LEAST(99, FLOOR((difficulty - 1.0) / 9.0 * 100.0)))::bigint AS value, \
                COUNT(*) AS count \
         FROM student_card_states \
         WHERE student_id = $1 AND state IN ('review', 'relearning') AND stability > 0 \
         GROUP BY value ORDER BY value",
    )
    .await?;

    let difficulty_median_percent: f64 = sqlx::query_scalar(
        "SELECT COALESCE(PERCENTILE_CONT(0.5) WITHIN GROUP (ORDER BY (difficulty - 1.0) / 9.0 * 100.0), 0)::float8 \
         FROM student_card_states \
         WHERE student_id = $1 AND state IN ('review', 'relearning') AND stability > 0",
    )
    .bind(claims.sub)
    .fetch_one(&state.db)
    .await
    .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;

    let interval_trend = fetch_trend(
        &state.db,
        claims.sub,
        "SELECT DATE_TRUNC('day', reviewed_at) AS day, AVG(interval_before)::float8 AS average \
         FROM reviews \
         WHERE student_id = $1 AND interval_before IS NOT NULL \
         GROUP BY day ORDER BY day",
    )
    .await?;

    let stability_trend = fetch_trend(
        &state.db,
        claims.sub,
        "SELECT DATE_TRUNC('day', reviewed_at) AS day, AVG(stability_before)::float8 AS average \
         FROM reviews \
         WHERE student_id = $1 AND stability_before IS NOT NULL \
         GROUP BY day ORDER BY day",
    )
    .await?;

    Ok(Json(IntervalStats {
        interval_distribution,
        stability_distribution,
        difficulty_distribution,
        difficulty_percent_distribution,
        difficulty_median_percent,
        interval_trend,
        stability_trend,
    }))
}

// ---------------------------------------------------------------------------
// Retention (US-10.3)
// ---------------------------------------------------------------------------

/// `GET /stats/retention` — actual retention (approximate, `rating >= 3`) overall
/// plus a rolling daily series, bucketed by the student's local study day.
pub async fn retention(
    AuthUser(claims): AuthUser,
    State(state): State<AppState>,
) -> Result<Json<RetentionStats>, (StatusCode, &'static str)> {
    let (hour, tz_str) = day_start_prefs(&state.db, claims.sub).await;

    // Entire-history retention, bucketed by local study day.
    let rows: Vec<RetentionDayRow> = sqlx::query_as(
        "SELECT \
            to_char(DATE_TRUNC('day', (r.reviewed_at AT TIME ZONE $2) - make_interval(hours => $3)), 'YYYY-MM-DD') AS day, \
            COUNT(*) AS reviews, \
            SUM(CASE WHEN r.rating >= 3 THEN 1 ELSE 0 END) AS good \
         FROM reviews r \
         WHERE r.student_id = $1 \
         GROUP BY day ORDER BY day",
    )
    .bind(claims.sub)
    .bind(&tz_str)
    .bind(hour as i32)
    .fetch_all(&state.db)
    .await
    .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;

    let total: i64 = rows.iter().map(|r| r.reviews).sum();
    let good: i64 = rows.iter().map(|r| r.good).sum();
    let overall_retention = if total > 0 {
        round2(good as f64 / total as f64)
    } else {
        0.0
    };

    let series = rows
        .into_iter()
        .map(|r| RetentionPoint {
            date: r.day,
            reviews: r.reviews,
            retention: if r.reviews > 0 {
                round2(r.good as f64 / r.reviews as f64)
            } else {
                0.0
            },
        })
        .collect();

    Ok(Json(RetentionStats {
        overall_retention,
        total_reviews: total,
        series,
    }))
}

// ---------------------------------------------------------------------------
// True-retention table (US-10.14)
// ---------------------------------------------------------------------------

/// Per-age-day aggregate row for the true-retention table.
#[derive(FromRow)]
struct RetentionWindowRow {
    age_days: i32,
    is_young: bool,
    pass: i64,
    fail: i64,
}

/// Fixed-order window labels for the true-retention table.
const RETENTION_PERIODS: [&str; 5] = [
    "today",
    "yesterday",
    "last_week",
    "last_month",
    "last_year",
];

fn empty_retention_rows() -> Vec<RetentionRow> {
    RETENTION_PERIODS
        .iter()
        .map(|p| RetentionRow {
            period: (*p).to_string(),
            pass: 0,
            fail: 0,
        })
        .collect()
}

/// `GET /stats/retention-table` — Anki's *True Retention* table: pass/fail
/// counts split by card age (`young` < 21d, `mature` ≥ 21d, `all`) over five
/// **cumulative** local-study-day windows. Pass = `rating > 1`, fail = `rating
/// = 1`; only reviews with a previous interval ≥ 1 day (`interval_before >= 1`)
/// are counted. All three modes are returned in one payload so the shell
/// toggles Young/Mature/All client-side.
pub async fn retention_table(
    AuthUser(claims): AuthUser,
    State(state): State<AppState>,
) -> Result<Json<RetentionTable>, (StatusCode, &'static str)> {
    let (hour, tz_str) = day_start_prefs(&state.db, claims.sub).await;

    // Per-age-day aggregates; the five windows are cumulative, so they are
    // summed in Rust rather than with a mutually-exclusive CASE.
    let rows: Vec<RetentionWindowRow> = sqlx::query_as(
        "SELECT \
            age_days, \
            is_young, \
            SUM(CASE WHEN rating > 1 THEN 1 ELSE 0 END) AS pass, \
            SUM(CASE WHEN rating = 1 THEN 1 ELSE 0 END) AS fail \
         FROM ( \
            SELECT rating, \
                   (interval_before < 21) AS is_young, \
                   (DATE_TRUNC('day', (NOW() AT TIME ZONE $2) - make_interval(hours => $3))::date \
                    - DATE_TRUNC('day', (reviewed_at AT TIME ZONE $2) - make_interval(hours => $3))::date) AS age_days \
            FROM reviews \
            WHERE student_id = $1 AND interval_before >= 1 \
         ) t \
         WHERE age_days BETWEEN 0 AND 364 \
         GROUP BY age_days, is_young",
    )
    .bind(claims.sub)
    .bind(&tz_str)
    .bind(hour as i32)
    .fetch_all(&state.db)
    .await
    .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;

    let mut young = empty_retention_rows();
    let mut mature = empty_retention_rows();
    let mut all = empty_retention_rows();

    for row in rows {
        if row.age_days < 0 {
            continue;
        }
        // Cumulative windows, inclusive of today: [today, yesterday, week,
        // month, year].
        let membership = [
            row.age_days == 0,
            row.age_days == 1,
            row.age_days <= 6,
            row.age_days <= 29,
            row.age_days <= 364,
        ];
        for (i, member) in membership.iter().enumerate() {
            if !*member {
                continue;
            }
            all[i].pass += row.pass;
            all[i].fail += row.fail;
            if row.is_young {
                young[i].pass += row.pass;
                young[i].fail += row.fail;
            } else {
                mature[i].pass += row.pass;
                mature[i].fail += row.fail;
            }
        }
    }

    Ok(Json(RetentionTable {
        young,
        mature,
        all,
    }))
}

// ---------------------------------------------------------------------------
// Future due (US-10.15)
// ---------------------------------------------------------------------------

/// One day bucket of the future-due map.
#[derive(FromRow)]
struct FutureDueDayRow {
    day: i32,
    count: i64,
}

/// `GET /stats/future-due` — Anki's "Future due" graph: a sparse per-day count
/// of non-new, non-suspended cards by relative due day (`0` = today, `1` =
/// tomorrow, negative = overdue). Buried cards due today-or-earlier are
/// excluded. Also returns `have_backlog` (any overdue) and `daily_load`
/// (`Σ 1 / max(interval days, 1)`). Day boundaries respect the user's
/// `day_start_hour` + timezone.
pub async fn future_due(
    AuthUser(claims): AuthUser,
    State(state): State<AppState>,
) -> Result<Json<FutureDueStats>, (StatusCode, &'static str)> {
    let (hour, tz_str) = day_start_prefs(&state.db, claims.sub).await;

    let day_rows: Vec<FutureDueDayRow> = sqlx::query_as(
        "SELECT \
            (DATE_TRUNC('day', (s.due_at AT TIME ZONE $2) - make_interval(hours => $3))::date \
             - DATE_TRUNC('day', (NOW() AT TIME ZONE $2) - make_interval(hours => $3))::date) AS day, \
            COUNT(*) AS count \
         FROM student_card_states s \
         WHERE s.student_id = $1 \
           AND s.state <> 'new' \
           AND s.suspended = FALSE \
           AND s.due_at IS NOT NULL \
           AND NOT (s.buried_at IS NOT NULL \
                    AND DATE_TRUNC('day', (s.due_at AT TIME ZONE $2) - make_interval(hours => $3)) \
                      <= DATE_TRUNC('day', (NOW() AT TIME ZONE $2) - make_interval(hours => $3))) \
         GROUP BY day \
         ORDER BY day",
    )
    .bind(claims.sub)
    .bind(&tz_str)
    .bind(hour as i32)
    .fetch_all(&state.db)
    .await
    .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;

    let due: Vec<FutureDueDay> = day_rows
        .into_iter()
        .map(|r| FutureDueDay {
            day: r.day as i64,
            count: r.count,
        })
        .collect();
    let have_backlog = due.iter().any(|d| d.day < 0);

    // Expected cards/day: sum of 1 / max(interval days, 1) over review cards,
    // using the same interval definition as the Intervals distribution.
    let daily_load: i64 = sqlx::query_scalar(
        "SELECT COALESCE(ROUND(SUM( \
            1.0 / GREATEST(EXTRACT(EPOCH FROM (due_at - last_reviewed_at)) / 86400.0, 1) \
         )), 0)::bigint \
         FROM student_card_states \
         WHERE student_id = $1 AND state <> 'new' AND suspended = FALSE \
           AND due_at IS NOT NULL AND last_reviewed_at IS NOT NULL",
    )
    .bind(claims.sub)
    .fetch_one(&state.db)
    .await
    .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;

    Ok(Json(FutureDueStats {
        due,
        have_backlog,
        daily_load,
    }))
}

// ---------------------------------------------------------------------------
// Added (US-10.16)
// ---------------------------------------------------------------------------

/// One day bucket of the "Added" graph.
#[derive(FromRow)]
struct AddedDayRow {
    day_offset: i32,
    count: i64,
}

/// `GET /stats/added` — Anki's "Added" graph: a sparse per-day count of cards
/// created (`cards.created_at`), by relative local study day (`0` = today,
/// negative = days ago), ascending. Scoped to cards in decks the caller can
/// study (owner / collaborator / member of a linked class) — there is no card
/// author column. Full history returned; the shell bins client-side.
pub async fn added(
    AuthUser(claims): AuthUser,
    State(state): State<AppState>,
) -> Result<Json<AddedStats>, (StatusCode, &'static str)> {
    let (hour, tz_str) = day_start_prefs(&state.db, claims.sub).await;

    let rows: Vec<AddedDayRow> = sqlx::query_as(
        "WITH RECURSIVE granted(id) AS ( \
            SELECT d.id FROM decks d \
            WHERE d.school_id = $2 \
              AND ( \
                d.created_by = $1 \
                OR EXISTS (SELECT 1 FROM deck_collaborators dc \
                           WHERE dc.deck_id = d.id AND dc.user_id = $1) \
                OR EXISTS (SELECT 1 FROM deck_classes dcl \
                           JOIN class_members cm ON cm.class_id = dcl.class_id \
                           WHERE dcl.deck_id = d.id AND cm.user_id = $1) \
              ) \
            UNION \
            SELECT d.id FROM decks d JOIN granted g ON d.parent_id = g.id \
         ), accessible_decks AS (SELECT id FROM granted) \
         SELECT \
            (DATE_TRUNC('day', (c.created_at AT TIME ZONE $3) - make_interval(hours => $4))::date \
             - DATE_TRUNC('day', (NOW() AT TIME ZONE $3) - make_interval(hours => $4))::date) AS day_offset, \
            COUNT(*) AS count \
         FROM cards c \
         JOIN accessible_decks a ON a.id = c.deck_id \
         GROUP BY day_offset \
         ORDER BY day_offset",
    )
    .bind(claims.sub)
    .bind(claims.school_id)
    .bind(&tz_str)
    .bind(hour as i32)
    .fetch_all(&state.db)
    .await
    .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;

    let days = rows
        .into_iter()
        .map(|r| AddedDay {
            day_offset: r.day_offset as i64,
            count: r.count,
        })
        .collect();

    Ok(Json(AddedStats { days }))
}

// ---------------------------------------------------------------------------
// Card retrievability (US-10.17)
// ---------------------------------------------------------------------------

/// One card's scheduling data + its deck's FSRS weights, for the
/// retrievability histogram.
#[derive(FromRow)]
struct RetrievabilityRow {
    note_id: i64,
    deck_id: i64,
    state: Option<String>,
    stability: Option<f64>,
    difficulty: Option<f64>,
    last_reviewed_at: Option<chrono::DateTime<Utc>>,
    fsrs_parameters: serde_json::Value,
}

/// `GET /stats/retrievability` — Anki's "Card retrievability" histogram: for
/// every card in decks the caller can study, compute its current FSRS
/// retrievability with the preset's weights (falling back to the engine
/// default). `r` is computed in Rust via `fsrs::current_retrievability` (not
/// SQL). Cards without a memory state (`review`/`relearning` with stability >
/// 0) contribute `0` but still count toward their note's denominator, matching
/// Anki.
pub async fn retrievability(
    AuthUser(claims): AuthUser,
    State(state): State<AppState>,
) -> Result<Json<RetrievabilityStats>, (StatusCode, &'static str)> {
    let rows: Vec<RetrievabilityRow> = sqlx::query_as(
        "WITH RECURSIVE granted(id) AS ( \
            SELECT d.id FROM decks d \
            WHERE d.school_id = $2 \
              AND ( \
                d.created_by = $1 \
                OR EXISTS (SELECT 1 FROM deck_collaborators dc \
                           WHERE dc.deck_id = d.id AND dc.user_id = $1) \
                OR EXISTS (SELECT 1 FROM deck_classes dcl \
                           JOIN class_members cm ON cm.class_id = dcl.class_id \
                           WHERE dcl.deck_id = d.id AND cm.user_id = $1) \
              ) \
            UNION \
            SELECT d.id FROM decks d JOIN granted g ON d.parent_id = g.id \
         ), accessible_decks AS (SELECT id FROM granted) \
         SELECT c.note_id, c.deck_id, \
                scs.state::text AS state, scs.stability, scs.difficulty, scs.last_reviewed_at, \
                COALESCE(o.fsrs_parameters, '[]'::jsonb) AS fsrs_parameters \
         FROM cards c \
         JOIN accessible_decks a ON a.id = c.deck_id \
         LEFT JOIN decks d ON d.id = c.deck_id \
         LEFT JOIN deck_options o ON o.id = COALESCE(d.options_id, 0) \
         LEFT JOIN student_card_states scs ON scs.card_id = c.id AND scs.student_id = $1",
    )
    .bind(claims.sub)
    .bind(claims.school_id)
    .fetch_all(&state.db)
    .await
    .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;

    let now = Utc::now();
    let mut histogram = [0i64; 101];
    let mut sum_by_card = 0.0f64;
    let mut count = 0i64;
    // note_id -> (Σ r, card count); cards without a memory state add 0 to the
    // sum but still increment the count.
    let mut note_totals: HashMap<i64, (f64, i64)> = HashMap::new();
    // deck_id -> positive decay constant (cached per deck's preset).
    let mut decay_cache: HashMap<i64, f32> = HashMap::new();

    for row in rows {
        let note = note_totals.entry(row.note_id).or_insert((0.0, 0));
        note.1 += 1;

        let has_memory = matches!(row.state.as_deref(), Some("review") | Some("relearning"))
            && row.stability.map_or(false, |s| s > 0.0);
        if !has_memory {
            continue;
        }

        let stability = row.stability.unwrap_or(0.0) as f32;
        let difficulty = row.difficulty.unwrap_or(0.0) as f32;
        let decay = *decay_cache.entry(row.deck_id).or_insert_with(|| {
            let params: Vec<f32> =
                serde_json::from_value(row.fsrs_parameters.clone()).unwrap_or_default();
            let filled = fsrs::check_and_fill_parameters(&params)
                .unwrap_or_else(|_| fsrs::DEFAULT_PARAMETERS.to_vec());
            filled
                .get(20)
                .copied()
                .unwrap_or(fsrs::FSRS6_DEFAULT_DECAY)
        });
        let elapsed_days = match row.last_reviewed_at {
            Some(lr) => ((now - lr).num_seconds().max(0) as f64 / 86400.0) as f32,
            None => 0.0,
        };

        let r = fsrs::current_retrievability(
            fsrs::MemoryState {
                stability,
                difficulty,
            },
            elapsed_days,
            decay,
        )
        .clamp(0.0, 1.0);

        let percent = ((r * 100.0).floor() as i64).clamp(0, 100);
        histogram[percent as usize] += 1;
        sum_by_card += r as f64;
        count += 1;
        note.0 += r as f64;
    }

    let retrievability: Vec<RetrievabilityBin> = (0..=100)
        .filter(|p| histogram[*p] > 0)
        .map(|p| RetrievabilityBin {
            percent: p as i64,
            count: histogram[p],
        })
        .collect();

    let average = if count > 0 {
        sum_by_card * 100.0 / count as f64
    } else {
        0.0
    };
    let sum_by_note = note_totals
        .values()
        .map(|(sum, n)| if *n > 0 { sum / *n as f64 } else { 0.0 })
        .sum();

    Ok(Json(RetrievabilityStats {
        retrievability,
        average,
        sum_by_card,
        sum_by_note,
    }))
}

// ---------------------------------------------------------------------------
// Activity (US-10.5)
// ---------------------------------------------------------------------------

/// `GET /stats/activity` — reviews by hour-of-day, the full daily series (for a
/// calendar heatmap), and current/longest streaks (local study days).
pub async fn activity(
    AuthUser(claims): AuthUser,
    State(state): State<AppState>,
) -> Result<Json<ActivityStats>, (StatusCode, &'static str)> {
    let (hour, tz_str) = day_start_prefs(&state.db, claims.sub).await;

    let hourly_rows: Vec<ValueCountRow> = sqlx::query_as(
        "SELECT EXTRACT(hour FROM (r.reviewed_at AT TIME ZONE $2))::bigint AS value, COUNT(*) AS count \
         FROM reviews r WHERE r.student_id = $1 \
         GROUP BY value ORDER BY value",
    )
    .bind(claims.sub)
    .bind(&tz_str)
    .fetch_all(&state.db)
    .await
    .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;
    let hourly: Vec<HourCount> = hourly_rows
        .into_iter()
        .map(|r| HourCount {
            hour: r.value,
            count: r.count,
        })
        .collect();

    let daily_rows: Vec<RetentionDayRow> = sqlx::query_as(
        "SELECT \
            to_char(DATE_TRUNC('day', (r.reviewed_at AT TIME ZONE $2) - make_interval(hours => $3)), 'YYYY-MM-DD') AS day, \
            COUNT(*) AS reviews, \
            0::bigint AS good \
         FROM reviews r \
         WHERE r.student_id = $1 \
         GROUP BY day ORDER BY day",
    )
    .bind(claims.sub)
    .bind(&tz_str)
    .bind(hour as i32)
    .fetch_all(&state.db)
    .await
    .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;
    let daily: Vec<DayCount> = daily_rows
        .into_iter()
        .map(|r| DayCount {
            date: r.day,
            reviews: r.reviews,
        })
        .collect();

    // Streaks from the distinct local study days.
    let today = today_label(Utc::now(), hour, parse_tz(&tz_str));
    let days: Vec<chrono::NaiveDate> = daily
        .iter()
        .filter_map(|d| chrono::NaiveDate::parse_from_str(&d.date, "%Y-%m-%d").ok())
        .collect();

    let longest_streak = longest_streak(&days);
    let current_streak = current_streak(&days, today);

    Ok(Json(ActivityStats {
        hourly,
        daily,
        current_streak,
        longest_streak,
    }))
}

/// The length of the longest run of consecutive calendar days.
pub(crate) fn longest_streak(days: &[chrono::NaiveDate]) -> i64 {
    let mut sorted: Vec<chrono::NaiveDate> = days.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    let mut best = 0i64;
    let mut run = 0i64;
    let mut prev: Option<chrono::NaiveDate> = None;
    for d in sorted {
        run = match prev {
            Some(p) if d == p + Duration::days(1) => run + 1,
            _ => 1,
        };
        best = best.max(run);
        prev = Some(d);
    }
    best
}

/// The run of consecutive days ending today (or yesterday, if today is empty).
pub(crate) fn current_streak(days: &[chrono::NaiveDate], today: chrono::NaiveDate) -> i64 {
    let set: std::collections::HashSet<chrono::NaiveDate> = days.iter().copied().collect();
    let mut cursor = if set.contains(&today) {
        today
    } else {
        today - Duration::days(1)
    };
    let mut streak = 0i64;
    while set.contains(&cursor) {
        streak += 1;
        cursor -= Duration::days(1);
    }
    streak
}

// ---------------------------------------------------------------------------
// Export (US-10.10)
// ---------------------------------------------------------------------------

/// `GET /stats/export?period=...` — a CSV of the caller's daily review series.
pub async fn export(
    AuthUser(claims): AuthUser,
    State(state): State<AppState>,
    Query(params): Query<StatsQuery>,
) -> Result<Json<ExportResponse>, (StatusCode, &'static str)> {
    let period = parse_period(params.period.as_deref())?;
    let (hour, tz_str) = day_start_prefs(&state.db, claims.sub).await;
    let today = today_label(Utc::now(), hour, parse_tz(&tz_str));
    let since = period_start(period, today);

    let rows: Vec<RetentionDayRow> = sqlx::query_as(
        "SELECT \
            to_char(DATE_TRUNC('day', (r.reviewed_at AT TIME ZONE $2) - make_interval(hours => $3)), 'YYYY-MM-DD') AS day, \
            COUNT(*) AS reviews, \
            SUM(CASE WHEN r.rating >= 3 THEN 1 ELSE 0 END) AS good \
         FROM reviews r \
         WHERE r.student_id = $1 AND ($4::timestamptz IS NULL OR r.reviewed_at >= $4) \
         GROUP BY day ORDER BY day",
    )
    .bind(claims.sub)
    .bind(&tz_str)
    .bind(hour as i32)
    .bind(since)
    .fetch_all(&state.db)
    .await
    .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;

    let mut csv = String::from("date,reviews,retention\n");
    for r in &rows {
        let retention = if r.reviews > 0 {
            round2(r.good as f64 / r.reviews as f64)
        } else {
            0.0
        };
        csv.push_str(&format!("{},{},{}\n", r.day, r.reviews, retention));
    }

    Ok(Json(ExportResponse {
        filename: format!("anjuman-stats-{}.csv", period.as_str()),
        csv,
    }))
}

// ---------------------------------------------------------------------------
// Answer buttons (grouped by state bucket)
// ---------------------------------------------------------------------------

#[derive(FromRow)]
struct BucketRatingRow {
    bucket: String,
    rating: i64,
    count: i64,
}

#[derive(FromRow)]
struct ReviewCountRow {
    day: String,
    bucket: String,
    count: i64,
    time_ms: i64,
}

/// `GET /stats/answer-buttons` — Anki's grouped answer-buttons chart: reviews
/// within the period cross-tabbed by state bucket (learning/young/mature) ×
/// button. `new` (first-time) reviews are excluded; relearning folds into
/// learning; review cards split by `interval_before` (>= 21d = mature).
pub async fn answer_buttons(
    AuthUser(claims): AuthUser,
    State(state): State<AppState>,
    Query(params): Query<StatsQuery>,
) -> Result<Json<AnswerButtonsStats>, (StatusCode, &'static str)> {
    let period = parse_period(params.period.as_deref())?;
    let (hour, tz_str) = day_start_prefs(&state.db, claims.sub).await;
    let today = today_label(Utc::now(), hour, parse_tz(&tz_str));
    let since = period_start(period, today);

    let rows: Vec<BucketRatingRow> = sqlx::query_as(
        "SELECT \
            CASE \
                WHEN r.state_before IN ('learning', 'relearning') THEN 'learning' \
                WHEN r.state_before = 'review' AND COALESCE(r.interval_before, 0) < 21 THEN 'young' \
                ELSE 'mature' \
            END AS bucket, \
            r.rating AS rating, \
            COUNT(*) AS count \
         FROM reviews r \
         JOIN cards c ON c.id = r.card_id \
         JOIN notes n ON n.id = c.note_id \
         WHERE r.student_id = $1 \
           AND ($2::timestamptz IS NULL OR r.reviewed_at >= $2) \
           AND ($3::bigint IS NULL OR c.deck_id = $3) \
           AND ($4::bigint IS NULL OR n.note_type_id = $4) \
           AND ($5::text IS NULL OR EXISTS ( \
                SELECT 1 FROM note_tags nt JOIN tags tg ON tg.id = nt.tag_id \
                WHERE nt.note_id = n.id AND tg.name = $5)) \
           AND r.state_before <> 'new' \
         GROUP BY bucket, r.rating",
    )
    .bind(claims.sub)
    .bind(since)
    .bind(params.deck_id)
    .bind(params.note_type_id)
    .bind(params.tag.as_deref())
    .fetch_all(&state.db)
    .await
    .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;

    // Fixed order [learning, young, mature], each with all four buttons (zeros
    // where absent).
    let mut buckets = vec![
        AnswerButtonBucket {
            bucket: "learning".to_string(),
            ..Default::default()
        },
        AnswerButtonBucket {
            bucket: "young".to_string(),
            ..Default::default()
        },
        AnswerButtonBucket {
            bucket: "mature".to_string(),
            ..Default::default()
        },
    ];

    for row in rows {
        let Some(b) = buckets.iter_mut().find(|b| b.bucket == row.bucket) else {
            continue;
        };
        match row.rating {
            1 => b.again = row.count,
            2 => b.hard = row.count,
            3 => b.good = row.count,
            4 => b.easy = row.count,
            _ => {}
        }
    }

    Ok(Json(AnswerButtonsStats { period, buckets }))
}

// ---------------------------------------------------------------------------
// Review counts (per-day, per-bucket) — Anki's "Reviews" graph
// ---------------------------------------------------------------------------

/// `GET /stats/review-counts?period=month|threemonths|year` — a dense per-day
/// series of review counts and time, split by state bucket, for the Anki
/// "Reviews" graph. No subject filter (decision 2026-12). `new` folds into
/// `learn`; `relearning` is separate; review cards split at 21 days.
pub async fn review_counts(
    AuthUser(claims): AuthUser,
    State(state): State<AppState>,
    Query(params): Query<StatsQuery>,
) -> Result<Json<ReviewCounts>, (StatusCode, &'static str)> {
    let period = parse_period(params.period.as_deref())?;
    let period_days = match period {
        StatsPeriod::Month => 30,
        StatsPeriod::ThreeMonths => 90,
        StatsPeriod::Year => 365,
        _ => {
            return Err((
                StatusCode::BAD_REQUEST,
                "period must be month, threemonths, or year",
            ))
        }
    };

    let (hour, tz_str) = day_start_prefs(&state.db, claims.sub).await;
    let today = today_label(Utc::now(), hour, parse_tz(&tz_str));
    // Coarse lower bound (a little wider than the exact window); Rust filters by
    // offset below.
    let since = start_of_today(today) - Duration::days(period_days + 1);

    let rows: Vec<ReviewCountRow> = sqlx::query_as(
        "SELECT \
            to_char(DATE_TRUNC('day', (r.reviewed_at AT TIME ZONE $2) - make_interval(hours => $3)), 'YYYY-MM-DD') AS day, \
            CASE \
                WHEN r.state_before IN ('learning', 'new') THEN 'learn' \
                WHEN r.state_before = 'relearning' THEN 'relearn' \
                WHEN r.state_before = 'review' AND COALESCE(r.interval_before, 0) < 21 THEN 'young' \
                ELSE 'mature' \
            END AS bucket, \
            COUNT(*) AS count, \
            CAST(COALESCE(SUM(r.response_time_ms), 0) AS BIGINT) AS time_ms \
         FROM reviews r \
         WHERE r.student_id = $1 AND r.reviewed_at >= $4 \
         GROUP BY day, bucket",
    )
    .bind(claims.sub)
    .bind(&tz_str)
    .bind(hour as i32)
    .bind(since)
    .fetch_all(&state.db)
    .await
    .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;

    // Dense array: offsets -(period_days-1) ..= 0, oldest first.
    let mut days: Vec<ReviewCountDay> = (0..period_days)
        .map(|i| ReviewCountDay {
            day_offset: i - (period_days - 1),
            ..Default::default()
        })
        .collect();

    let mut total_reviews = 0i64;
    let mut total_time_ms = 0i64;
    let mut days_studied = 0i64;

    for row in rows {
        let Ok(day) = chrono::NaiveDate::parse_from_str(&row.day, "%Y-%m-%d") else {
            continue;
        };
        let offset = (day - today).num_days(); // 0 = today, negative = past
        let idx = offset + (period_days - 1);
        if idx < 0 || idx >= period_days {
            continue;
        }
        let slot = &mut days[idx as usize];
        let had = slot.learn + slot.relearn + slot.young + slot.mature;
        match row.bucket.as_str() {
            "learn" => {
                slot.learn += row.count;
                slot.learn_ms += row.time_ms;
            }
            "relearn" => {
                slot.relearn += row.count;
                slot.relearn_ms += row.time_ms;
            }
            "young" => {
                slot.young += row.count;
                slot.young_ms += row.time_ms;
            }
            "mature" => {
                slot.mature += row.count;
                slot.mature_ms += row.time_ms;
            }
            _ => continue,
        }
        if had == 0 {
            days_studied += 1;
        }
        total_reviews += row.count;
        total_time_ms += row.time_ms;
    }

    Ok(Json(ReviewCounts {
        period,
        period_days,
        days_studied,
        total_reviews,
        total_time_ms,
        days,
    }))
}

// ---------------------------------------------------------------------------
// Hourly breakdown — Anki's "Hours" graph
// ---------------------------------------------------------------------------

/// One local clock hour's aggregate counts.
#[derive(FromRow)]
struct HourRow {
    hour: i64,
    total: i64,
    correct: i64,
}

/// `GET /stats/hours?period=month|threemonths|year` — a dense 24-slot hourly
/// series of review totals and correct counts (`rating > 1`), bucketed by the
/// user's **local clock hour**, for Anki's "Hours" graph. Hour bucketing uses
/// the timezone only (no `day_start_hour` shift). No subject filter (decision
/// 2026-12).
pub async fn hours(
    AuthUser(claims): AuthUser,
    State(state): State<AppState>,
    Query(params): Query<StatsQuery>,
) -> Result<Json<HourlyStats>, (StatusCode, &'static str)> {
    let period = parse_period(params.period.as_deref())?;
    let period_days = match period {
        StatsPeriod::Month => 30,
        StatsPeriod::ThreeMonths => 90,
        StatsPeriod::Year => 365,
        _ => {
            return Err((
                StatusCode::BAD_REQUEST,
                "period must be month, threemonths, or year",
            ))
        }
    };

    let (day_start_hour, tz_str) = day_start_prefs(&state.db, claims.sub).await;
    let tz = parse_tz(&tz_str);
    // Exact local window: the most recent day boundary, N days back.
    let since = day_start_local(Utc::now(), day_start_hour, tz) - Duration::days(period_days);

    let rows: Vec<HourRow> = sqlx::query_as(
        "SELECT \
            CAST(EXTRACT(hour FROM (r.reviewed_at AT TIME ZONE $2)) AS BIGINT) AS hour, \
            COUNT(*) AS total, \
            CAST(COALESCE(SUM(CASE WHEN r.rating > 1 THEN 1 ELSE 0 END), 0) AS BIGINT) AS correct \
         FROM reviews r \
         WHERE r.student_id = $1 AND r.reviewed_at >= $3 \
         GROUP BY hour",
    )
    .bind(claims.sub)
    .bind(&tz_str)
    .bind(since)
    .fetch_all(&state.db)
    .await
    .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;

    // Dense array: exactly 24 slots, hour 0..23 ascending.
    let mut hours: Vec<HourBucket> = (0..24)
        .map(|h| HourBucket {
            hour: h,
            ..Default::default()
        })
        .collect();

    for row in rows {
        if !(0..24).contains(&row.hour) {
            continue;
        }
        let slot = &mut hours[row.hour as usize];
        slot.total = row.total;
        slot.correct = row.correct;
    }

    Ok(Json(HourlyStats { period, hours }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Timelike};

    fn utc(y: i32, m: u32, d: u32, h: u32, mi: u32) -> chrono::DateTime<Utc> {
        Utc.with_ymd_and_hms(y, m, d, h, mi, 0).unwrap()
    }

    /// US-10.6 — the day boundary is the most recent `day_start_hour` wall clock
    /// in the given zone, expressed back in UTC.
    #[test]
    fn day_start_local_midnight_utc() {
        // 2026-12-08 02:00 UTC, day start 4 → boundary is 2026-12-07 04:00 UTC.
        let b = day_start_local(utc(2026, 12, 8, 2, 0), 4, Tz::UTC);
        assert_eq!(b, utc(2026, 12, 7, 4, 0));
    }

    #[test]
    fn day_start_local_after_boundary_is_today() {
        let b = day_start_local(utc(2026, 12, 8, 10, 0), 4, Tz::UTC);
        assert_eq!(b, utc(2026, 12, 8, 4, 0));
    }

    #[test]
    fn day_start_local_respects_zone() {
        // 2026-12-08 01:00 UTC is 2026-12-08 12:00 in Sydney (UTC+11 in Dec).
        // With day start 4, the boundary is 2026-12-08 04:00 Sydney = 17:00 UTC prev day.
        let tz = parse_tz("Australia/Sydney");
        let b = day_start_local(utc(2026, 12, 8, 1, 0), 4, tz);
        // Local is 12:00 on the 8th; boundary 04:00 on the 8th Sydney.
        assert_eq!(b.with_timezone(&tz).date_naive(), chrono::NaiveDate::from_ymd_opt(2026, 12, 8).unwrap());
        assert_eq!(b.with_timezone(&tz).hour(), 4);
    }

    #[test]
    fn longest_streak_counts_consecutive_days() {
        let d = |day| chrono::NaiveDate::from_ymd_opt(2026, 12, day).unwrap();
        // 1,2,3 and 5,6 → longest 3.
        assert_eq!(longest_streak(&[d(1), d(2), d(3), d(5), d(6)]), 3);
        assert_eq!(longest_streak(&[]), 0);
    }

    #[test]
    fn current_streak_ends_today_or_yesterday() {
        let d = |day| chrono::NaiveDate::from_ymd_opt(2026, 12, day).unwrap();
        // Ends today (8): 6,7,8 → 3.
        assert_eq!(current_streak(&[d(6), d(7), d(8)], d(8)), 3);
        // Today empty but yesterday (7) consistent: 6,7 → 2.
        assert_eq!(current_streak(&[d(6), d(7)], d(8)), 2);
        // Gap → 0.
        assert_eq!(current_streak(&[d(1)], d(8)), 0);
    }
}
