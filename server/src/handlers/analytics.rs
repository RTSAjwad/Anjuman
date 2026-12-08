// Analytics & progress tracking.
//
// Student-facing:
//   GET /analytics/me              — Personal stats summary
//   GET /analytics/me/daily        — Daily review breakdown (30 days)
//
// Teacher-facing:
//   GET /analytics/classes/:id     — Class overview with per-student table
//   GET /analytics/classes/:id/students/:student_id  — Drill into one student

use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use chrono::{Datelike, Utc};
use sqlx::FromRow;

use anjuman_contracts::analytics::{
    Breakdown, CardDifficultyReport, CardDifficultyRow, CardStateCounts, ClassAnalytics, DailyPoint,
    DeckCoverage, DifficultCard, RetentionPoint, StudentDetail, StudentStats, StudentStatsWithEmail,
};

use crate::{
    auth::AuthUser,
    handlers::{classes, decks},
    note_types,
    state::AppState,
};

// ---------------------------------------------------------------------------
// Row structs for sqlx::query_as
// ---------------------------------------------------------------------------

#[derive(FromRow)]
struct DailyRow {
    day: String,
    review_count: i64,
    avg_rating: f64,
    avg_time: f64,
}

#[derive(FromRow)]
struct RetentionRow {
    total: i64,
    good: i64,
}

#[derive(FromRow)]
struct DifficultCardRow {
    card_id: i64,
    template_id: i64,
    note_type_id: i64,
    fields_json: sqlx::types::Json<serde_json::Map<String, serde_json::Value>>,
    avg_rating: f64,
    total_reviews: i64,
}

#[derive(FromRow)]
struct StudentRow {
    student_id: i64,
    email: String,
}

#[derive(FromRow)]
struct ReviewDay {
    reviewed_at: chrono::DateTime<Utc>,
}

#[derive(FromRow)]
struct ClassDayRow {
    day: String,
    reviews: i64,
    good: i64,
}

#[derive(FromRow)]
struct StateDistRow {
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
struct DeckCoverageRow {
    deck_id: i64,
    deck_title: String,
    card_count: i64,
}

#[derive(FromRow)]
struct BreakdownRow {
    id: i64,
    label: String,
    reviews: i64,
    good: i64,
}

#[derive(FromRow)]
struct CardDiffRow {
    card_id: i64,
    template_id: i64,
    note_type_id: i64,
    fields_json: sqlx::types::Json<serde_json::Map<String, serde_json::Value>>,
    reviews: i64,
    again_count: i64,
    good: i64,
    lapses: i64,
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn start_of_today() -> chrono::DateTime<Utc> {
    Utc::now()
        .date_naive()
        .and_hms_opt(0, 0, 0)
        .unwrap()
        .and_utc()
}

fn start_of_week() -> chrono::DateTime<Utc> {
    let date = Utc::now().date_naive();
    let days_since_monday = date.weekday().num_days_from_monday() as i64;
    let monday = date - chrono::Duration::days(days_since_monday);
    monday.and_hms_opt(0, 0, 0).unwrap().and_utc()
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

// ---------------------------------------------------------------------------
// Core metrics for a single student
// ---------------------------------------------------------------------------

struct CoreMetrics {
    total_reviews: i64,
    reviews_today: i64,
    retention_rate: f64,
    average_rating: f64,
    cards_total: i64,
    cards_mastered: i64,
    cards_learning: i64,
    cards_struggling: i64,
    study_streak_days: i64,
    time_spent_today_seconds: i64,
    sessions_this_week: i64,
}

async fn compute_core_metrics(
    db: &sqlx::PgPool,
    student_id: i64,
) -> Result<CoreMetrics, StatusCode> {
    let today = start_of_today();
    let week = start_of_week();

    let total_reviews: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM reviews WHERE student_id = $1")
            .bind(student_id)
            .fetch_one(db)
            .await
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    let reviews_today: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM reviews WHERE student_id = $1 AND reviewed_at >= $2",
    )
    .bind(student_id)
    .bind(today)
    .fetch_one(db)
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    let retention_rate = if total_reviews > 0 {
        let good_count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM reviews WHERE student_id = $1 AND rating >= 3")
                .bind(student_id)
                .fetch_one(db)
                .await
                .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
        round2(good_count as f64 / total_reviews as f64)
    } else {
        0.0
    };

    let average_rating = if total_reviews > 0 {
        let avg: f64 = sqlx::query_scalar(
            "SELECT AVG(CAST(rating AS REAL)) FROM reviews WHERE student_id = $1",
        )
        .bind(student_id)
        .fetch_one(db)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
        round2(avg)
    } else {
        0.0
    };

    let cards_total: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM student_card_states WHERE student_id = $1")
            .bind(student_id)
            .fetch_one(db)
            .await
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    let cards_mastered: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM student_card_states WHERE student_id = $1 AND state = 'review' AND stability > 10.0"
    )
    .bind(student_id)
    .fetch_one(db)
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    let cards_learning: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM student_card_states WHERE student_id = $1 AND state IN ('new', 'learning')"
    )
    .bind(student_id)
    .fetch_one(db)
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    let cards_struggling: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM student_card_states WHERE student_id = $1 AND lapses > 2",
    )
    .bind(student_id)
    .fetch_one(db)
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    // Study streak.
    let days = sqlx::query_as::<_, ReviewDay>(
        "SELECT DISTINCT reviewed_at FROM reviews WHERE student_id = $1 ORDER BY reviewed_at DESC LIMIT 365"
    )
    .bind(student_id)
    .fetch_all(db)
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    let mut review_days: std::collections::HashSet<chrono::NaiveDate> = days
        .iter()
        .map(|r| r.reviewed_at.date_naive())
        .collect();

    if reviews_today > 0 {
        review_days.insert(Utc::now().date_naive());
    }

    let today_day = today.date_naive();
    let mut check_day = if reviews_today > 0 {
        today_day
    } else {
        today_day - chrono::Duration::days(1)
    };
    let mut streak = 0i64;
    while review_days.contains(&check_day) {
        streak += 1;
        check_day -= chrono::Duration::days(1);
    }

    let time_spent_today_seconds: i64 = sqlx::query_scalar(
        "SELECT CAST(COALESCE(SUM(response_time_ms), 0) / 1000 AS BIGINT) FROM reviews WHERE student_id = $1 AND reviewed_at >= $2"
    )
    .bind(student_id)
    .bind(today)
    .fetch_one(db)
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    let sessions_this_week: i64 = sqlx::query_scalar(
        "SELECT COUNT(DISTINCT DATE_TRUNC('day', reviewed_at)) FROM reviews WHERE student_id = $1 AND reviewed_at >= $2",
    )
    .bind(student_id)
    .bind(week)
    .fetch_one(db)
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    Ok(CoreMetrics {
        total_reviews,
        reviews_today,
        retention_rate,
        average_rating,
        cards_total,
        cards_mastered,
        cards_learning,
        cards_struggling,
        study_streak_days: streak,
        time_spent_today_seconds,
        sessions_this_week,
    })
}

async fn compute_daily_breakdown(
    db: &sqlx::PgPool,
    student_id: i64,
    days: i64,
) -> Result<Vec<DailyPoint>, StatusCode> {
    let (hour, tz_str) = crate::handlers::stats::day_start_prefs(db, student_id).await;
    let since = start_of_today() - chrono::Duration::days(days);

    // Bucket by the student's local study day (US-10.6 / D4).
    let rows = sqlx::query_as::<_, DailyRow>(
        r#"
        SELECT
            to_char(DATE_TRUNC('day', (reviewed_at AT TIME ZONE $2) - make_interval(hours => $3)), 'YYYY-MM-DD') AS day,
            COUNT(*) AS review_count,
            AVG(CAST(rating AS REAL)) AS avg_rating,
            COALESCE(AVG(CAST(response_time_ms AS REAL)), 0) AS avg_time
        FROM reviews
        WHERE student_id = $1 AND reviewed_at >= $4
        GROUP BY day
        ORDER BY day ASC
        "#,
    )
    .bind(student_id)
    .bind(&tz_str)
    .bind(hour as i32)
    .bind(since)
    .fetch_all(db)
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    Ok(rows
        .into_iter()
        .map(|r| DailyPoint {
            date: r.day,
            reviews: r.review_count,
            avg_rating: round2(r.avg_rating),
            avg_time_ms: round2(r.avg_time),
        })
        .collect())
}

// ---------------------------------------------------------------------------
// Student-facing endpoints
// ---------------------------------------------------------------------------

pub async fn my_stats(
    AuthUser(claims): AuthUser,
    State(state): State<AppState>,
) -> Result<Json<StudentStats>, StatusCode> {
    let m = compute_core_metrics(&state.db, claims.sub).await?;

    Ok(Json(StudentStats {
        student_id: claims.sub,
        total_reviews: m.total_reviews,
        reviews_today: m.reviews_today,
        retention_rate: m.retention_rate,
        average_rating: m.average_rating,
        cards_total: m.cards_total,
        cards_mastered: m.cards_mastered,
        cards_learning: m.cards_learning,
        cards_struggling: m.cards_struggling,
        study_streak_days: m.study_streak_days,
        time_spent_today_seconds: m.time_spent_today_seconds,
        sessions_this_week: m.sessions_this_week,
    }))
}

pub async fn my_daily(
    AuthUser(claims): AuthUser,
    State(state): State<AppState>,
) -> Result<Json<Vec<DailyPoint>>, StatusCode> {
    compute_daily_breakdown(&state.db, claims.sub, 30)
        .await
        .map(Json)
}

// ---------------------------------------------------------------------------
// Teacher-facing endpoints
// ---------------------------------------------------------------------------

async fn check_class_access(
    db: &sqlx::PgPool,
    class_id: i64,
    school_id: i64,
    claims: &crate::auth::Claims,
) -> Result<(), (StatusCode, &'static str)> {
    if !crate::permissions::can_view_analytics(claims) {
        return Err((
            StatusCode::FORBIDDEN,
            "Only teachers and admins can view class analytics",
        ));
    }
    classes::check_class_member(db, class_id, school_id, claims).await
}

pub async fn class_analytics(
    AuthUser(claims): AuthUser,
    State(state): State<AppState>,
    Path(class_id): Path<i64>,
) -> Result<Json<ClassAnalytics>, (StatusCode, &'static str)> {
    check_class_access(&state.db, class_id, claims.school_id, &claims).await?;

    let class_name: String = sqlx::query_scalar("SELECT name FROM classes WHERE id = $1")
        .bind(class_id)
        .fetch_one(&state.db)
        .await
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;

    let students_enrolled: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM class_members WHERE class_id = $1 AND role = 'student'",
    )
    .bind(class_id)
    .fetch_one(&state.db)
    .await
    .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;

    // Average retention: per-student average of their individual retention rates.
    let retention_rows = sqlx::query_as::<_, RetentionRow>(
        r#"
        SELECT COUNT(*) as total, SUM(CASE WHEN r.rating >= 3 THEN 1 ELSE 0 END) as good
        FROM reviews r
        JOIN class_members cm ON cm.user_id = r.student_id AND cm.class_id = $1
        GROUP BY r.student_id
        "#,
    )
    .bind(class_id)
    .fetch_all(&state.db)
    .await
    .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;

    let average_retention = if retention_rows.is_empty() {
        0.0
    } else {
        let sum: f64 = retention_rows
            .iter()
            .map(|r| {
                if r.total > 0 {
                    r.good as f64 / r.total as f64
                } else {
                    0.0
                }
            })
            .sum();
        round2(sum / retention_rows.len() as f64)
    };

    // Most difficult cards.
    let difficult_cards = sqlx::query_as::<_, DifficultCardRow>(
        r#"
        SELECT r.card_id, c.template_id, n.note_type_id, n.fields_json,
               AVG(CAST(r.rating AS REAL)) as avg_rating, COUNT(*) as total_reviews
        FROM reviews r
        JOIN cards c ON c.id = r.card_id
        JOIN notes n ON n.id = c.note_id
        JOIN class_members cm ON cm.user_id = r.student_id AND cm.class_id = $1
        GROUP BY r.card_id, c.template_id, n.note_type_id, n.fields_json
        HAVING COUNT(*) >= 5
        ORDER BY avg_rating ASC
        LIMIT 5
        "#,
    )
    .bind(class_id)
    .fetch_all(&state.db)
    .await
    .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;

    let mut most_difficult_cards: Vec<DifficultCard> = Vec::new();
    for c in difficult_cards {
        let fields: note_types::NoteFields = c.fields_json.0;
        let nt = crate::note_types::get_note_type(&state.db, c.note_type_id)
            .await
            .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;
        let rendered = crate::note_types::render_card(&nt.templates, c.template_id, &fields)
            .unwrap_or_else(|| crate::note_types::RenderedCard {
                template_id: c.template_id,
                front: "(unknown)".to_string(),
                back: String::new(),
            });
        most_difficult_cards.push(DifficultCard {
            card_id: c.card_id,
            front: rendered.front,
            avg_rating: round2(c.avg_rating),
            total_reviews: c.total_reviews,
        });
    }

    // Per-student rows.
    let students = sqlx::query_as::<_, StudentRow>(
        "SELECT u.id as student_id, u.email FROM class_members cm JOIN users u ON u.id = cm.user_id WHERE cm.class_id = $1 AND cm.role = 'student' ORDER BY u.email"
    )
    .bind(class_id)
    .fetch_all(&state.db)
    .await
    .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;

    let mut student_rows: Vec<StudentStatsWithEmail> = Vec::new();

    for s in students {
        let sid = s.student_id;

        let total_reviews: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM reviews WHERE student_id = $1")
                .bind(sid)
                .fetch_one(&state.db)
                .await
                .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;

        let retention_rate = if total_reviews > 0 {
            let good: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM reviews WHERE student_id = $1 AND rating >= 3",
            )
            .bind(sid)
            .fetch_one(&state.db)
            .await
            .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;
            round2(good as f64 / total_reviews as f64)
        } else {
            0.0
        };

        let cards_mastered: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM student_card_states WHERE student_id = $1 AND state = 'review' AND stability > 10.0"
        )
        .bind(sid)
        .fetch_one(&state.db)
        .await
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;

        let last_active: Option<chrono::DateTime<Utc>> =
            sqlx::query_scalar("SELECT MAX(reviewed_at) FROM reviews WHERE student_id = $1")
                .bind(sid)
                .fetch_one(&state.db)
                .await
                .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;

        student_rows.push(StudentStatsWithEmail {
            student_id: sid,
            email: s.email,
            total_reviews,
            retention_rate,
            cards_mastered,
            last_active,
        });
    }

    Ok(Json(ClassAnalytics {
        class_name,
        students_enrolled,
        average_retention,
        most_difficult_cards,
        students: student_rows,
        retention_series: class_retention_series(&state.db, class_id).await?,
        student_state_distribution: class_state_distribution(&state.db, class_id).await?,
        deck_coverage: class_deck_coverage(&state.db, class_id).await?,
        anomaly: if students_enrolled > 0 && average_retention < 0.5 {
            Some("low_retention".to_string())
        } else {
            None
        },
    }))
}

/// US-10.8 — class cohort retention over time. Class roll-ups use a single
/// (school-default / UTC) day boundary, unlike the per-student local bucketing.
async fn class_retention_series(
    db: &sqlx::PgPool,
    class_id: i64,
) -> Result<Vec<RetentionPoint>, (StatusCode, &'static str)> {
    let rows = sqlx::query_as::<_, ClassDayRow>(
        r#"
        SELECT
            to_char(DATE_TRUNC('day', r.reviewed_at), 'YYYY-MM-DD') AS day,
            COUNT(*) AS reviews,
            SUM(CASE WHEN r.rating >= 3 THEN 1 ELSE 0 END) AS good
        FROM reviews r
        JOIN class_members cm ON cm.user_id = r.student_id AND cm.class_id = $1
        GROUP BY day ORDER BY day
        "#,
    )
    .bind(class_id)
    .fetch_all(db)
    .await
    .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;

    Ok(rows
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
        .collect())
}

/// US-10.8 — aggregate current card-state distribution across the class.
async fn class_state_distribution(
    db: &sqlx::PgPool,
    class_id: i64,
) -> Result<CardStateCounts, (StatusCode, &'static str)> {
    let r = sqlx::query_as::<_, StateDistRow>(
        r#"
        SELECT
            COUNT(*) FILTER (WHERE NOT scs.suspended AND scs.buried_at IS NULL AND scs.state = 'new') AS new_count,
            COUNT(*) FILTER (WHERE NOT scs.suspended AND scs.buried_at IS NULL AND scs.state = 'learning') AS learning_count,
            COUNT(*) FILTER (WHERE NOT scs.suspended AND scs.buried_at IS NULL AND scs.state = 'relearning') AS relearning_count,
            COUNT(*) FILTER (WHERE NOT scs.suspended AND scs.buried_at IS NULL AND scs.state = 'review'
                AND COALESCE(ROUND(EXTRACT(EPOCH FROM (scs.due_at - scs.last_reviewed_at)) / 86400.0), 0) < 21) AS young_count,
            COUNT(*) FILTER (WHERE NOT scs.suspended AND scs.buried_at IS NULL AND scs.state = 'review'
                AND COALESCE(ROUND(EXTRACT(EPOCH FROM (scs.due_at - scs.last_reviewed_at)) / 86400.0), 0) >= 21) AS mature_count,
            COUNT(*) FILTER (WHERE scs.suspended) AS suspended_count,
            COUNT(*) FILTER (WHERE NOT scs.suspended AND scs.buried_at IS NOT NULL) AS buried_count,
            COUNT(*) AS total_count
        FROM student_card_states scs
        JOIN class_members cm ON cm.user_id = scs.student_id AND cm.class_id = $1
        "#,
    )
    .bind(class_id)
    .fetch_one(db)
    .await
    .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;

    Ok(CardStateCounts {
        new_count: r.new_count,
        learning: r.learning_count,
        review: r.young_count + r.mature_count,
        relearning: r.relearning_count,
        young: r.young_count,
        mature: r.mature_count,
        suspended: r.suspended_count,
        buried: r.buried_count,
        total: r.total_count,
    })
}

/// US-10.8 — decks assigned to the class (via `deck_classes`).
async fn class_deck_coverage(
    db: &sqlx::PgPool,
    class_id: i64,
) -> Result<Vec<DeckCoverage>, (StatusCode, &'static str)> {
    let rows = sqlx::query_as::<_, DeckCoverageRow>(
        r#"
        SELECT d.id AS deck_id, d.title AS deck_title, COUNT(c.id) AS card_count
        FROM deck_classes dc
        JOIN decks d ON d.id = dc.deck_id
        LEFT JOIN cards c ON c.deck_id = d.id
        WHERE dc.class_id = $1
        GROUP BY d.id, d.title
        ORDER BY d.title
        "#,
    )
    .bind(class_id)
    .fetch_all(db)
    .await
    .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;

    Ok(rows
        .into_iter()
        .map(|r| DeckCoverage {
            deck_id: r.deck_id,
            deck_title: r.deck_title,
            card_count: r.card_count,
        })
        .collect())
}

pub async fn student_detail(
    AuthUser(claims): AuthUser,
    State(state): State<AppState>,
    Path((class_id, student_id)): Path<(i64, i64)>,
) -> Result<Json<StudentDetail>, (StatusCode, &'static str)> {
    check_class_access(&state.db, class_id, claims.school_id, &claims).await?;

    let enrolled: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM class_members WHERE class_id = $1 AND user_id = $2 AND role = 'student'"
    )
    .bind(class_id)
    .bind(student_id)
    .fetch_one(&state.db)
    .await
    .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;

    if enrolled == 0 {
        return Err((StatusCode::NOT_FOUND, "Student not found in this class"));
    }

    let email: String = sqlx::query_scalar("SELECT email FROM users WHERE id = $1")
        .bind(student_id)
        .fetch_one(&state.db)
        .await
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;

    let m = compute_core_metrics(&state.db, student_id)
        .await
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;

    let daily = compute_daily_breakdown(&state.db, student_id, 30)
        .await
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;

    // US-10.7 — per-deck and per-note-type strengths/weaknesses.
    let per_deck = student_breakdown(&state.db, student_id, BreakdownDim::Deck).await?;
    let per_note_type = student_breakdown(&state.db, student_id, BreakdownDim::NoteType).await?;

    // US-10.7 — formalized attention signals.
    let mut attention: Vec<String> = Vec::new();
    let last_active: Option<chrono::DateTime<Utc>> =
        sqlx::query_scalar("SELECT MAX(reviewed_at) FROM reviews WHERE student_id = $1")
            .bind(student_id)
            .fetch_one(&state.db)
            .await
            .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;
    let inactive = match last_active {
        Some(t) => (Utc::now() - t) > chrono::Duration::days(7),
        None => true,
    };
    if inactive {
        attention.push("inactive_7d".to_string());
    }
    if m.total_reviews >= 10 && m.retention_rate < 0.5 {
        attention.push("low_retention".to_string());
    }
    let high_lapse: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM student_card_states WHERE student_id = $1 AND lapses >= 3",
    )
    .bind(student_id)
    .fetch_one(&state.db)
    .await
    .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;
    if high_lapse > 0 {
        attention.push("high_lapse".to_string());
    }

    Ok(Json(StudentDetail {
        student_id,
        email,
        total_reviews: m.total_reviews,
        reviews_today: m.reviews_today,
        retention_rate: m.retention_rate,
        average_rating: m.average_rating,
        cards_total: m.cards_total,
        cards_mastered: m.cards_mastered,
        cards_learning: m.cards_learning,
        cards_struggling: m.cards_struggling,
        study_streak_days: m.study_streak_days,
        time_spent_today_seconds: m.time_spent_today_seconds,
        sessions_this_week: m.sessions_this_week,
        daily,
        per_deck,
        per_note_type,
        attention,
    }))
}

enum BreakdownDim {
    Deck,
    NoteType,
}

/// US-10.7 — a per-deck or per-note-type review/retention breakdown for a student.
async fn student_breakdown(
    db: &sqlx::PgPool,
    student_id: i64,
    dim: BreakdownDim,
) -> Result<Vec<Breakdown>, (StatusCode, &'static str)> {
    let sql = match dim {
        BreakdownDim::Deck => {
            "SELECT c.deck_id AS id, d.title AS label, COUNT(*) AS reviews, \
                SUM(CASE WHEN r.rating >= 3 THEN 1 ELSE 0 END) AS good \
             FROM reviews r \
             JOIN cards c ON c.id = r.card_id \
             JOIN decks d ON d.id = c.deck_id \
             WHERE r.student_id = $1 \
             GROUP BY c.deck_id, d.title ORDER BY reviews DESC LIMIT 50"
        }
        BreakdownDim::NoteType => {
            "SELECT n.note_type_id AS id, nt.name AS label, COUNT(*) AS reviews, \
                SUM(CASE WHEN r.rating >= 3 THEN 1 ELSE 0 END) AS good \
             FROM reviews r \
             JOIN cards c ON c.id = r.card_id \
             JOIN notes n ON n.id = c.note_id \
             JOIN note_types nt ON nt.id = n.note_type_id \
             WHERE r.student_id = $1 \
             GROUP BY n.note_type_id, nt.name ORDER BY reviews DESC LIMIT 50"
        }
    };

    let rows = sqlx::query_as::<_, BreakdownRow>(sql)
        .bind(student_id)
        .fetch_all(db)
        .await
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;

    Ok(rows
        .into_iter()
        .map(|r| Breakdown {
            id: r.id,
            label: r.label,
            reviews: r.reviews,
            retention: if r.reviews > 0 {
                round2(r.good as f64 / r.reviews as f64)
            } else {
                0.0
            },
        })
        .collect())
}

/// Query params for `GET /analytics/cards`.
#[derive(Debug, Default, serde::Deserialize)]
pub struct CardDifficultyQuery {
    pub deck_id: Option<i64>,
    pub limit: Option<i64>,
}

/// US-10.9 — `GET /analytics/cards?deck_id=…` — per-card difficulty ranking + a
/// cohort retention figure across the deck's students (owner/teacher view).
pub async fn card_difficulty(
    AuthUser(claims): AuthUser,
    State(state): State<AppState>,
    Query(params): Query<CardDifficultyQuery>,
) -> Result<Json<CardDifficultyReport>, (StatusCode, &'static str)> {
    let deck_id = params
        .deck_id
        .ok_or((StatusCode::BAD_REQUEST, "deck_id is required"))?;
    // Teacher/admin only, and only for decks they own (no admin trump).
    crate::permissions::require_teacher_or_admin(&claims, "Only teachers and admins can view card analytics")?;
    decks::check_deck_owner(&state.db, deck_id, claims.school_id, &claims).await?;

    let limit = params.limit.unwrap_or(50).clamp(1, 200);

    let rows = sqlx::query_as::<_, CardDiffRow>(
        r#"
        SELECT c.id AS card_id, c.template_id, n.note_type_id, n.fields_json,
               COUNT(r.id) AS reviews,
               COUNT(*) FILTER (WHERE r.rating = 1) AS again_count,
               SUM(CASE WHEN r.rating >= 3 THEN 1 ELSE 0 END) AS good,
               COALESCE((SELECT SUM(scs.lapses) FROM student_card_states scs WHERE scs.card_id = c.id), 0)::bigint AS lapses
        FROM cards c
        JOIN notes n ON n.id = c.note_id
        LEFT JOIN reviews r ON r.card_id = c.id
        WHERE c.deck_id = $1
        GROUP BY c.id, c.template_id, n.note_type_id, n.fields_json
        HAVING COUNT(r.id) >= 1
        ORDER BY (SUM(CASE WHEN r.rating >= 3 THEN 1 ELSE 0 END)::float8 / NULLIF(COUNT(r.id), 0)) ASC NULLS FIRST
        LIMIT $2
        "#,
    )
    .bind(deck_id)
    .bind(limit)
    .fetch_all(&state.db)
    .await
    .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;

    // Cache note types to render each card's front without an N+1 explosion.
    let mut nt_cache: std::collections::HashMap<i64, crate::note_types::NoteType> =
        std::collections::HashMap::new();

    let mut cards: Vec<CardDifficultyRow> = Vec::new();
    for c in rows {
        let nt = if let Some(nt) = nt_cache.get(&c.note_type_id) {
            nt.clone()
        } else {
            let nt = crate::note_types::get_note_type(&state.db, c.note_type_id)
                .await
                .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;
            nt_cache.insert(c.note_type_id, nt.clone());
            nt
        };
        let fields: note_types::NoteFields = c.fields_json.0;
        let front = crate::note_types::render_card(&nt.templates, c.template_id, &fields)
            .map(|r| r.front)
            .unwrap_or_else(|| "(unknown)".to_string());
        let retention = if c.reviews > 0 {
            round2(c.good as f64 / c.reviews as f64)
        } else {
            0.0
        };
        let stuck = (c.reviews >= 5 && retention < 0.6) || c.lapses >= 3;
        cards.push(CardDifficultyRow {
            card_id: c.card_id,
            front,
            again_count: c.again_count,
            lapses: c.lapses,
            reviews: c.reviews,
            retention,
            stuck,
        });
    }

    Ok(Json(CardDifficultyReport {
        deck_id,
        cards,
    }))
}
