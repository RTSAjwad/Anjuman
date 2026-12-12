// Study flow.
//
// The study flow is single-card and stateless, mirroring Anki's scheduler:
//
//   GET /decks/:id/study  — start; returns the first due card plus counts.
//   POST /decks/:id/study — advance; submits a rating, then returns the next
//                           due card plus counts (and the reviewed card's new
//                           state).
//
// The client loops the POST endpoint until `next_card` is null (nothing is
// currently due), rather than holding a pre-fetched queue. This keeps the
// server from guessing what the client has already seen and naturally handles
// "Again" re-queueing (a card lapsed on a short step reappears once its
// `due_at` is reached).
//
// "Due now" is the single source of truth shared with GET /decks/counts and
// the student branch of GET /decks: not suspended, not buried, and in one of
// the studyable states at the current time. Daily limits (new_per_day /
// review_per_day) are enforced here and reflect into the returned counts.

use std::collections::HashMap;

use axum::{
    Json,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
};

use chrono::{DateTime, Duration, Utc};
use chrono_tz::Tz;
use serde::Deserialize;
use std::str::FromStr;

use anjuman_contracts::study::{CardFrame, StudyAdvance, StudyAdvanceBody, StudyCard, StudyCounts};

use crate::{
    auth::AuthUser,
    db_types::DbCardState,
    handlers::{decks, reviews::hard_step_delay},
    note_types,
    state::AppState,
};

// ---------------------------------------------------------------------------
// Row structs
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Shared scheduling helpers
// ---------------------------------------------------------------------------

/// A card row for study, carrying the fields needed to render and schedule.
#[derive(sqlx::FromRow)]
struct CardRow {
    id: i64,
    note_id: i64,
    template_id: i64,
    note_type_id: i64,
    fields_json: sqlx::types::Json<serde_json::Value>,
    state: DbCardState,
    due_at: Option<DateTime<Utc>>,
    stability: f64,
    difficulty: f64,
    reps: i64,
    lapses: i64,
    leech_at: Option<DateTime<Utc>>,
    flag: i64,
    suspended: bool,
    buried_at: Option<DateTime<Utc>>,
    bury_reason: Option<String>,
    step_index: i64,
}

/// Compute the start of the current "study day" as a `DateTime<Utc>`.
///
/// The boundary is `day_start_hour` expressed in the *user's* timezone
/// (US-3.1): we convert `now` into the user's local time, snap to the most
/// recent `day_start_hour` wall-clock boundary, and convert back to UTC.
///
/// Preserves the original `% 86400` day-boundary semantics: if the local time
/// is at/after `hour`, the boundary is today at `hour`; otherwise it wrapped,
/// and the boundary is yesterday at `hour`.
fn day_start_local(now: DateTime<Utc>, day_start_hour: i64, tz: Tz) -> DateTime<Utc> {
    let local = now.with_timezone(&tz);
    let local_date = local.date_naive();
    let candidate = local_date.and_hms_opt(day_start_hour as u32, 0, 0).unwrap();
    let boundary = if local.time() >= candidate.time() {
        candidate
    } else {
        candidate - Duration::days(1)
    };
    // Convert the local wall-clock boundary back to a UTC instant. `earliest()`
    // resolves DST gaps/overlaps (a day-start hour may coincide with a DST
    // transition) by picking the earliest valid offset — stable and predictable.
    boundary
        .and_local_timezone(tz)
        .earliest()
        .map(|d| d.with_timezone(&Utc))
        .unwrap_or(now)
}

/// Resolve the student's start-of-day hour and timezone (Anki's "Next day
/// starts at", default 4 AM in `UTC`). Falls back to defaults when no
/// preference row exists, and to `UTC` when the stored zone is unparseable.
async fn day_start_hour_and_tz(db: &sqlx::PgPool, student_id: i64) -> (i64, Tz) {
    let row = sqlx::query!(
        "SELECT day_start_hour, timezone FROM user_preferences WHERE user_id = $1",
        student_id
    )
    .fetch_optional(db)
    .await
    .ok()
    .flatten();

    let hour = row.as_ref().map(|r| r.day_start_hour).unwrap_or(4);
    let tz = row
        .as_ref()
        .and_then(|r| Tz::from_str(&r.timezone).ok())
        .unwrap_or(Tz::UTC);
    (hour, tz)
}

/// Start of the current study day for a student, resolved in the student's
/// timezone and returned as a `DateTime<Utc>` (US-3.1).
async fn start_of_day(db: &sqlx::PgPool, student_id: i64) -> DateTime<Utc> {
    let (hour, tz) = day_start_hour_and_tz(db, student_id).await;
    day_start_local(Utc::now(), hour, tz)
}

/// Resolve the student's learn-ahead limit (in seconds).
///
/// This is a per-user option (Anki's "Learn ahead limit", default 20 minutes).
/// Falls back to 1200 when no preference row exists.
async fn learn_ahead_seconds(db: &sqlx::PgPool, student_id: i64) -> i64 {
    sqlx::query_scalar!(
        "SELECT learn_ahead_seconds FROM user_preferences WHERE user_id = $1",
        student_id
    )
    .fetch_optional(db)
    .await
    .ok()
    .flatten()
    .unwrap_or(1200)
}

/// Create `student_card_states` rows for any card in `deck_id`'s subtree the
/// student has not seen yet (so `new` cards are studyable on first fetch).
async fn ensure_card_states_for_deck(
    db: &sqlx::PgPool,
    student_id: i64,
    deck_id: i64,
) -> Result<(), StatusCode> {
    sqlx::query!(
        r#"
        INSERT INTO student_card_states
            (student_id, card_id, state, stability, difficulty, reps, lapses)
        SELECT $1, c.id, 'new', 0.0, 0.0, 0, 0
        FROM cards c
        WHERE c.deck_id IN (
            WITH RECURSIVE subtree(id) AS (
                SELECT $2::bigint
                UNION ALL
                SELECT d.id FROM decks d JOIN subtree s ON d.parent_id = s.id
            )
            SELECT id FROM subtree
        )
        ON CONFLICT (student_id, card_id) DO NOTHING
        "#,
        student_id,
        deck_id
    )
    .execute(db)
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    Ok(())
}

/// The effective deck options (limits) for a deck.
async fn options_for(
    db: &sqlx::PgPool,
    deck_id: i64,
) -> Result<crate::deck_options::DeckOptions, StatusCode> {
    crate::deck_options::options_for_deck(db, deck_id)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

/// Anki's `Intersperser` draw decision, reduced to a predicate.
///
/// Mirrors `rslib/src/scheduler/queue/builder/intersperser.rs`: given two queues
/// `a` (reviews) and `b` (the interleaved class — interday learning, or new),
/// with current lengths and how many of each have already been drawn, decide
/// whether the next card should come from `b`.
///
/// ```text
/// ratio = (a_len + 1) / (b_len + 1)
/// draw from b iff (b_seen + 1) * ratio < (a_seen + 1)
/// ```
fn intersperse_draw_b(a_len: i64, b_len: i64, a_seen: i64, b_seen: i64) -> bool {
    let ratio = (a_len + 1) as f32 / (b_len + 1) as f32;
    (b_seen + 1) as f32 * ratio < (a_seen + 1) as f32
}

/// How many new / review / interday-learning cards the student has already seen
/// today, derived from the `reviews` table (and its `state_before` + `interday`
/// columns). Interday learning shares the review *limit* (Anki's `LimitKind::Review`),
/// so `review_seen` counts only `state_before = 'review'`; callers add
/// `interday_seen` when checking the review budget.
struct SeenToday {
    new_seen: i64,
    review_seen: i64,
    interday_seen: i64,
}

/// Today's already-reviewed counts, bucketed by the card's own deck within a
/// deck subtree. Used for per-subdeck daily-limit caps (US-2.7).
///
/// Returns one row per deck in `deck_id`'s subtree that has seen activity,
/// as `(deck_id, new_seen, review_seen, interday_seen)`.
struct SubdeckSeen {
    deck_id: i64,
    new_seen: i64,
    review_seen: i64,
    interday_seen: i64,
}

async fn subdeck_seen_today(
    db: &sqlx::PgPool,
    student_id: i64,
    deck_id: i64,
) -> Result<Vec<SubdeckSeen>, StatusCode> {
    let day_start = start_of_day(db, student_id).await;
    let rows = sqlx::query!(
        r#"
        WITH RECURSIVE subtree(id) AS (
            SELECT $1::bigint
            UNION ALL
            SELECT d.id FROM decks d JOIN subtree s ON d.parent_id = s.id
        )
        SELECT c.deck_id,
               COALESCE(SUM(CASE WHEN r.state_before = 'new' THEN 1 ELSE 0 END), 0) as "new_seen!: i64",
               COALESCE(SUM(CASE WHEN r.state_before = 'review' THEN 1 ELSE 0 END), 0) as "review_seen!: i64",
               COALESCE(SUM(CASE WHEN r.state_before IN ('learning', 'relearning') AND r.interday THEN 1 ELSE 0 END), 0) as "interday_seen!: i64"
        FROM reviews r
        JOIN cards c ON c.id = r.card_id
        WHERE r.student_id = $2 AND r.reviewed_at >= $3
          AND c.deck_id IN (SELECT id FROM subtree)
        GROUP BY c.deck_id
        "#,
        deck_id,
        student_id,
        day_start
    )
    .fetch_all(db)
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    Ok(rows
        .into_iter()
        .map(|r| SubdeckSeen {
            deck_id: r.deck_id,
            new_seen: r.new_seen,
            review_seen: r.review_seen,
            interday_seen: r.interday_seen,
        })
        .collect())
}

/// Per-subdeck remaining daily budget for every deck in `deck_id`'s subtree,
/// plus the subtree-wide "seen today" aggregate.
///
/// `budgets` maps `deck_id -> (new_remaining, review_remaining)`, each = that
/// deck's effective limit − what has been studied *in that deck* today (floored
/// at 0). `seen` sums those per-deck counts across the subtree and feeds the
/// interleaver, so the session is scoped to the deck being studied — not the
/// whole collection (Anki's limits are per deck).
struct SubdeckBudgets {
    budgets: std::collections::HashMap<i64, (i64, i64)>,
    seen: SeenToday,
}

async fn subdeck_remaining_budgets(
    db: &sqlx::PgPool,
    student_id: i64,
    deck_id: i64,
    today: chrono::NaiveDate,
) -> Result<SubdeckBudgets, StatusCode> {
    // Discover the subtree deck ids.
    let ids: Vec<i64> = sqlx::query!(
        r#"
        WITH RECURSIVE subtree(id) AS (
            SELECT $1::bigint
            UNION ALL
            SELECT d.id FROM decks d JOIN subtree s ON d.parent_id = s.id
        )
        SELECT id as "id!: i64" FROM subtree ORDER BY id
        "#,
        deck_id
    )
    .fetch_all(db)
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
    .into_iter()
    .map(|r| r.id)
    .collect();

    let seen_rows = subdeck_seen_today(db, student_id, deck_id).await?;

    let mut budgets = std::collections::HashMap::with_capacity(ids.len());
    for id in &ids {
        let (new_limit, review_limit) =
            crate::deck_options::effective_daily_limits(db, *id, today)
                .await
                .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
        let s = seen_rows.iter().find(|s| s.deck_id == *id);
        let new_seen = s.map(|s| s.new_seen).unwrap_or(0);
        // Interday learning shares the review limit (Anki's `LimitKind::Review`).
        let review_seen = s.map(|s| s.review_seen + s.interday_seen).unwrap_or(0);
        budgets.insert(*id, ((new_limit - new_seen).max(0), (review_limit - review_seen).max(0)));
    }

    // Aggregate the per-deck rows (decks with no study today contribute 0).
    let mut seen = SeenToday {
        new_seen: 0,
        review_seen: 0,
        interday_seen: 0,
    };
    for s in &seen_rows {
        seen.new_seen += s.new_seen;
        seen.review_seen += s.review_seen;
        seen.interday_seen += s.interday_seen;
    }

    Ok(SubdeckBudgets { budgets, seen })
}

/// Limit-aware, due-now per-state counts for a student's deck subtree.
///
/// This is the single source of truth shared by the study flow and
/// GET /decks/counts (and the student branch of GET /decks). The physical
/// due-now counts are computed, then `new` and `review` are clamped to the
/// remaining daily budget.
pub async fn deck_counts_for_student(
    db: &sqlx::PgPool,
    student_id: i64,
    deck_id: i64,
) -> Result<StudyCounts, StatusCode> {
    let learn_ahead = learn_ahead_seconds(db, student_id).await;
    let day_start = start_of_day(db, student_id).await;
    let now = Utc::now();
    let learn_ahead_deadline = now + Duration::seconds(learn_ahead);

    // Per-deck remaining budgets across the subtree — each deck's own effective
    // limit minus what was studied *in that deck* today. This is the single cap;
    // there is no separate collection-wide budget (Anki limits are per deck, so
    // exhausting one deck's new cards must not zero another's).
    let budgets = subdeck_remaining_budgets(db, student_id, deck_id, day_start.date_naive())
        .await?
        .budgets;

    // Per-subdeck physical due-now counts, grouped by the card's own deck, so
    // each subdeck's own remaining budget can cap its contribution.
    //
    // A card with *no* `student_card_states` row is treated as a NEW card
    // (never studied), mirroring `browse_cards` (`scs.state IS NULL OR 'new'`).
    // This is why the seed inserts cards without state rows yet the deck list
    // must still show them as new — the state is derived from absence, not lazily
    // materialised first.
    let rows = sqlx::query!(
        r#"
        WITH RECURSIVE subtree(id) AS (
            SELECT $1::bigint
            UNION ALL
            SELECT d.id FROM decks d JOIN subtree s ON d.parent_id = s.id
        )
        SELECT c.deck_id as "deck_id!: i64",
            COALESCE(SUM(CASE WHEN (scs.state = 'new' OR scs.card_id IS NULL) AND (scs.suspended IS NULL OR scs.suspended = FALSE) AND (scs.buried_at IS NULL OR scs.buried_at < $2) THEN 1 ELSE 0 END), 0) as "new_total!: i64",
            COALESCE(SUM(CASE WHEN scs.state = 'learning' AND scs.due_at <= $3 AND (scs.suspended IS NULL OR scs.suspended = FALSE) AND (scs.buried_at IS NULL OR scs.buried_at < $2) THEN 1 ELSE 0 END), 0) as "learning_total!: i64",
            COALESCE(SUM(CASE WHEN scs.state = 'review' AND scs.due_at <= $4 AND (scs.suspended IS NULL OR scs.suspended = FALSE) AND (scs.buried_at IS NULL OR scs.buried_at < $2) THEN 1 ELSE 0 END), 0) as "review_total!: i64",
            COALESCE(SUM(CASE WHEN scs.state = 'relearning' AND scs.due_at <= $3 AND (scs.suspended IS NULL OR scs.suspended = FALSE) AND (scs.buried_at IS NULL OR scs.buried_at < $2) THEN 1 ELSE 0 END), 0) as "relearning_total!: i64"
        FROM cards c
        LEFT JOIN student_card_states scs
            ON scs.card_id = c.id AND scs.student_id = $5
        WHERE c.deck_id IN (SELECT id FROM subtree)
        GROUP BY c.deck_id
        "#,
        deck_id,
        day_start,
        learn_ahead_deadline,
        now,
        student_id
    )
    .fetch_all(db)
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    let mut new_total = 0i64;
    let mut learning_total = 0i64;
    let mut review_total = 0i64;
    let mut relearning_total = 0i64;

    for r in rows {
        let (new_cap, review_cap) = budgets.get(&r.deck_id).copied().unwrap_or((0, 0));
        new_total += r.new_total.min(new_cap);
        learning_total += r.learning_total;
        review_total += r.review_total.min(review_cap);
        relearning_total += r.relearning_total;
    }

    Ok(StudyCounts {
        new_count: new_total,
        learning_count: learning_total,
        review_count: review_total,
        relearning_count: relearning_total,
    })
}

/// The physical due-now bucket lengths for a deck subtree, classified the same
/// way `next_due_card`'s ordering does: intraday learning (step < 1 day),
/// interday learning (step >= 1 day), review, and new. Used to drive the
/// `Intersperser` interleave ratio. These are *physical* counts (pre limit-clamp);
/// the actual `LIMIT 1` query still enforces budgets, so this is a faithful
/// approximation when limits are not binding and close otherwise.
struct ClassCounts {
    interday: i64,
    review: i64,
    new: i64,
}

async fn due_now_class_counts(
    db: &sqlx::PgPool,
    student_id: i64,
    deck_id: i64,
    now: DateTime<Utc>,
    day_start: DateTime<Utc>,
) -> Result<ClassCounts, StatusCode> {
    let row = sqlx::query!(
        r#"
        WITH RECURSIVE subtree(id) AS (
            SELECT $1::bigint
            UNION ALL
            SELECT d.id FROM decks d JOIN subtree s ON d.parent_id = s.id
        )
        SELECT
            COALESCE(SUM(CASE WHEN scs.state IN ('learning','relearning') AND COALESCE(dos.seconds,0) >= 86400 THEN 1 ELSE 0 END), 0) as "interday!: i64",
            COALESCE(SUM(CASE WHEN scs.state = 'review' THEN 1 ELSE 0 END), 0) as "review!: i64",
            COALESCE(SUM(CASE WHEN scs.state = 'new' OR scs.card_id IS NULL THEN 1 ELSE 0 END), 0) as "new!: i64"
        FROM cards c
        JOIN decks cd ON cd.id = c.deck_id
        LEFT JOIN student_card_states scs ON scs.card_id = c.id AND scs.student_id = $2
        LEFT JOIN deck_option_steps dos
            ON dos.options_id = COALESCE(cd.options_id, 0)
           AND dos.kind = (CASE scs.state WHEN 'relearning' THEN 'relearning' ELSE 'learning' END)::step_kind
           AND dos.step_index = scs.step_index
        WHERE c.deck_id IN (SELECT id FROM subtree)
          AND (scs.suspended IS NULL OR scs.suspended = FALSE)
          AND (scs.buried_at IS NULL OR scs.buried_at < $3)
          AND (
                (scs.state IN ('learning', 'relearning') AND scs.due_at <= $4)
             OR (scs.state = 'review' AND scs.due_at <= $4)
             OR (scs.state = 'new' OR scs.card_id IS NULL)
          )
        "#,
        deck_id,
        student_id,
        day_start,
        now
    )
    .fetch_one(db)
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    Ok(ClassCounts {
        interday: row.interday,
        review: row.review,
        new: row.new,
    })
}

/// Select the single highest-priority due card for a student's deck, respecting
/// daily limits and the learner's learn-ahead limit. Returns None when
/// nothing is currently due (or budgeted out, or outside the learn-ahead
/// window).
///
/// Cards are ranked by Anki's gathering order, computed entirely in SQL via a
/// join to `deck_option_steps` (intraday learning → interday learning → review
/// → new).
async fn next_due_card(
    db: &sqlx::PgPool,
    student_id: i64,
    deck_id: i64,
) -> Result<Option<CardRow>, StatusCode> {
    let learn_ahead = learn_ahead_seconds(db, student_id).await;
    let day_start = start_of_day(db, student_id).await;
    let now = Utc::now();

    // Per-deck remaining budgets (US-2.6/2.7) plus the subtree-scoped "seen today"
    // aggregate for the interleaver. Each deck is gated by its *own* remaining
    // budget in the SQL below — there is no collection-wide budget, so exhausting
    // one deck's new cards does not block studying new cards in another.
    let subdeck =
        subdeck_remaining_budgets(db, student_id, deck_id, day_start.date_naive()).await?;
    let seen = subdeck.seen;
    let budgets = subdeck.budgets;
    let mut subdeck_ids: Vec<i64> = budgets.keys().copied().collect();
    subdeck_ids.sort_unstable();
    let subdeck_new_rem: Vec<i64> = subdeck_ids.iter().map(|id| budgets[id].0).collect();
    let subdeck_review_rem: Vec<i64> = subdeck_ids.iter().map(|id| budgets[id].1).collect();

    // The selected deck's new-card gather order (from its effective preset;
    // display order is always taken from the selected deck, not subdecks).
    let options = options_for(db, deck_id).await?;
    let gather = options.new_gather_order;
    // Deterministic per-student-day seed for the random orders (divergence from
    // Anki's per-session seed; see docs/support/deck-options.md).
    let seed = format!("{student_id}:{}", day_start.date_naive());

    // The ORDER BY ordering key for *new* cards. Review/learning cards are
    // unaffected here (their class sorts first, and due_at breaks ties).
    let new_order = match gather {
        anjuman_contracts::deck_options::NewGatherOrder::Deck => {
            "cd.title ASC, c.position ASC".to_string()
        }
        anjuman_contracts::deck_options::NewGatherOrder::DeckThenRandomNotes => {
            format!("cd.title ASC, md5('{seed}:' || c.note_id::text) ASC")
        }
        anjuman_contracts::deck_options::NewGatherOrder::Ascending => {
            "c.position ASC".to_string()
        }
        anjuman_contracts::deck_options::NewGatherOrder::Descending => {
            "c.position DESC".to_string()
        }
        anjuman_contracts::deck_options::NewGatherOrder::RandomNotes => {
            format!("md5('{seed}:' || c.note_id::text) ASC")
        }
        anjuman_contracts::deck_options::NewGatherOrder::RandomCards => {
            format!("md5('{seed}:' || c.id::text) ASC")
        }
    };

    // The new-card *sort* order (US-2.9), applied after gathering. This is the
    // final display order of the gathered new cards.
    let sort = options.new_sort_order;
    let new_sort = match sort {
        anjuman_contracts::deck_options::NewSortOrder::Gathered => String::new(),
        anjuman_contracts::deck_options::NewSortOrder::CardTypeThenGathered => {
            "tpl.ord ASC, c.position ASC".to_string()
        }
        anjuman_contracts::deck_options::NewSortOrder::CardTypeThenRandom => {
            format!("tpl.ord ASC, md5('{seed}:' || c.id::text) ASC")
        }
        anjuman_contracts::deck_options::NewSortOrder::RandomNoteThenCardType => {
            format!("md5('{seed}:' || c.note_id::text) ASC, tpl.ord ASC")
        }
        anjuman_contracts::deck_options::NewSortOrder::Random => {
            format!("md5('{seed}:' || c.id::text) ASC")
        }
    };
    let sort_comma = if new_sort.is_empty() { "" } else { ", " };

    // Review-card sort order (US-2.12), scoped to review cards only. Each
    // variant maps to an ordering key inside a `CASE WHEN state = 'review'`
    // guard so learning/new cards (sorted by their own keys) are unaffected.
    //
    // Mapping (see docs/support/deck-options.md):
    //   due date        -> scs.due_at
    //   deck            -> cd.title
    //   interval        -> scs.stability
    //   easy/difficult  -> scs.difficulty (FSRS difficulty; SM-2 "ease" has no
    //                      FSRS analogue — documented divergence)
    //   order added     -> c.id (creation-order proxy; monotonic identity)
    //   random          -> md5(per-student-day seed || card id)
    //   retrievability  -> (stability + overdue) / stability ASC/DESC
    //   overdueness     -> overdue / stability DESC (most overdue first)
    //
    // Retrievability and overdueness order by the overdue ratio rather than the
    // raw `current_retrievability` probability: the probability is strictly
    // monotonic decreasing in `days_since_review / stability`, and
    // `days_since_review = stability + overdue`, so ordering by the ratio is
    // exactly equivalent (documented in docs/support/deck-options.md).
    let review_sort_option = options.review_sort_order;

    // Days-overdue per card, as a seconds-derived float (bound `now` = $4).
    // Used by both retrievability and overdueness: they differ only by a +1
    // shift of `days_since_last_review = stability + days_overdue`, and
    // current_retrievability is strictly monotonic decreasing in
    // `days_since_last_review / stability`, so ordering by the ratio is exactly
    // equivalent to ordering by the raw probability (documented in
    // docs/support/deck-options.md).
    let overdue = "(EXTRACT(EPOCH FROM ($4 - scs.due_at)) / 86400.0)";

    let review_sort = match review_sort_option {
        anjuman_contracts::deck_options::ReviewSortOrder::DueThenRandom => format!(
            "CASE WHEN scs.state = 'review' THEN scs.due_at END ASC NULLS LAST, CASE WHEN scs.state = 'review' THEN md5('{seed}:' || c.id::text) END ASC"
        ),
        anjuman_contracts::deck_options::ReviewSortOrder::DueThenDeck => {
            "CASE WHEN scs.state = 'review' THEN scs.due_at END ASC NULLS LAST, CASE WHEN scs.state = 'review' THEN cd.title END ASC".to_string()
        }
        anjuman_contracts::deck_options::ReviewSortOrder::DeckThenDue => {
            "CASE WHEN scs.state = 'review' THEN cd.title END ASC, CASE WHEN scs.state = 'review' THEN scs.due_at END ASC NULLS LAST".to_string()
        }
        anjuman_contracts::deck_options::ReviewSortOrder::AscendingInterval => {
            "CASE WHEN scs.state = 'review' THEN scs.stability END ASC".to_string()
        }
        anjuman_contracts::deck_options::ReviewSortOrder::DescendingInterval => {
            "CASE WHEN scs.state = 'review' THEN scs.stability END DESC".to_string()
        }
        anjuman_contracts::deck_options::ReviewSortOrder::EasyFirst => {
            "CASE WHEN scs.state = 'review' THEN scs.difficulty END ASC".to_string()
        }
        anjuman_contracts::deck_options::ReviewSortOrder::DifficultFirst => {
            "CASE WHEN scs.state = 'review' THEN scs.difficulty END DESC".to_string()
        }
        anjuman_contracts::deck_options::ReviewSortOrder::AscendingRetrievability => {
            format!("CASE WHEN scs.state = 'review' THEN (scs.stability + {overdue}) / scs.stability END ASC")
        }
        anjuman_contracts::deck_options::ReviewSortOrder::DescendingRetrievability => {
            format!("CASE WHEN scs.state = 'review' THEN (scs.stability + {overdue}) / scs.stability END DESC")
        }
        anjuman_contracts::deck_options::ReviewSortOrder::RelativeOverdueness => {
            format!("CASE WHEN scs.state = 'review' THEN {overdue} / scs.stability END DESC")
        }
        anjuman_contracts::deck_options::ReviewSortOrder::Random => {
            format!("CASE WHEN scs.state = 'review' THEN md5('{seed}:' || c.id::text) END ASC")
        }
        anjuman_contracts::deck_options::ReviewSortOrder::OrderAdded => {
            "CASE WHEN scs.state = 'review' THEN c.id END ASC".to_string()
        }
        anjuman_contracts::deck_options::ReviewSortOrder::LatestAddedFirst => {
            "CASE WHEN scs.state = 'review' THEN c.id END DESC".to_string()
        }
    };

    // Class ordering (US-2.10 + US-2.11). Intraday learning is always first
    // (rank 0). The relative order of {interday learning, review, new} follows
    // the two `before`/`after`/`mix` options — resolved here in Rust into a
    // fixed `CASE` ranking. `mix` uses Anki's `Intersperser` (see
    // `intersperse_draw_b`) to pick which class to serve next.
    let counts = due_now_class_counts(db, student_id, deck_id, now, day_start).await?;

    // The number of main-queue cards already served today, split for the ratio:
    // interday-learning and review are separate Anki counts (even though they
    // share the review *limit*).
    let main_seen = seen.review_seen + seen.interday_seen;

    let new_review_order_opt = options.new_review_order;
    let interday_order_opt = options.interday_order;

    // Decide which main-queue class (interday, review, or new) is served next.
    // `mix` uses Anki's `Intersperser` ratio; `before`/`after` are fixed blocks.
    // Intraday learning is handled separately (always rank 0, served first).
    #[derive(Clone, Copy, PartialEq)]
    enum NextClass {
        Interday,
        Review,
        New,
    }

    let next: NextClass = match new_review_order_opt {
        anjuman_contracts::deck_options::NewReviewOrder::Before => NextClass::New,
        anjuman_contracts::deck_options::NewReviewOrder::After => {
            match interday_order_opt {
                anjuman_contracts::deck_options::InterdayOrder::Before => NextClass::Interday,
                anjuman_contracts::deck_options::InterdayOrder::After => NextClass::Review,
                anjuman_contracts::deck_options::InterdayOrder::Mix => {
                    if intersperse_draw_b(
                        counts.review,
                        counts.interday,
                        seen.review_seen,
                        seen.interday_seen,
                    ) {
                        NextClass::Interday
                    } else {
                        NextClass::Review
                    }
                }
            }
        }
        anjuman_contracts::deck_options::NewReviewOrder::Mix => {
            // new vs the merged main queue (review + interday).
            if intersperse_draw_b(
                counts.review + counts.interday,
                counts.new,
                main_seen,
                seen.new_seen,
            ) {
                NextClass::New
            } else {
                match interday_order_opt {
                    anjuman_contracts::deck_options::InterdayOrder::Before => {
                        NextClass::Interday
                    }
                    anjuman_contracts::deck_options::InterdayOrder::After => NextClass::Review,
                    anjuman_contracts::deck_options::InterdayOrder::Mix => {
                        if intersperse_draw_b(
                            counts.review,
                            counts.interday,
                            seen.review_seen,
                            seen.interday_seen,
                        ) {
                            NextClass::Interday
                        } else {
                            NextClass::Review
                        }
                    }
                }
            }
        }
    };

    // Map the chosen class to a rank (1 = first among the main queue). Intraday
    // learning is rank 0 and always served before the main queue.
    let rank_interday = if next == NextClass::Interday { 1 } else { 2 };
    let rank_review = if next == NextClass::Review {
        1
    } else if next == NextClass::Interday {
        2
    } else {
        3
    };
    let rank_new = if next == NextClass::New { 1 } else { 3 };

    let class_case = format!(
        "CASE \
            WHEN scs.state IN ('learning','relearning') AND COALESCE(dos.seconds,0) >= 86400 THEN {rank_interday} \
            WHEN scs.state IN ('learning','relearning') THEN 0 \
            WHEN scs.state = 'review' THEN {rank_review} \
            ELSE {rank_new} END"
    );

    let sql = format!(
        r#"
        SELECT c.id, c.note_id, c.template_id, n.note_type_id, n.fields_json,
               COALESCE(scs.state, 'new') as state, scs.due_at, COALESCE(scs.stability, 0.0) as stability, COALESCE(scs.difficulty, 0.0) as difficulty, COALESCE(scs.reps, 0) as reps, COALESCE(scs.lapses, 0) as lapses,
               scs.leech_at, COALESCE(scs.flag, 0) as flag, COALESCE(scs.suspended, FALSE) as suspended, scs.buried_at, scs.bury_reason, COALESCE(scs.step_index, 0) as step_index
        FROM cards c
        JOIN notes n ON n.id = c.note_id
        JOIN decks cd ON cd.id = c.deck_id
        LEFT JOIN student_card_states scs
            ON scs.card_id = c.id AND scs.student_id = $1
        LEFT JOIN deck_option_steps dos
            ON dos.options_id = COALESCE(cd.options_id, 0)
           AND dos.kind = (CASE scs.state WHEN 'relearning' THEN 'relearning' ELSE 'learning' END)::step_kind
           AND dos.step_index = scs.step_index
        JOIN note_type_templates tpl ON tpl.id = c.template_id
        JOIN UNNEST($5::bigint[], $6::bigint[], $7::bigint[]) AS budget(deck_id, new_rem, review_rem)
            ON budget.deck_id = c.deck_id
        WHERE c.deck_id IN (
            WITH RECURSIVE subtree(id) AS (
                SELECT $2::bigint
                UNION ALL
                SELECT d.id FROM decks d JOIN subtree s ON d.parent_id = s.id
            )
            SELECT id FROM subtree
        )
          AND (scs.suspended IS NULL OR scs.suspended = FALSE)
          AND (scs.buried_at IS NULL OR scs.buried_at < $3)
          AND (
                (scs.state IN ('learning', 'relearning') AND scs.due_at <= $4)
             OR (scs.state = 'review' AND scs.due_at <= $4 AND budget.review_rem > 0)
             OR ((scs.state = 'new' OR scs.card_id IS NULL) AND budget.new_rem > 0)
          )
        ORDER BY
            {class_case},
            CASE WHEN scs.state IN ('learning', 'relearning') THEN scs.due_at END ASC NULLS LAST,
            {review_sort},
            CASE WHEN scs.state = 'new' THEN 0 ELSE 1 END,
            {new_order}{sort_comma}{new_sort},
            c.id ASC
        LIMIT 1
        "#
    );

    let row = sqlx::query_as::<_, CardRow>(&sql)
        .bind(student_id)
        .bind(deck_id)
        .bind(day_start)
        .bind(now)
        .bind(&subdeck_ids)
        .bind(&subdeck_new_rem)
        .bind(&subdeck_review_rem)
        .fetch_optional(db)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    if row.is_some() {
        return Ok(row);
    }

    // Learn-ahead fallback: no card is actually due, but a learning/relearning
    // card is due within the learn-ahead window. Show the soonest one.
    let learn_ahead_deadline = now + Duration::seconds(learn_ahead);
    let ahead = sqlx::query_as!(
        CardRow,
        r#"
        SELECT c.id, c.note_id, c.template_id, n.note_type_id, n.fields_json,
               scs.state as "state!: DbCardState", scs.due_at, scs.stability as "stability: f64",
               scs.difficulty as "difficulty: f64", scs.reps, scs.lapses,
               scs.leech_at,
               scs.flag as "flag: i64", scs.suspended as "suspended: bool",
               scs.buried_at, scs.bury_reason, scs.step_index as "step_index: i64"
        FROM cards c
        JOIN notes n ON n.id = c.note_id
        JOIN student_card_states scs
            ON scs.card_id = c.id AND scs.student_id = $1
        WHERE c.deck_id IN (
            WITH RECURSIVE subtree(id) AS (
                SELECT $2::bigint
                UNION ALL
                SELECT d.id FROM decks d JOIN subtree s ON d.parent_id = s.id
            )
            SELECT id FROM subtree
        )
          AND scs.suspended = FALSE
          AND (scs.buried_at IS NULL OR scs.buried_at < $3)
          AND scs.state IN ('learning', 'relearning')
          AND scs.due_at > $4
          AND scs.due_at <= $5
        ORDER BY scs.due_at ASC
        LIMIT 1
        "#,
        student_id,
        deck_id,
        day_start,
        now,
        learn_ahead_deadline
    )
    .fetch_optional(db)
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    Ok(ahead)
}

#[cfg(test)]
mod tests {
    use super::intersperse_draw_b;

    /// Reconstruct Anki's `Intersperser` stream as a `Vec<bool>`
    /// (`true` = draw from queue `b`) and compare against Anki's documented
    /// test vectors (`rslib/src/scheduler/queue/builder/intersperser.rs`).
    fn intersperse_b_draws(a_len: i64, b_len: i64) -> Vec<bool> {
        let mut a_seen = 0i64;
        let mut b_seen = 0i64;
        let mut draws = Vec::new();
        while a_seen < a_len || b_seen < b_len {
            let draw_b = if b_seen >= b_len {
                false
            } else if a_seen >= a_len {
                true
            } else {
                intersperse_draw_b(a_len, b_len, a_seen, b_seen)
            };
            if draw_b {
                b_seen += 1;
            } else {
                a_seen += 1;
            }
            draws.push(draw_b);
        }
        draws
    }

    #[test]
    fn intersperser_matches_anki_equal_lengths() {
        // a=[1,2,3], b=[11,22,33] => 1,11,2,22,3,33  (a,b,a,b,a,b)
        assert_eq!(
            intersperse_b_draws(3, 3),
            vec![false, true, false, true, false, true]
        );
    }

    #[test]
    fn intersperser_matches_anki_fewer_b() {
        // a=[1,2,3], b=[11,22] => 1,11,2,22,3  (a,b,a,b,a)
        assert_eq!(
            intersperse_b_draws(3, 2),
            vec![false, true, false, true, false]
        );
    }

    #[test]
    fn intersperser_matches_anki_longer_b() {
        // a=[1,2,3], b=[11..66] => 11,1,22,33,2,44,55,3,66
        // draws: b,a,b,b,a,b,b,a,b
        assert_eq!(
            intersperse_b_draws(3, 6),
            vec![true, false, true, true, false, true, true, false, true]
        );
    }

    #[test]
    fn intersperser_matches_anki_very_long_b() {
        // a=[1,2,3], b=[11..88] => 11,22,1,33,44,2,55,66,3,77,88
        // draws: b,b,a,b,b,a,b,b,a,b,b
        assert_eq!(
            intersperse_b_draws(3, 8),
            vec![true, true, false, true, true, false, true, true, false, true, true]
        );
    }

    #[test]
    fn intersperser_empty_b() {
        // a=[1,2,3], b=[] => 1,2,3
        assert_eq!(intersperse_b_draws(3, 0), vec![false, false, false]);
    }

    // --- US-3.1 timezone-aware day start ---

    use super::day_start_local;
    use chrono::{DateTime, Datelike, TimeZone, Timelike, Utc};
    use chrono_tz::Tz;

    fn utc(y: i32, mo: u32, d: u32, h: u32, mi: u32, s: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(y, mo, d, h, mi, s).unwrap()
    }

    /// The authoritative conversion: what a local wall-clock boundary
    /// (`day:hh:00`) *should* resolve to as a UTC instant in `tz`.
    fn expected_boundary(tz: Tz, d: chrono::NaiveDate, hour: u32) -> DateTime<Utc> {
        tz.with_ymd_and_hms(d.year(), d.month(), d.day(), hour, 0, 0)
            .unwrap()
            .with_timezone(&Utc)
    }

    /// In UTC with `day_start_hour = 4`, a time at 08:00 resolves to 04:00 the
    /// same day; a time at 02:00 wraps to 04:00 the previous day.
    #[test]
    fn day_start_utc_matches_previous_behaviour() {
        assert_eq!(
            day_start_local(utc(2026, 9, 30, 8, 0, 0), 4, Tz::UTC),
            utc(2026, 9, 30, 4, 0, 0)
        );
        assert_eq!(
            day_start_local(utc(2026, 9, 30, 2, 0, 0), 4, Tz::UTC),
            utc(2026, 9, 29, 4, 0, 0)
        );
    }

    /// In a non-UTC zone, the boundary is the user's local wall-clock hour
    /// converted to UTC (verified against chrono-tz's own conversion).
    #[test]
    fn day_start_is_local_wall_clock_in_utc() {
        for tz in [Tz::Australia__Sydney, Tz::Europe__London, Tz::America__New_York] {
            // 08:00 local on 2026-09-30 → boundary is 04:00 local today.
            let now = tz
                .with_ymd_and_hms(2026, 9, 30, 8, 0, 0)
                .unwrap()
                .with_timezone(&Utc);
            let want = expected_boundary(tz, chrono::NaiveDate::from_ymd_opt(2026, 9, 30).unwrap(), 4);
            assert_eq!(day_start_local(now, 4, tz), want, "{tz}");

            // 02:00 local on 2026-09-30 → wraps to 04:00 local on the 29th.
            let now = tz
                .with_ymd_and_hms(2026, 9, 30, 2, 0, 0)
                .unwrap()
                .with_timezone(&Utc);
            let want = expected_boundary(tz, chrono::NaiveDate::from_ymd_opt(2026, 9, 29).unwrap(), 4);
            assert_eq!(day_start_local(now, 4, tz), want, "{tz} wrap");
        }
    }

    /// `day_start_hour = 0` (midnight boundary) still lands on the correct UTC
    /// instant for the user's local day, not shifted by 24h.
    #[test]
    fn day_start_midnight_in_local_zone() {
        for tz in [Tz::Europe__London, Tz::Australia__Sydney] {
            let now = tz
                .with_ymd_and_hms(2026, 9, 30, 1, 30, 0)
                .unwrap()
                .with_timezone(&Utc);
            let want = expected_boundary(tz, chrono::NaiveDate::from_ymd_opt(2026, 9, 30).unwrap(), 0);
            assert_eq!(day_start_local(now, 0, tz), want, "{tz}");
        }
    }

    /// A boundary exactly at the hour resolves to today (not wrapped), matching
    /// the `>=` semantics of the original logic.
    #[test]
    fn day_start_at_exact_hour_is_today() {
        assert_eq!(
            day_start_local(utc(2026, 9, 30, 4, 0, 0), 4, Tz::UTC),
            utc(2026, 9, 30, 4, 0, 0)
        );
    }

    /// DST date arithmetic is not hard-coded: the day before a DST "spring
    /// forward" (23h day) and "fall back" (25h day) still yields a correct,
    /// non-panicking boundary.
    #[test]
    fn day_start_handles_dst_transition_days() {
        // US DST 2026: spring forward 2026-03-08, fall back 2026-11-01.
        let ny = Tz::America__New_York;
        for (date, hour) in [
            (chrono::NaiveDate::from_ymd_opt(2026, 3, 8).unwrap(), 4),
            (chrono::NaiveDate::from_ymd_opt(2026, 11, 1).unwrap(), 4),
        ] {
            let noon = ny
                .with_ymd_and_hms(date.year(), date.month(), date.day(), 12, 0, 0)
                .unwrap()
                .with_timezone(&Utc);
            let got = day_start_local(noon, hour, ny);
            // Must be a valid instant and land on the expected local day at `hour`.
            let back = got.with_timezone(&ny);
            assert_eq!(back.date_naive(), date, "date mismatch for {date}");
            assert_eq!(back.hour(), hour as u32, "hour mismatch for {date}");
        }
    }
}

/// Render a single card row into a full `StudyCard`, including predicted
/// intervals (in seconds) for each possible rating.
async fn row_to_study_card(
    db: &sqlx::PgPool,
    school_id: i64,
    c: CardRow,
    options: &crate::deck_options::DeckOptions,
) -> Result<StudyCard, StatusCode> {
    let nt = note_types::get_note_type(db, c.note_type_id)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    let fields: serde_json::Map<String, serde_json::Value> = c
        .fields_json
        .0
        .as_object()
        .map(|m| m.clone())
        .unwrap_or_default();

    // Cloze ordinal (per-card) + note-type kind: cloze cards render the active
    // blank; standard cards ignore the ordinal.
    let cloze_ord: i64 = sqlx::query_scalar("SELECT cloze_ord FROM cards WHERE id = $1")
        .bind(c.id)
        .fetch_one(db)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let kind: String = sqlx::query_scalar("SELECT kind::text FROM note_types WHERE id = $1")
        .bind(c.note_type_id)
        .fetch_one(db)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    // Full deck path for {{Deck}}/{{Subdeck}}.
    let deck_name: String = sqlx::query_scalar(
        "WITH RECURSIVE chain AS ( \
             SELECT id, title, parent_id, 0 AS depth FROM decks \
             WHERE id = (SELECT deck_id FROM cards WHERE id = $1) \
             UNION ALL \
             SELECT d.id, d.title, d.parent_id, ch.depth + 1 \
             FROM decks d JOIN chain ch ON d.id = ch.parent_id \
         ) \
         SELECT COALESCE(string_agg(title, '::' ORDER BY depth DESC), '') FROM chain",
    )
    .bind(c.id)
    .fetch_one(db)
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    // Note tags for {{Tags}}.
    let tags: Vec<String> = sqlx::query_scalar(
        "SELECT t.name FROM note_tags nt JOIN tags t ON t.id = nt.tag_id \
         WHERE nt.note_id = $1 ORDER BY t.name",
    )
    .bind(c.note_id)
    .fetch_all(db)
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    let media = note_types::resolve_media_for_fields(db, school_id, &fields).await;
    let card_name = nt
        .templates
        .iter()
        .find(|t| t.id == c.template_id)
        .map(|t| t.name.clone())
        .unwrap_or_default();

    let ctx = note_types::RenderContext {
        tags,
        type_name: nt.name.clone(),
        deck_name,
        card_name,
        card_flag: note_types::flag_label(c.flag),
        cloze_ord: if kind == "cloze" {
            Some(cloze_ord.max(0) as usize)
        } else {
            None
        },
        media: Some(&media),
    };

    let rendered =
        note_types::render_card_with_context(&nt.templates, c.template_id, &fields, &ctx)
            .ok_or(StatusCode::INTERNAL_SERVER_ERROR)?;

    // Predicted intervals (in seconds) for each rating, mirroring the exact
    // scheduling rules in `apply_review` so the pre-submission hints are
    // truthful.
    let predicted_interval = predict_intervals(
        &PredictionInput {
            state: c.state,
            stability: c.stability,
            difficulty: c.difficulty,
            reps: c.reps,
            due_at: c.due_at,
            step_index: c.step_index,
        },
        options,
    );

    Ok(StudyCard {
        card_id: c.id,
        note_id: c.note_id,
        front: rendered.front,
        back: rendered.back,
        styling: nt.styling,
        state: c.state.as_str().to_string(),
        due_at: c.due_at,
        stability: c.stability,
        difficulty: c.difficulty,
        reps: c.reps,
        lapses: c.lapses,
        leech: c.leech_at.is_some(),
        flag: c.flag,
        suspended: c.suspended,
        buried_at: c.buried_at,
        bury_reason: c.bury_reason,
        step_index: c.step_index,
        predicted_interval,
    })
}

/// Compute the predicted next interval (in seconds) for each rating, using the
/// same step + FSRS graduation rules applied by `apply_review`. This makes the
/// frontend's interval hints consistent with the actual scheduling outcome.
///
/// Takes a compact `PredictionInput` (decoupled from the study-specific `CardRow`)
/// so the card browser can reuse it for its Grade dialog.
#[derive(Clone, Copy)]
pub(crate) struct PredictionInput {
    pub state: DbCardState,
    pub stability: f64,
    pub difficulty: f64,
    pub reps: i64,
    pub due_at: Option<DateTime<Utc>>,
    pub step_index: i64,
}

pub(crate) fn predict_intervals(
    input: &PredictionInput,
    options: &crate::deck_options::DeckOptions,
) -> Option<HashMap<String, i64>> {
    let c = input;
    let fsrs = fsrs::FSRS::default();
    let desired_retention = options.desired_retention as f32;
    let now = Utc::now();

    // FSRS memory-state intervals (in days) for graduation, converted to secs.
    let fsrs_intervals = {
        let previous = if c.reps > 0 {
            Some(fsrs::MemoryState {
                stability: c.stability as f32,
                difficulty: c.difficulty as f32,
            })
        } else {
            None
        };
        let elapsed = c
            .due_at
            .map(|due| (now - due).num_days().max(0) as u32)
            .unwrap_or(0);
        fsrs.next_states(previous, desired_retention, elapsed)
            .ok()
            .map(|next| {
                [
                    next.again.interval,
                    next.hard.interval,
                    next.good.interval,
                    next.easy.interval,
                ]
            })
    };

    let learning_steps = &options.learning_steps;
    let relearning_steps = &options.relearning_steps;
    let interval_secs = |days: f32| (days.max(1.0).round() as i64) * 86400;

    let mut map = HashMap::new();

    match c.state {
        DbCardState::New => {
            // Again: first learning step; Hard: average of first two steps;
            // Good: next step; Easy: graduate.
            map.insert(
                "1".to_string(),
                learning_steps.first().copied().unwrap_or(60),
            );
            map.insert(
                "2".to_string(),
                hard_step_delay(learning_steps, 0),
            );
            let good = if learning_steps.len() <= 1 {
                fsrs_intervals
                    .as_ref()
                    .map(|f| interval_secs(f[2]))
                    .unwrap_or(86400)
            } else {
                learning_steps.get(1).copied().unwrap_or(600)
            };
            map.insert("3".to_string(), good);
            let easy = fsrs_intervals
                .as_ref()
                .map(|f| interval_secs(f[3]))
                .unwrap_or(86400 * 4);
            map.insert("4".to_string(), easy);
        }
        DbCardState::Learning => {
            // Again: first step; Hard: repeats current step; Good: next step (or
            // graduate); Easy: graduate.
            map.insert(
                "1".to_string(),
                learning_steps.first().copied().unwrap_or(60),
            );
            map.insert("2".to_string(), hard_step_delay(learning_steps, c.step_index));
            let next_idx = (c.step_index as usize + 1).min(learning_steps.len());
            let good = if next_idx >= learning_steps.len() {
                fsrs_intervals
                    .as_ref()
                    .map(|f| interval_secs(f[2]))
                    .unwrap_or(86400)
            } else {
                learning_steps.get(next_idx).copied().unwrap_or(600)
            };
            map.insert("3".to_string(), good);
            let easy = fsrs_intervals
                .as_ref()
                .map(|f| interval_secs(f[3]))
                .unwrap_or(86400 * 4);
            map.insert("4".to_string(), easy);
        }
        DbCardState::Review => {
            // Again: first relearning step; Hard/Good/Easy: FSRS intervals.
            map.insert(
                "1".to_string(),
                relearning_steps.first().copied().unwrap_or(600),
            );
            if let Some(f) = &fsrs_intervals {
                map.insert("2".to_string(), interval_secs(f[1]));
                map.insert("3".to_string(), interval_secs(f[2]));
                map.insert("4".to_string(), interval_secs(f[3]));
            } else {
                map.insert("2".to_string(), 86400);
                map.insert("3".to_string(), 86400);
                map.insert("4".to_string(), 86400 * 4);
            }
        }
        DbCardState::Relearning => {
            // Again: first relearning step; Hard: repeats current step; Good: next
            // step (or graduate).
            map.insert(
                "1".to_string(),
                relearning_steps.first().copied().unwrap_or(600),
            );
            map.insert(
                "2".to_string(),
                hard_step_delay(relearning_steps, c.step_index),
            );
            let next_idx = (c.step_index as usize + 1).min(relearning_steps.len());
            let good = if next_idx >= relearning_steps.len() {
                fsrs_intervals
                    .as_ref()
                    .map(|f| interval_secs(f[2]))
                    .unwrap_or(86400)
            } else {
                relearning_steps.get(next_idx).copied().unwrap_or(600)
            };
            map.insert("3".to_string(), good);
            let easy = fsrs_intervals
                .as_ref()
                .map(|f| interval_secs(f[3]))
                .unwrap_or(86400 * 4);
            map.insert("4".to_string(), easy);
        }
    }

    Some(map)
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

/// `GET /decks/:id/study` — Start studying a deck; return the first due card.
pub async fn deck_study(
    AuthUser(claims): AuthUser,
    State(state): State<AppState>,
    Path(deck_id): Path<i64>,
) -> Result<Json<StudyAdvance>, (StatusCode, &'static str)> {
    deck_advance(&state.db, &claims, deck_id, None).await
}

/// `POST /decks/:id/study` — Submit a rating and advance to the next card.
pub async fn deck_study_advance(
    AuthUser(claims): AuthUser,
    State(state): State<AppState>,
    Path(deck_id): Path<i64>,
    Json(body): Json<StudyAdvanceBody>,
) -> Result<Json<StudyAdvance>, (StatusCode, &'static str)> {
    if !(1..=4).contains(&body.rating) {
        return Err((StatusCode::BAD_REQUEST, "Rating must be between 1 and 4"));
    }
    let _ = deck_id; // validated inside deck_advance; card ownership checked there too
    deck_advance(&state.db, &claims, deck_id, Some(body)).await
}

/// Shared implementation for GET (start) and POST (advance).
async fn deck_advance(
    db: &sqlx::PgPool,
    claims: &crate::auth::Claims,
    deck_id: i64,
    review: Option<StudyAdvanceBody>,
) -> Result<Json<StudyAdvance>, (StatusCode, &'static str)> {
    // Verify the deck is *studyable* (self or ancestor grant), not merely
    // visible as tree context (US-2.19).
    decks::check_deck_studyable(db, deck_id, claims.school_id, claims).await?;

    let deck = sqlx::query!(
        "SELECT id, title FROM decks WHERE id = $1 AND school_id = $2",
        deck_id,
        claims.school_id
    )
    .fetch_optional(db)
    .await
    .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?
    .ok_or((StatusCode::NOT_FOUND, "Deck not found"))?;

    // Ensure state rows exist for any never-seen cards in the subtree.
    ensure_card_states_for_deck(db, claims.sub, deck_id)
        .await
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;

    // If this is an advance, apply the review first.
    let reviewed_card = match review {
        Some(body) => {
            // Validate the card belongs to this deck's subtree before applying.
            let belongs = sqlx::query_scalar::<_, i64>(
                r#"
                SELECT COUNT(*)
                FROM cards c
                WHERE c.id = $1
                  AND c.deck_id IN (
                      WITH RECURSIVE subtree(id) AS (
                          SELECT $2::bigint
                          UNION ALL
                          SELECT d.id FROM decks d JOIN subtree s ON d.parent_id = s.id
                      )
                      SELECT id FROM subtree
                  )
                "#,
            )
            .bind(body.card_id)
            .bind(deck_id)
            .fetch_one(db)
            .await
            .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;

            if belongs == 0 {
                return Err((StatusCode::BAD_REQUEST, "Card does not belong to this deck"));
            }

            Some(
                crate::handlers::reviews::apply_review(
                    db,
                    claims.sub,
                    body.card_id,
                    body.rating,
                    body.response_time_ms,
                )
                .await?,
            )
        }
        None => None,
    };

    let next_card = next_due_card(db, claims.sub, deck_id)
        .await
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;

    // Resolve deck options for the predicted-interval computation.
    let options = options_for(db, deck_id)
        .await
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;

    let next_card = match next_card {
        Some(row) => Some(
            row_to_study_card(db, claims.school_id, row, &options)
                .await
                .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?,
        ),
        None => None,
    };

    let counts = deck_counts_for_student(db, claims.sub, deck_id)
        .await
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;

    Ok(Json(StudyAdvance {
        next_card,
        reviewed_card,
        counts,
        deck_id: deck.id,
        deck_title: deck.title,
    }))
}

// ---------------------------------------------------------------------------
// Sandboxed card frame (stage 12, Phase 8)
// ---------------------------------------------------------------------------

/// Query for `GET /cards/:id/frame`.
#[derive(Debug, Deserialize)]
pub struct CardFrameQuery {
    /// `"front"` (default) or `"back"`.
    pub side: Option<String>,
    /// Emit night-mode styling (`nightMode`/`night_mode` on `<body>`).
    pub night: Option<bool>,
    /// Card dark-style palette: `"anki"` (default), `"ankidroid"`, or
    /// `"ankidroid-dark"`. Unknown/missing → `anki`; ignored in light mode.
    pub card_dark_style: Option<String>,
}

/// Derive the public origin (`scheme://host`) from the request for absolute
/// media URLs and the CSP `img-src`/`media-src`. Empty when `Host` is absent.
fn request_origin(headers: &HeaderMap) -> String {
    let host = headers
        .get(axum::http::header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if host.is_empty() {
        return String::new();
    }
    let scheme = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("http");
    format!("{scheme}://{host}")
}

/// Render one side of a card for the sandboxed frame (absolute media URLs are
/// required: an `srcdoc` iframe resolves relative URLs against the parent
/// origin). Returns `(rendered_side, styling)`.
async fn render_card_side(
    db: &sqlx::PgPool,
    school_id: i64,
    student_id: i64,
    card_id: i64,
    back: bool,
    media_origin: &str,
) -> Result<
    (String, i64, String, std::collections::HashMap<String, String>, Vec<String>, Vec<String>),
    (StatusCode, &'static str),
> {
    use serde_json::Value;

    let row: Option<(i64, i64, i64, i64)> = sqlx::query_as(
        "SELECT c.note_id, c.template_id, c.cloze_ord, n.note_type_id \
         FROM cards c JOIN notes n ON n.id = c.note_id WHERE c.id = $1",
    )
    .bind(card_id)
    .fetch_optional(db)
    .await
    .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;
    let (note_id, template_id, cloze_ord, note_type_id) =
        row.ok_or((StatusCode::NOT_FOUND, "Card not found"))?;

    let fields_json: sqlx::types::Json<Value> =
        sqlx::query_scalar("SELECT fields_json FROM notes WHERE id = $1")
            .bind(note_id)
            .fetch_one(db)
            .await
            .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;
    let fields: serde_json::Map<String, Value> = fields_json
        .0
        .as_object()
        .cloned()
        .unwrap_or_default();

    let nt = note_types::get_note_type(db, note_type_id)
        .await
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Note type not found"))?;
    let kind: String = sqlx::query_scalar("SELECT kind::text FROM note_types WHERE id = $1")
        .bind(note_type_id)
        .fetch_one(db)
        .await
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;
        let flag: i64 = sqlx::query_scalar(
        "SELECT flag FROM student_card_states WHERE student_id = $1 AND card_id = $2",
    )
    .bind(student_id)
    .bind(card_id)
    .fetch_optional(db)
    .await
    .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?
    .unwrap_or(0);

    // Full deck path for {{Deck}}/{{Subdeck}}.
    let deck_name: String = sqlx::query_scalar(
        "WITH RECURSIVE chain AS ( \
             SELECT id, title, parent_id, 0 AS depth FROM decks \
             WHERE id = (SELECT deck_id FROM cards WHERE id = $1) \
             UNION ALL \
             SELECT d.id, d.title, d.parent_id, ch.depth + 1 \
             FROM decks d JOIN chain ch ON d.id = ch.parent_id \
         ) \
         SELECT COALESCE(string_agg(title, '::' ORDER BY depth DESC), '') FROM chain",
    )
    .bind(card_id)
    .fetch_one(db)
    .await
    .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;

    let tags: Vec<String> = sqlx::query_scalar(
        "SELECT t.name FROM note_tags nt JOIN tags t ON t.id = nt.tag_id \
         WHERE nt.note_id = $1 ORDER BY t.name",
    )
    .bind(note_id)
    .fetch_all(db)
    .await
    .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;

    let media =
        note_types::resolve_media_for_fields_with_origin(db, school_id, &fields, media_origin)
            .await;
    let card_name = nt
        .templates
        .iter()
        .find(|t| t.id == template_id)
        .map(|t| t.name.clone())
        .unwrap_or_default();

    let ctx = note_types::RenderContext {
        tags,
        type_name: nt.name.clone(),
        deck_name,
        card_name,
        card_flag: note_types::flag_label(flag),
        cloze_ord: if kind == "cloze" {
            Some(cloze_ord.max(0) as usize)
        } else {
            None
        },
        media: Some(&media),
    };

    let (side, card_ord, front_sounds, back_sounds) =
        note_types::render_frame_side(&nt.templates, template_id, &fields, &ctx, back)
            .ok_or((StatusCode::INTERNAL_SERVER_ERROR, "Card render failed"))?;

    Ok((side, card_ord, nt.styling, media, front_sounds, back_sounds))
}

/// `GET /cards/:id/frame?side=front|back&night=true|false` — a self-contained,
/// sandboxed HTML document for one card side (server-owned CSP + JS shim +
/// absolute media URLs), plus the iframe `sandbox` attribute.
pub async fn card_frame(
    AuthUser(claims): AuthUser,
    State(state): State<AppState>,
    Path(card_id): Path<i64>,
    Query(query): Query<CardFrameQuery>,
    headers: HeaderMap,
) -> Result<Json<CardFrame>, (StatusCode, &'static str)> {
    // Caller must be able to *study* this card's deck (owner/collaborator/class).
    let deck_id: i64 = sqlx::query_scalar("SELECT deck_id FROM cards WHERE id = $1")
        .bind(card_id)
        .fetch_optional(&state.db)
        .await
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?
        .ok_or((StatusCode::NOT_FOUND, "Card not found"))?;
    crate::permissions::check_deck_studyable(&state.db, deck_id, claims.school_id, &claims).await?;

    let media_origin = request_origin(&headers);
    let back = matches!(query.side.as_deref(), Some("back"));
    let side = if back { "back" } else { "front" };
    let night = query.night.unwrap_or(false);
    let card_dark_style = crate::sandbox::CardDarkStyle::from_query(query.card_dark_style.as_deref());
    let (rendered, card_ord, styling, media, front_sounds, back_sounds) = render_card_side(
        &state.db,
        claims.school_id,
        claims.sub,
        card_id,
        back,
        &media_origin,
    )
    .await?;

    // Read the effective options once: `dont_play_audio_automatically` gates
    // autoplay, and `skip_question_when_replaying_answer` shapes the replay
    // queue on the answer side.
    let (autoplay_audio, skip_question) =
        match crate::deck_options::options_for_deck(&state.db, deck_id).await {
            Ok(o) => (
                !o.dont_play_audio_automatically,
                o.skip_question_when_replaying_answer,
            ),
            // Fall back to Anki defaults (autoplay on, replay question too).
            Err(_) => (true, false),
        };

    // Anki replay: the front replays its own sounds; the answer replays the
    // question (front) sounds, then the answer (back) sounds — unless
    // `skip_question_when_replaying_answer` is set (answer sounds only).
    let replay_sounds = if !back {
        front_sounds
    } else if skip_question {
        back_sounds
    } else {
        let mut queue = front_sounds;
        queue.extend(back_sounds);
        queue
    };

    let opts = crate::sandbox::SandboxOptions {
        media_origin,
        night_mode: night,
        card_dark_style,
        media,
        autoplay_audio,
        card_ord,
        replay_sounds,
    };

    Ok(Json(CardFrame {
        srcdoc: crate::sandbox::build_card_document(&rendered, &styling, &opts),
        sandbox: crate::sandbox::iframe_sandbox_attr().to_string(),
        card_id,
        side: side.to_string(),
        night,
        card_dark_style: card_dark_style.as_str().to_string(),
    }))
}
