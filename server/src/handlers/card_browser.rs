// Card browser handler.
//
// GET /cards?deck_id=1,2&note_type_id=2,3&state=review,learning&q=DNA&sort=created_at&page=1&per_page=50
//
// Filters support comma-separated lists for multi-value matching:
//   deck_id=1,2      → cards in deck 1 OR 2
//   note_type_id=2,3  → cards of note type 2 OR 3
//   state=new,review  → cards in 'new' OR 'review' state

use axum::{
    Json,
    extract::{Query, State},
    http::StatusCode,
};

use chrono::{DateTime, Utc};
use sqlx::types::Json as SqlxJson;

use anjuman_contracts::cards::{CardBrowserPage, CardBrowserQuery, CardBrowserResponse};

use crate::{auth::AuthUser, db_types::DbCardState, note_types, state::AppState, tags};

async fn rows_to_responses(
    db: &sqlx::PgPool,
    student_id: i64,
    rows: Vec<CardBrowserRow>,
    deck_map: &std::collections::HashMap<i64, (String, Option<i64>)>,
) -> Result<Vec<CardBrowserResponse>, StatusCode> {
    let mut cards = Vec::new();
    // Memoize the note-level suspend/bury aggregate per note_id to avoid a
    // repeated query for multi-card notes appearing in the same page.
    let mut note_state_cache: std::collections::HashMap<i64, (bool, bool)> =
        std::collections::HashMap::new();
    // Memoize the per-note card count (same reason — a note may appear many
    // times in one page).
    let mut card_count_cache: std::collections::HashMap<i64, i64> = std::collections::HashMap::new();
    for r in rows {
        let fields: serde_json::Map<String, serde_json::Value> = r.fields_json.0;
        let nt = note_types::get_note_type(db, r.note_type_id)
            .await
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
        let rendered = note_types::render_card(&nt.templates, r.template_id, &fields)
            .unwrap_or_else(|| note_types::RenderedCard {
                template_id: r.template_id,
                front: "(unknown)".to_string(),
                back: String::new(),
            });
        // A card is "new" if it has no scheduling state yet (no row) or is
        // explicitly marked 'new'. `reps` is no longer used as a new-card
        // signal — `state` is authoritative.
        let is_new = r.state.as_deref().is_none_or(|s| s == "new");
        // The stored collection-wide `cards.position` is the authoritative
        // new-card queue ordinal (US-4.12a). Expose it only for new cards
        // (Anki's Due column shows a position for new cards, an interval for
        // scheduled ones).
        let position = is_new.then_some(r.position);
        let template_name = nt
            .templates
            .iter()
            .find(|t| t.id == r.template_id)
            .map(|t| t.name.clone())
            .unwrap_or_else(|| format!("Card {}", r.template_id));
        let tags = tags::tags_for_note(db, r.note_id)
            .await
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
        // Resolve the note type's sort field (Anki's "Sort Field"): fall back to
        // the first field when `sort_field` is empty, and `None` only when that
        // field's value is genuinely absent (mirrors notes.rs::fetch_note_with_cards).
        let sort_field = fields
            .get(nt.effective_sort_field())
            .map(value_to_string);
        let deck_path = deck_path(&r.deck_title, r.deck_id, deck_map);
        // True note-level state: aggregate over ALL of the note's cards (for
        // this student). Note suspend/bury are uniform for *note-level* ops, but
        // per-card ops (`card_mod::suspend`/`bury`) set a single row, so the
        // per-card `r.suspended`/`r.buried_at` above are NOT the note's state.
        let (note_suspended, note_buried) = if let Some(st) = note_state_cache.get(&r.note_id) {
            *st
        } else {
            let st = note_state_for(db, student_id, r.note_id).await?;
            note_state_cache.insert(r.note_id, st);
            st
        };
        let card_count = if let Some(n) = card_count_cache.get(&r.note_id) {
            *n
        } else {
            let n = note_card_count(db, r.note_id).await?;
            card_count_cache.insert(r.note_id, n);
            n
        };
        // FSRS-predicted intervals for the Grade dialog, mirroring the study
        // screen (reuse the same helper), from the card's scheduling state.
        let parsed_state = r.state.as_deref().and_then(|s| match s {
            "new" => Some(DbCardState::New),
            "learning" => Some(DbCardState::Learning),
            "review" => Some(DbCardState::Review),
            "relearning" => Some(DbCardState::Relearning),
            _ => None,
        });
        let predicted_interval = if let Some(state) = parsed_state {
            crate::deck_options::options_for_deck(db, r.deck_id)
                .await
                .ok()
                .and_then(|options| {
                    crate::handlers::study::predict_intervals(
                        &crate::handlers::study::PredictionInput {
                            state,
                            stability: r.stability.unwrap_or(0.0),
                            difficulty: r.difficulty.unwrap_or(0.0),
                            reps: r.reps.unwrap_or(0),
                            due_at: r.due_at,
                            step_index: r.step_index.unwrap_or(0),
                        },
                        &options,
                    )
                })
        } else {
            None
        };
        cards.push(CardBrowserResponse {
            card_id: r.card_id,
            note_id: r.note_id,
            deck_id: r.deck_id,
            deck_title: r.deck_title,
            template_id: r.template_id,
            front: rendered.front,
            back: rendered.back,
            note_type_name: r.note_type_name,
            note_type_id: r.note_type_id,
            template_name,
            fields,
            tags,
            sort_field,
            deck_path,
            state: r.state,
            due_at: r.due_at,
            stability: r.stability,
            difficulty: r.difficulty,
            reps: r.reps,
            lapses: r.lapses,
            flag: r.flag,
            suspended: r.suspended,
            buried_at: r.buried_at,
            bury_reason: r.bury_reason,
            note_suspended,
            note_buried,
            card_count,
            predicted_interval,
            created_at: r.created_at,
            position,
        });
    }
    Ok(cards)
}

/// The note's true suspend/bury state: `(all_suspended, all_buried)` over every
/// card of the note for this student. `BOOL_AND` returns true only when *every*
/// card is suspended/buried (matching the note-toggle "pressed" semantics), and
/// false when even one sibling is not. Cards with no `student_card_states` row
/// (never studied) are excluded by the JOIN — they are neither suspended nor
/// buried, so an unsuspended sibling correctly yields `false`.
pub(crate) async fn note_state_for(
    db: &sqlx::PgPool,
    student_id: i64,
    note_id: i64,
) -> Result<(bool, bool), StatusCode> {
    let row = sqlx::query!(
        "SELECT \
            BOOL_AND(scs.suspended) AS note_suspended, \
            BOOL_AND(scs.buried_at IS NOT NULL) AS note_buried \
         FROM student_card_states scs \
         JOIN cards c ON c.id = scs.card_id \
         WHERE scs.student_id = $1 AND c.note_id = $2",
        student_id,
        note_id
    )
    .fetch_one(db)
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    Ok((
        row.note_suspended.unwrap_or(false),
        row.note_buried.unwrap_or(false),
    ))
}

/// The number of cards generated by a note (all templates, across every deck the
/// note spans). A pure display value — not used for filtering/sorting.
async fn note_card_count(db: &sqlx::PgPool, note_id: i64) -> Result<i64, StatusCode> {
    sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM cards WHERE note_id = $1")
        .bind(note_id)
        .fetch_one(db)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

/// Coerce a field `Value` to a string for display (strings pass through, other
/// scalars use their JSON representation). Mirrors `notes.rs::value_to_string`.
fn value_to_string(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Build the `::`-joined ancestor path for a deck, top-down (e.g.
/// `Biology 101::Cell Biology`), walking `parent_id` via the preloaded deck map.
fn deck_path(
    title: &str,
    deck_id: i64,
    deck_map: &std::collections::HashMap<i64, (String, Option<i64>)>,
) -> String {
    let mut segments = vec![title.to_string()];
    let mut parent = deck_map
        .get(&deck_id)
        .and_then(|(_, p)| *p);
    // Guard against cycles / missing parents with a bounded walk.
    let mut seen = std::collections::HashSet::new();
    seen.insert(deck_id);
    while let Some(pid) = parent {
        if !seen.insert(pid) {
            break; // cycle guard
        }
        match deck_map.get(&pid) {
            Some((ptitle, pparent)) => {
                segments.push(ptitle.clone());
                parent = *pparent;
            }
            None => break,
        }
    }
    // `segments` was built bottom-up → reverse for top-down order.
    segments.reverse();
    segments.join("::")
}

/// Build a comma-separated integer list into an `IN (...)` clause fragment.
/// Parses each value as `i64` and returns `400 Bad Request` on a non-integer, so
/// untrusted CSV input is never interpolated verbatim.
fn in_clause_i64(column: &str, csv: &str) -> Result<String, (StatusCode, &'static str)> {
    let vals: Vec<i64> = csv
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| {
            s.parse::<i64>()
                .map_err(|_| (StatusCode::BAD_REQUEST, "Invalid integer filter"))
        })
        .collect::<Result<_, _>>()?;
    if vals.is_empty() {
        return Ok(String::new());
    }
    let joined = vals
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(",");
    Ok(format!("AND {column} IN ({joined})"))
}

/// Build a WHERE fragment for comma-separated state filters.
/// Supports: new, learning, review, relearning.
fn state_where(csv: &str) -> String {
    let states: Vec<&str> = csv
        .split(',')
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    if states.is_empty() {
        return String::new();
    }

    let mut clauses: Vec<String> = Vec::new();
    for state in states {
        match state {
            "new" => clauses.push("(scs.state = 'new' OR scs.state IS NULL)".into()),
            "learning" => clauses.push("scs.state = 'learning'".into()),
            "review" => clauses.push("scs.state = 'review'".into()),
            "relearning" => clauses.push("scs.state = 'relearning'".into()),
            _ => {}
        }
    }
    if clauses.is_empty() {
        return String::new();
    }
    format!("AND ({})", clauses.join(" OR "))
}

/// Build a WHERE fragment for comma-separated card-status filters:
/// `buried` (has a `buried_at`), `suspended` (suspended = TRUE). OR'd.
fn status_where(csv: &str) -> String {
    let statuses: Vec<&str> = csv
        .split(',')
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    if statuses.is_empty() {
        return String::new();
    }

    let mut clauses: Vec<String> = Vec::new();
    for status in statuses {
        match status {
            "buried" => clauses.push("scs.buried_at IS NOT NULL".into()),
            "suspended" => clauses.push("scs.suspended = TRUE".into()),
            _ => {}
        }
    }
    if clauses.is_empty() {
        return String::new();
    }
    format!("AND ({})", clauses.join(" OR "))
}

/// Build a WHERE fragment for comma-separated tag-name filters. A card matches
/// if its note has ANY of the listed tags **or any `::-descendant`** of one of
/// them (Anki parity; sidebar selects e.g. `biology` → also matches
/// `biology::cells`). See `crate::tags::tag_where_sql`.
fn tag_where(csv: &str) -> String {
    crate::tags::tag_where_sql(csv)
}

fn sort_clause(sort: &str) -> &'static str {
    match sort {
        "due_at" => "scs.due_at ASC NULLS LAST, c.created_at DESC",
        "deck" => "d.title ASC, c.created_at DESC",
        "question" => "n.fields_json ASC, c.created_at DESC",
        "position" => "c.position ASC, c.created_at DESC",
        _ => "c.created_at DESC",
    }
}

pub async fn browse_cards(
    AuthUser(claims): AuthUser,
    State(state): State<AppState>,
    Query(params): Query<CardBrowserQuery>,
) -> Result<Json<CardBrowserPage>, (StatusCode, &'static str)> {
    let page = params.page.max(1);
    let per_page = params.per_page.max(1).min(100);
    let offset = (page - 1) * per_page;

    let deck_filter = in_clause_i64("c.deck_id", &params.deck_id)?;
    let note_type_filter = in_clause_i64("n.note_type_id", &params.note_type_id)?;
    let flag_filter = in_clause_i64("scs.flag", &params.flag)?;
    // Parameterize the free-text search (escape LIKE metacharacters so user
    // input matches literally) — never interpolate it. `$3` is always bound.
    let q_param: Option<String> = params
        .q
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|q| {
            let escaped = q
                .replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_");
            format!("%{escaped}%")
        });
    let q_filter = "AND ($3::text IS NULL OR n.fields_json::text LIKE $3 ESCAPE '\\')";
    let state_filter = state_where(&params.state);
    let status_filter = status_where(&params.status);
    let tag_filter = tag_where(&params.tag);
    let order = sort_clause(&params.sort);

    let base_from = "FROM cards c JOIN notes n ON n.id = c.note_id JOIN decks d ON d.id = c.deck_id JOIN note_types nt ON nt.id = n.note_type_id LEFT JOIN student_card_states scs ON scs.card_id = c.id AND scs.student_id = $1";
    // Visibility: the caller must own, collaborate on, or be a class member of
    // the card's deck (the canonical "decks I can access" predicate — mirrors
    // `stats::accessible_decks`). Without this, any school member (e.g. an admin
    // with no grant) would see every card in the school.
    let base_where = format!(
        "WHERE d.school_id = $2 \
         AND (d.created_by = $1 \
              OR EXISTS (SELECT 1 FROM deck_collaborators dc WHERE dc.deck_id = d.id AND dc.user_id = $1) \
              OR EXISTS (SELECT 1 FROM deck_classes dcl JOIN class_members cm ON cm.class_id = dcl.class_id WHERE dcl.deck_id = d.id AND cm.user_id = $1)) \
         {q_filter} {deck_filter} {note_type_filter} {state_filter} {status_filter} {tag_filter} {flag_filter}"
    );

    // Count
    let count_sql = format!("SELECT COUNT(*) {} {}", base_from, base_where);
    let total: i64 = sqlx::query_scalar(&count_sql)
        .bind(claims.sub)
        .bind(claims.school_id)
        .bind(q_param.as_deref())
        .fetch_one(&state.db)
        .await
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;

    // Fetch
    let fetch_sql = format!(
        "SELECT c.id as card_id, c.note_id, c.deck_id, c.template_id, d.title as deck_title, n.note_type_id, nt.name as note_type_name, n.fields_json, c.created_at, c.position, scs.state::text as state, scs.due_at, scs.stability, scs.difficulty, scs.reps, scs.lapses, scs.step_index, scs.flag, scs.suspended, scs.buried_at, scs.bury_reason {} {} ORDER BY {} LIMIT {} OFFSET {}",
        base_from, base_where, order, per_page, offset
    );

    let rows: Vec<CardBrowserRow> = sqlx::query_as(&fetch_sql)
        .bind(claims.sub)
        .bind(claims.school_id)
        .bind(q_param.as_deref())
        .fetch_all(&state.db)
        .await
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;

    // Preload the school's deck titles + parents once (single query), so the
    // ancestor walk for `deck_path` does not incur an N+1 of parent lookups.
    let deck_rows = sqlx::query!(
        "SELECT id, title, parent_id FROM decks WHERE school_id = $1",
        claims.school_id
    )
    .fetch_all(&state.db)
    .await
    .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;
    let deck_map: std::collections::HashMap<i64, (String, Option<i64>)> = deck_rows
        .into_iter()
        .map(|r| (r.id, (r.title, r.parent_id)))
        .collect();

    let cards = rows_to_responses(&state.db, claims.sub, rows, &deck_map)
        .await
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;

    Ok(Json(CardBrowserPage {
        cards,
        page,
        per_page,
        total,
    }))
}

#[derive(sqlx::FromRow)]
struct CardBrowserRow {
    card_id: i64,
    note_id: i64,
    deck_id: i64,
    template_id: i64,
    deck_title: String,
    note_type_id: i64,
    note_type_name: String,
    fields_json: SqlxJson<serde_json::Map<String, serde_json::Value>>,
    created_at: DateTime<Utc>,
    position: i64,
    state: Option<String>,
    due_at: Option<DateTime<Utc>>,
    stability: Option<f64>,
    difficulty: Option<f64>,
    reps: Option<i64>,
    lapses: Option<i64>,
    step_index: Option<i64>,
    flag: Option<i64>,
    suspended: Option<bool>,
    buried_at: Option<DateTime<Utc>>,
    bury_reason: Option<String>,
}
