//! Analytics and dashboard DTOs.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// Per-student aggregate statistics.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct StudentStats {
    pub student_id: i64,
    pub total_reviews: i64,
    pub reviews_today: i64,
    pub retention_rate: f64,
    pub average_rating: f64,
    pub cards_total: i64,
    pub cards_mastered: i64,
    pub cards_learning: i64,
    pub cards_struggling: i64,
    pub study_streak_days: i64,
    pub time_spent_today_seconds: i64,
    pub sessions_this_week: i64,
}

/// A subset of student stats used for class-level rollups.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct StudentStatsWithEmail {
    pub student_id: i64,
    pub email: String,
    pub total_reviews: i64,
    pub retention_rate: f64,
    pub cards_mastered: i64,
    pub last_active: Option<DateTime<Utc>>,
}

/// A single day's activity point.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct DailyPoint {
    pub date: String,
    pub reviews: i64,
    pub avg_rating: f64,
    pub avg_time_ms: f64,
}

/// A card flagged as difficult.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct DifficultCard {
    pub card_id: i64,
    pub front: String,
    pub avg_rating: f64,
    pub total_reviews: i64,
}

/// Aggregate analytics for a class.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ClassAnalytics {
    pub class_name: String,
    pub students_enrolled: i64,
    pub average_retention: f64,
    pub most_difficult_cards: Vec<DifficultCard>,
    pub students: Vec<StudentStatsWithEmail>,
    /// US-10.8 — class retention over time (cohort).
    pub retention_series: Vec<RetentionPoint>,
    /// US-10.8 — aggregate distribution of students' current card states.
    pub student_state_distribution: CardStateCounts,
    /// US-10.8 — decks assigned to (or studied within) this class.
    pub deck_coverage: Vec<DeckCoverage>,
    /// US-10.8 — an anomaly flag when class retention is meaningfully low.
    pub anomaly: Option<String>,
}

/// A deck's coverage within a class (US-10.8).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct DeckCoverage {
    pub deck_id: i64,
    pub deck_title: String,
    pub card_count: i64,
}

/// A per-student retention/progress breakdown over one dimension (US-10.7).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct Breakdown {
    pub id: i64,
    pub label: String,
    pub reviews: i64,
    pub retention: f64,
}

/// Detailed per-student analytics (with daily history).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct StudentDetail {
    pub student_id: i64,
    pub email: String,
    pub total_reviews: i64,
    pub reviews_today: i64,
    pub retention_rate: f64,
    pub average_rating: f64,
    pub cards_total: i64,
    pub cards_mastered: i64,
    pub cards_learning: i64,
    pub cards_struggling: i64,
    pub study_streak_days: i64,
    pub time_spent_today_seconds: i64,
    pub sessions_this_week: i64,
    pub daily: Vec<DailyPoint>,
    /// US-10.7 — per-deck strengths/weaknesses.
    pub per_deck: Vec<Breakdown>,
    /// US-10.7 — per-note-type strengths/weaknesses.
    pub per_note_type: Vec<Breakdown>,
    /// US-10.7 — formalized attention signals (e.g. `"inactive_7d"`, `"low_retention"`, `"high_lapse"`).
    pub attention: Vec<String>,
}

/// The teacher dashboard view.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct DashboardResponse {
    pub total_students: i64,
    pub active_classes: i64,
    pub reviews_today: i64,
    pub average_retention: f64,
    pub classes: Vec<ClassCard>,
    pub attention_needed: Vec<AttentionStudent>,
}

/// A class as summarized on the dashboard.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ClassCard {
    pub class_id: i64,
    pub name: String,
    pub student_count: i64,
    pub avg_retention: f64,
    pub last_activity: Option<DateTime<Utc>>,
}

/// A student flagged for the teacher's attention.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct AttentionStudent {
    pub student_id: i64,
    pub email: String,
    pub reason: String,
    pub last_active: Option<DateTime<Utc>>,
    pub retention: f64,
    pub class_name: String,
}

// ---------------------------------------------------------------------------
// Single-user statistics (US-10.1)
// ---------------------------------------------------------------------------

/// The time window a single-user stats summary covers (Anki's stats-range
/// toggle: Today / This Month / 3 Months / 1 Year / All Time).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub enum StatsPeriod {
    Today,
    Month,
    /// ~90 days back (Anki's "3 months").
    ThreeMonths,
    /// ~365 days back (Anki's "1 year").
    Year,
    All,
}

impl StatsPeriod {
    /// Parse a `period` query value (`today`/`month`/`threemonths`/`year`/`all`).
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "today" => Some(Self::Today),
            "month" => Some(Self::Month),
            "threemonths" | "3months" | "three_months" => Some(Self::ThreeMonths),
            "year" | "1year" => Some(Self::Year),
            "all" => Some(Self::All),
            _ => None,
        }
    }

    /// The canonical lowercase string form.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Today => "today",
            Self::Month => "month",
            Self::ThreeMonths => "threemonths",
            Self::Year => "year",
            Self::All => "all",
        }
    }
}

/// Per-answer-button review counts (Anki's Again / Hard / Good / Easy).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct AnswerButtonCounts {
    pub again: i64,
    pub hard: i64,
    pub good: i64,
    pub easy: i64,
}

/// Review counts grouped by the card's state *before* the review was answered
/// (Anki's "Reviews by state").
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct StateReviewCounts {
    pub new_count: i64,
    pub learning: i64,
    pub review: i64,
    pub relearning: i64,
}

/// Current card-state counts for the caller (Anki's "Card Counts" box). This is
/// the *current* scheduling state, **not** scoped to the period.
///
/// The seven buckets `new_count`, `learning`, `relearning`, `young`, `mature`,
/// `suspended`, `buried` are **mutually exclusive** (precedence: suspended >
/// buried > state) and sum to `total` (Anki semantics). `review` is derived as
/// `young + mature` and kept for existing consumers; it is **not** part of the
/// exclusive sum.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct CardStateCounts {
    pub new_count: i64,
    pub learning: i64,
    pub review: i64,
    pub relearning: i64,
    /// Review cards whose interval is below the mature threshold (Anki: < 21d).
    pub young: i64,
    /// Review cards whose interval is at/above the mature threshold (Anki: ≥ 21d).
    pub mature: i64,
    pub suspended: i64,
    pub buried: i64,
    pub total: i64,
}

/// A single-user statistics summary for a period (US-10.1).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct StatsSummary {
    /// The period this summary covers.
    pub period: StatsPeriod,
    /// Reviews answered in the period.
    pub reviews: i64,
    /// Time spent reviewing in the period, in whole seconds.
    pub time_spent_seconds: i64,
    /// Average answer-button rating over the period (1.0–4.0; 0 when no reviews).
    pub average_rating: f64,
    /// Answer-button histogram over the period.
    pub answer_buttons: AnswerButtonCounts,
    /// Reviews grouped by prior state over the period.
    pub state_reviews: StateReviewCounts,
    /// Current card-state counts (not period-scoped).
    pub card_counts: CardStateCounts,
}

/// One period's aggregate summary **without** `card_counts` (which is
/// period-independent and supplied once by `StatsBundle`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct StatsPeriodSummary {
    pub period: StatsPeriod,
    pub reviews: i64,
    pub time_spent_seconds: i64,
    pub average_rating: f64,
    pub answer_buttons: AnswerButtonCounts,
    pub state_reviews: StateReviewCounts,
}

/// All three stats periods for one filter in a single response, so the shell can
/// drive independent per-card period toggles with one fetch.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct StatsBundle {
    /// Current card-state snapshot — period-independent, provided once.
    pub card_counts: CardStateCounts,
    pub today: StatsPeriodSummary,
    pub month: StatsPeriodSummary,
    pub all: StatsPeriodSummary,
}

/// One section of Anki's grouped answer-buttons chart: reviews bucketed by the
/// card's state (`learning` / `young` / `mature`), split by answer button.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct AnswerButtonBucket {
    /// `"learning"` (incl. relearning) | `"young"` | `"mature"`.
    pub bucket: String,
    pub again: i64,
    pub hard: i64,
    pub good: i64,
    pub easy: i64,
}

/// Anki's grouped "Answer buttons" chart data (US-10.x). Reviews within the
/// period are cross-tabbed by `state` bucket × answer button; `new` (first-time)
/// reviews are excluded, matching Anki. `buckets` is fixed-order
/// `[learning, young, mature]`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct AnswerButtonsStats {
    pub period: StatsPeriod,
    pub buckets: Vec<AnswerButtonBucket>,
}

/// One local day's review counts and time, split by state bucket (Anki's
/// "Reviews" graph). `day_offset` is 0 for today, negative for days ago.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ReviewCountDay {
    pub day_offset: i64,
    pub learn: i64,
    pub learn_ms: i64,
    pub relearn: i64,
    pub relearn_ms: i64,
    pub young: i64,
    pub young_ms: i64,
    pub mature: i64,
    pub mature_ms: i64,
}

/// Anki's "Reviews" graph data: a **dense** per-day series (oldest → newest),
/// counts and time split by state bucket. `new` reviews fold into `learn`;
/// `relearning` is its own bucket; review cards split by `interval_before` (< 21
/// = young, else mature). Filtered decks are omitted (Anjuman has none).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ReviewCounts {
    pub period: StatsPeriod,
    /// Display denominator for "days studied" (30 / 90 / 365).
    pub period_days: i64,
    /// Distinct local days in range with >= 1 counted review.
    pub days_studied: i64,
    pub total_reviews: i64,
    pub total_time_ms: i64,
    /// Dense: exactly `period_days` entries, oldest (`-(period_days-1)`) → today (`0`).
    pub days: Vec<ReviewCountDay>,
}

/// One local clock hour's review totals for Anki's "Hours" graph.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct HourBucket {
    /// 0..23 — start of the local clock hour.
    pub hour: i64,
    /// Total reviews answered in this hour within the range.
    pub total: i64,
    /// Reviews with `rating > 1` (Again = incorrect; Hard/Good/Easy = correct).
    pub correct: i64,
}

/// Anki's "Hours" graph data: a **dense** 24-slot hourly series over a
/// 1M/3M/1Y range. Hour = local clock hour (`reviewed_at AT TIME ZONE tz`),
/// **without** the `day_start_hour` shift, matching Anki's hour-of-day graph.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct HourlyStats {
    pub period: StatsPeriod,
    /// Dense: exactly 24 entries, `hour` 0..23 ascending.
    pub hours: Vec<HourBucket>,
}

/// A single histogram bucket: a value (e.g. interval days, stability days,
/// difficulty) and the number of cards/reviews in it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct StatBucket {
    pub value: i64,
    pub count: i64,
}

/// A time-series point: a date (`YYYY-MM-DD`) and an average value.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct TrendPoint {
    pub date: String,
    pub average: f64,
}

/// Interval / stability / difficulty statistics (US-10.2). The `*_distribution`
/// fields are histograms over the caller's *current* card states; the `*_trend`
/// fields are averages of the pre-review snapshots recorded on each `reviews`
/// row (D2), grouped by review day.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct IntervalStats {
    /// Current review-card interval distribution (interval days → card count).
    pub interval_distribution: Vec<StatBucket>,
    /// Current stability distribution (rounded days → card count).
    pub stability_distribution: Vec<StatBucket>,
    /// Current difficulty distribution (rounded difficulty → card count).
    pub difficulty_distribution: Vec<StatBucket>,
    /// Per-card FSRS difficulty **normalized to 0–100%** in 1% buckets
    /// (`floor((D-1)/9*100)`, `0..=99`; `100` folds to `99`), sparse ascending
    /// — matches Anki's `state.difficulty()*100`.
    pub difficulty_percent_distribution: Vec<StatBucket>,
    /// Median of the normalized difficulty percentages (`0..=100`).
    pub difficulty_median_percent: f64,
    /// Average pre-review interval per review day.
    pub interval_trend: Vec<TrendPoint>,
    /// Average pre-review stability per review day.
    pub stability_trend: Vec<TrendPoint>,
}

// ---------------------------------------------------------------------------
// Retention (US-10.3)
// ---------------------------------------------------------------------------

/// One point on a retention time series (a local day).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct RetentionPoint {
    pub date: String,
    pub reviews: i64,
    /// Good+ answered / total answered that day (0.0 when no reviews).
    pub retention: f64,
}

/// The caller's actual retention (approximate, `rating >= 3`) overall + a
/// rolling daily series (US-10.3, D1).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct RetentionStats {
    /// Overall retention across all reviews (0.0 when none).
    pub overall_retention: f64,
    pub total_reviews: i64,
    /// Daily series (local study day → retention).
    pub series: Vec<RetentionPoint>,
}

// ---------------------------------------------------------------------------
// True-retention table (US-10.14)
// ---------------------------------------------------------------------------

/// One row of Anki's *True Retention* table — a time window with pass/fail
/// counts. `pass` = `rating > 1`, `fail` = `rating = 1`, restricted to reviews
/// of cards whose previous interval was ≥ 1 day (`interval_before >= 1`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct RetentionRow {
    /// `"today"` | `"yesterday"` | `"last_week"` | `"last_month"` | `"last_year"`.
    pub period: String,
    pub pass: i64,
    pub fail: i64,
}

/// Anki's *True Retention* table: dense, fixed-order rows for the three card-age
/// modes (`young` < 21 days, `mature` ≥ 21 days, `all`). Each `Vec` has exactly
/// 5 rows in order `today → yesterday → last_week → last_month → last_year`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct RetentionTable {
    pub young: Vec<RetentionRow>,
    pub mature: Vec<RetentionRow>,
    pub all: Vec<RetentionRow>,
}

// ---------------------------------------------------------------------------
// Future due (US-10.15)
// ---------------------------------------------------------------------------

/// One day bucket of Anki's "Future due" graph: a relative day and the number
/// of cards due. `day` is negative for overdue (backlog), `0` = today,
/// `1` = tomorrow, etc.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct FutureDueDay {
    pub day: i64,
    pub count: i64,
}

/// Anki's "Future due" data: a **sparse** per-day due map (only non-empty days,
/// ascending by `day`), whether any cards are overdue (`have_backlog`), and the
/// expected daily load (`Σ 1 / max(interval_days, 1)`, truncated). New and
/// suspended cards are excluded; buried cards due today-or-earlier are
/// excluded. The shell bins the full map client-side, so no range/filter is
/// applied here.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct FutureDueStats {
    pub due: Vec<FutureDueDay>,
    pub have_backlog: bool,
    pub daily_load: i64,
}

// ---------------------------------------------------------------------------
// Added (US-10.16)
// ---------------------------------------------------------------------------

/// One day bucket of Anki's "Added" graph: a relative day and how many cards
/// were created. `day_offset` is `0` for today, negative for days ago.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct AddedDay {
    pub day_offset: i64,
    pub count: i64,
}

/// Anki's "Added" graph data: a **sparse** per-day count of cards created,
/// ascending by `day_offset` (oldest/most-negative first → `0`/today last).
/// Scoped to cards in decks the caller can study (owner / collaborator /
/// class-member). The shell bins the full history client-side.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct AddedStats {
    pub days: Vec<AddedDay>,
}

// ---------------------------------------------------------------------------
// Card retrievability (US-10.17)
// ---------------------------------------------------------------------------

/// One 1%-wide bucket of per-card FSRS retrievability. `percent` is the bin
/// start (`floor(r*100)`, `0..=100`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct RetrievabilityBin {
    pub percent: i64,
    pub count: i64,
}

/// Anki's "Card retrievability" histogram data. `retrievability` is a **sparse**
/// ascending `Vec` of non-empty 1% bins; `average` is a percentage (`0..=100`);
/// `sum_by_card` is `Σ r` over cards with a memory state; `sum_by_note` is
/// `Σ per-note average r` (cards without a memory state count as `0` in the
/// denominator, matching Anki).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct RetrievabilityStats {
    pub retrievability: Vec<RetrievabilityBin>,
    pub average: f64,
    pub sum_by_card: f64,
    pub sum_by_note: f64,
}

// ---------------------------------------------------------------------------
// Activity (US-10.5)
// ---------------------------------------------------------------------------

/// Reviews in a given local hour of the day (0–23).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct HourCount {
    pub hour: i64,
    pub count: i64,
}

/// Reviews on a given local day.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct DayCount {
    pub date: String,
    pub reviews: i64,
}

/// Activity statistics (US-10.5): reviews by hour-of-day, the full daily series
/// (for the calendar heatmap) and streak data.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ActivityStats {
    pub hourly: Vec<HourCount>,
    pub daily: Vec<DayCount>,
    pub current_streak: i64,
    pub longest_streak: i64,
}

// ---------------------------------------------------------------------------
// Per-card difficulty (US-10.9)
// ---------------------------------------------------------------------------

/// A difficult card within a deck across a cohort (teacher view).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct CardDifficultyRow {
    pub card_id: i64,
    pub front: String,
    /// Number of "Again" answers across the cohort.
    pub again_count: i64,
    /// Total lapses across the cohort.
    pub lapses: i64,
    /// Total reviews across the cohort.
    pub reviews: i64,
    /// Aggregate retention (good+ / total) for the card.
    pub retention: f64,
    /// True when the card is difficult enough to warrant intervention.
    pub stuck: bool,
}

/// A per-deck card-difficulty report (US-10.9).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct CardDifficultyReport {
    pub deck_id: i64,
    pub cards: Vec<CardDifficultyRow>,
}

// ---------------------------------------------------------------------------
// Export (US-10.10)
// ---------------------------------------------------------------------------

/// A CSV export payload (US-10.10). The core/shell render this as a file
/// download; wrapping the CSV in JSON keeps it on the proven JSON path.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ExportResponse {
    pub filename: String,
    pub csv: String,
}
