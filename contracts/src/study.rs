//! Study-session DTOs.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::reviews::ReviewedCardState;

/// A card presented during study.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct StudyCard {
    pub card_id: i64,
    /// The note this card was generated from (for note-level actions like
    /// bury/suspend).
    pub note_id: i64,
    pub front: String,
    pub back: String,
    /// The note type's shared styling CSS (Anki's per-note-type "Styling"
    /// block), delivered alongside the rendered card so the shell can render it
    /// self-contained. Empty string when no styling is set.
    pub styling: String,
    pub state: String,
    pub due_at: Option<DateTime<Utc>>,
    pub stability: f64,
    pub difficulty: f64,
    pub reps: i64,
    pub lapses: i64,
    /// True when this card has been marked a leech (per-student scheduling
    /// state; `student_card_states.leech_at` is set).
    pub leech: bool,
    /// Anki-style card flag (0-7). 0 means no flag.
    pub flag: i64,
    /// True if suspended.
    pub suspended: bool,
    /// When this card was buried; null if not currently buried. A non-null
    /// value on/before today's start auto-expires (unburied).
    pub buried_at: Option<DateTime<Utc>>,
    /// Why this card is buried (`user_card`, `sibling_new`, …); null if not buried.
    pub bury_reason: Option<String>,
    /// Current position in the learning/relearning steps list (0-based).
    pub step_index: i64,
    /// Predicted interval (in seconds) until next review for each rating.
    /// Key: "1" (Again), "2" (Hard), "3" (Good), "4" (Easy).
    pub predicted_interval: Option<HashMap<String, i64>>,
}

/// Limit-aware per-state counts for a student's deck study.
///
/// `new_count` and `review_count` are clamped to the remaining daily budget,
/// so they represent what the student can still actually do today. Learning
/// and relearning are exempt from limits (in-progress steps always return).
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct StudyCounts {
    pub new_count: i64,
    pub learning_count: i64,
    pub review_count: i64,
    pub relearning_count: i64,
}

/// The unified response for both GET (start) and POST (advance).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct StudyAdvance {
    /// The next card to study, or null when nothing is currently due.
    pub next_card: Option<StudyCard>,
    /// On POST, the post-review state of the card that was just reviewed.
    /// On GET, null.
    pub reviewed_card: Option<ReviewedCardState>,
    pub counts: StudyCounts,
    pub deck_id: i64,
    pub deck_title: String,
}

/// Request body for `POST /decks/:id/study`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct StudyAdvanceBody {
    pub card_id: i64,
    pub rating: i32,
    pub response_time_ms: Option<i64>,
}

/// Response for `GET /cards/{id}/frame`: a self-contained, sandboxed HTML
/// document for one rendered card side (server-owned so the CSP, JS shim, and
/// media-URL rewriting live in one place), plus the iframe `sandbox` attribute.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct CardFrame {
    /// The full HTML document to use as the iframe `srcdoc`.
    pub srcdoc: String,
    /// The `sandbox` attribute value to put on the iframe (e.g. `"allow-scripts"`).
    pub sandbox: String,
    /// The card this frame was built for (echoed so the caller can drop a stale
    /// response after a fast side/theme switch).
    pub card_id: i64,
    /// The side this document renders: `"front"` or `"back"`.
    pub side: String,
    /// Whether night-mode styling was applied.
    pub night: bool,
    /// The normalized card dark style the server actually used
    /// (`"anki"`, `"ankidroid"`, or `"ankidroid-dark"`). Echoed so the shell
    /// can confirm/reject a stale frame and keep its pre-paint colour in sync.
    pub card_dark_style: String,
}
