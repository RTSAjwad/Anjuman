// Note management (note-centric, matching Anki's model).
//
// Notes are deck-independent content: a note belongs to a note type and holds
// field values. Cards are generated from a note's templates and each card is
// assigned to a deck. The same note can therefore have its cards spread across
// multiple decks.
//
//   POST   /notes          — create a note (its cards go to a chosen deck)
//   GET    /notes          — list notes (optional ?deck_id= filter)
//   GET    /notes/{id}     — fetch a note with its cards + decks
//   PATCH  /notes/{id}     — update fields / note type
//   DELETE /notes/{id}     — delete a note and all its cards
//
// Moving an individual card to another deck is a separate endpoint:
//   PATCH  /cards/{id}/deck

use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use chrono::Utc;
use serde_json::Value;

use anjuman_contracts::notes::{
    CardSummary, CreateNote, ListNotesQuery, NoteBrowserPage, NoteResponse, UpdateNote,
};
use anjuman_contracts::MessageResponse;

use crate::{
    auth::AuthUser,
    handlers::decks,
    note_types,
    state::AppState,
};

// ---------------------------------------------------------------------------
// Row structs
// ---------------------------------------------------------------------------
#[derive(sqlx::FromRow)]
struct NoteIdRow {
    id: i64,
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn check_teacher_or_admin(claims: &crate::auth::Claims) -> Result<(), (StatusCode, &'static str)> {
    crate::permissions::require_teacher_or_admin(claims, "Only teachers and admins can manage notes")
}

/// Coerce a field `Value` to a string for display (mirrors the client's `NoteView`
/// mapping: strings pass through, other scalars use their JSON representation).
fn value_to_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Ensure a card row exists for each template of a note's note type, in the
/// given deck. Cards reference templates by stable `template_id`.
/// Must be called inside a caller's transaction for atomicity.
async fn sync_card_rows(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    note_id: i64,
    deck_id: i64,
    nt: &note_types::NoteType,
) -> Result<(), StatusCode> {
    // Resolve this deck's insertion order: when `random`, new cards get a random
    // `position` instead of the monotonic sequence default (US-2.13).
    let random_order: bool = sqlx::query_scalar(
        "SELECT o.insertion_order = 'random' FROM decks d JOIN deck_options o ON o.id = COALESCE(d.options_id, 0) WHERE d.id = $1",
    )
    .bind(deck_id)
    .fetch_one(&mut **tx)
    .await
    .unwrap_or(false);

    // Insert a card per template (by template id), preserving template order.
    for template in &nt.templates {
        if random_order {
            sqlx::query!(
                "INSERT INTO cards (note_id, deck_id, template_id, created_at, position) VALUES ($1, $2, $3, $4, floor(random() * 100000000)::bigint) ON CONFLICT (note_id, template_id, cloze_ord) DO NOTHING",
                note_id,
                deck_id,
                template.id,
                Utc::now()
            )
            .execute(&mut **tx)
            .await
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
        } else {
            sqlx::query!(
                "INSERT INTO cards (note_id, deck_id, template_id, created_at) VALUES ($1, $2, $3, $4) ON CONFLICT (note_id, template_id, cloze_ord) DO NOTHING",
                note_id,
                deck_id,
                template.id,
                Utc::now()
            )
            .execute(&mut **tx)
            .await
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
        }
    }

    // Remove cards whose template no longer belongs to this note type.
    sqlx::query!(
        "DELETE FROM cards WHERE note_id = $1 AND deck_id = $2 AND template_id NOT IN (SELECT id FROM note_type_templates WHERE note_type_id = $3)",
        note_id,
        deck_id,
        nt.id
    )
    .execute(&mut **tx)
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    Ok(())
}

/// Fetch the deck IDs a note's cards are in.
async fn note_deck_ids(db: &sqlx::PgPool, note_id: i64) -> Result<Vec<i64>, StatusCode> {
    let rows = sqlx::query!(
        "SELECT DISTINCT deck_id FROM cards WHERE note_id = $1",
        note_id
    )
    .fetch_all(db)
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    Ok(rows.into_iter().map(|r| r.deck_id).collect())
}

/// Require the caller to have collaborator access to every deck the note spans.
pub(crate) async fn check_note_authorization(
    db: &sqlx::PgPool,
    note_id: i64,
    school_id: i64,
    claims: &crate::auth::Claims,
) -> Result<(), (StatusCode, &'static str)> {
    let deck_ids = note_deck_ids(db, note_id)
        .await
        .map_err(|s| (s, "Database error"))?;
    if deck_ids.is_empty() {
        return Ok(());
    }
    for deck_id in deck_ids {
        decks::check_deck_collaborator(db, deck_id, school_id, claims).await?;
    }
    Ok(())
}

/// Fetch a note and render its cards at display time. Each card includes its
/// deck_id so callers know where the note's cards live. `student_id` is the
/// caller's own id, used to compute the note-level suspend/bury state from their
/// per-student scheduling state.
async fn fetch_note_with_cards(
    db: &sqlx::PgPool,
    student_id: i64,
    note_id: i64,
) -> Result<NoteResponse, StatusCode> {
    let note = sqlx::query!(
        "SELECT id, note_type_id, fields_json, created_at FROM notes WHERE id = $1",
        note_id
    )
    .fetch_optional(db)
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
    .ok_or(StatusCode::NOT_FOUND)?;

    let fields: serde_json::Map<String, Value> =
        serde_json::from_value(note.fields_json).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    let nt = note_types::get_note_type(db, note.note_type_id)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    let card_rows = sqlx::query!(
        "SELECT id, deck_id, template_id FROM cards WHERE note_id = $1 ORDER BY deck_id",
        note_id
    )
    .fetch_all(db)
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    let card_summaries: Vec<CardSummary> = card_rows
        .into_iter()
        .filter_map(|c| {
            note_types::render_card(&nt.templates, c.template_id, &fields).map(|rendered| {
                let template_name = nt
                    .templates
                    .iter()
                    .find(|t| t.id == c.template_id)
                    .map(|t| t.name.clone())
                    .unwrap_or_else(|| format!("Card {}", c.template_id));
                CardSummary {
                    id: c.id,
                    template_id: c.template_id,
                    template_name,
                    deck_id: c.deck_id,
                    front: rendered.front,
                    back: rendered.back,
                }
            })
        })
        .collect();

    let note_tags = crate::tags::tags_for_note(db, note_id)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    // Resolve the note type's sort field to a display value. Anki falls back to
    // the first field when `sort_field` is empty (`effective_sort_field`), and
    // `None` only when that field's value is genuinely absent.
    let sort_field = fields
        .get(nt.effective_sort_field())
        .map(value_to_string);

    // Note-level suspend/bury state, read from the caller's *own* scheduling
    // state (the same user the note suspend/bury endpoints act on), so the
    // toggle's displayed state and its action are self-consistent.
    let (note_suspended, note_buried) = crate::handlers::card_browser::note_state_for(
        db,
        student_id,
        note_id,
    )
    .await?;

    Ok(NoteResponse {
        id: note.id,
        note_type_id: note.note_type_id,
        note_type_name: nt.name,
        fields,
        cards: card_summaries,
        tags: note_tags,
        sort_field,
        note_suspended,
        note_buried,
        created_at: note.created_at,
    })
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

/// `POST /notes` — Create a note and place its generated cards in a deck.
pub async fn create_note(
    AuthUser(claims): AuthUser,
    State(state): State<AppState>,
    Json(body): Json<CreateNote>,
) -> Result<(StatusCode, Json<NoteResponse>), (StatusCode, String)> {
    check_teacher_or_admin(&claims).map_err(|(s, m)| (s, m.to_string()))?;
    decks::check_deck_collaborator(&state.db, body.deck_id, claims.school_id, &claims)
        .await
        .map_err(|(s, m)| (s, m.to_string()))?;

    let nt = note_types::get_note_type(&state.db, body.note_type_id)
        .await
        .map_err(|msg| (StatusCode::BAD_REQUEST, msg))?;

    note_types::validate_fields(&nt.field_names, &body.fields)
        .map_err(|msg| (StatusCode::BAD_REQUEST, msg))?;

    let fields_json = sqlx::types::Json(body.fields.clone());

    // Create the note and its cards atomically.
    let mut tx = crate::db::begin_immediate(&state.db).await.map_err(|_| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "Database error".to_string(),
        )
    })?;

    let inserted = sqlx::query!(
        "INSERT INTO notes (note_type_id, fields_json, created_at) VALUES ($1, $2, $3) RETURNING id",
        body.note_type_id,
        fields_json as _,
        Utc::now()
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(|_| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "Database error".to_string(),
        )
    })?;

    let note_id = inserted.id;

    sync_card_rows(&mut tx, note_id, body.deck_id, &nt)
        .await
        .map_err(|_| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to create cards".to_string(),
            )
        })?;

    // Attach any requested tags, in the same transaction, mirroring
    // `handlers/tags.rs::add_tags` (normalise + dedup; empty names rejected).
    let mut names: Vec<String> = Vec::new();
    for raw in &body.tags {
        let n = crate::tags::normalize_name(raw);
        if n.is_empty() {
            return Err((StatusCode::BAD_REQUEST, "Tag name cannot be empty".to_string()));
        }
        if !names.contains(&n) {
            names.push(n);
        }
    }
    for name in &names {
        let tag_id = crate::tags::ensure_tag(&mut tx, name)
            .await
            .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error".to_string()))?;
        sqlx::query!(
            "INSERT INTO note_tags (note_id, tag_id) VALUES ($1, $2) ON CONFLICT (note_id, tag_id) DO NOTHING",
            note_id,
            tag_id
        )
        .execute(&mut *tx)
        .await
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error".to_string()))?;
    }

    tx.commit().await.map_err(|_| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "Database error".to_string(),
        )
    })?;

    let note = fetch_note_with_cards(&state.db, claims.sub, note_id)
        .await
        .map_err(|s| (s, "Failed to fetch created note".to_string()))?;

    Ok((StatusCode::CREATED, Json(note)))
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

/// Build a WHERE fragment for comma-separated tag-name filters. A note matches
/// if it has ANY of the listed tags **or any `::-descendant`** of one of them
/// (Anki parity; sidebar selects e.g. `biology` → also matches `biology::cells`).
/// See `crate::tags::tag_where_sql`.
fn tag_where(csv: &str) -> String {
    crate::tags::tag_where_sql(csv)
}

/// Map a note sort key to its ORDER BY clause (defaults to `created_at`).
///
/// Notes can span multiple decks, so the `deck` key orders by the
/// alphabetically-first deck title (`MIN(d.title)`) — a representative value for
/// the sort. The other keys (`created_at`/`question`/`note_type`) are
/// single-valued per note.
fn note_sort_clause(sort: &str) -> &'static str {
    match sort {
        "question" => "n.fields_json::text ASC, n.created_at DESC",
        "deck" => "MIN(d.title) ASC, n.created_at DESC",
        "note_type" => "nt.name ASC, n.created_at DESC",
        _ => "n.created_at DESC",
    }
}

/// `GET /notes` — List notes, paginated + filterable (mirroring `GET /cards`).
pub async fn list_notes(
    AuthUser(claims): AuthUser,
    State(state): State<AppState>,
    Query(params): Query<ListNotesQuery>,
) -> Result<Json<NoteBrowserPage>, (StatusCode, &'static str)> {
    check_teacher_or_admin(&claims)?;

    let page = params.page.max(1);
    let per_page = params.per_page.max(1).min(100);
    let offset = (page - 1) * per_page;

    let deck_in = in_clause_i64("c.deck_id", &params.deck_id)?;
    let note_type_in = in_clause_i64("n.note_type_id", &params.note_type_id)?;
    let tag_filter = tag_where(&params.tag);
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
    let q_filter = "AND ($3::text IS NULL OR n.fields_json::text ILIKE $3 ESCAPE '\\')";
    let order = note_sort_clause(&params.sort);

    // Visibility: owner/collaborator of a note's decks (admins held to the same
    // rule), expanded down the subtree. Each note may span multiple decks via its
    // cards. Notes stay owner/collaborator-only (no class grant).
    let base_from = "FROM notes n JOIN note_types nt ON nt.id = n.note_type_id JOIN cards c ON c.note_id = n.id JOIN decks d ON d.id = c.deck_id";
    let visibility = crate::permissions::accessible_decks_predicate("c.deck_id", "$2", "$1", false);
    let base_where = format!(
        "WHERE d.school_id = $1 AND {visibility} {q_filter} {deck_in} {note_type_in} {tag_filter}"
    );

    // Count distinct notes (a note with cards in multiple decks must not be
    // double-counted).
    let count_sql = format!("SELECT COUNT(DISTINCT n.id) {base_from} {base_where}");
    let total: i64 = sqlx::query_scalar(&count_sql)
        .bind(claims.school_id)
        .bind(claims.sub)
        .bind(q_param.as_deref())
        .fetch_one(&state.db)
        .await
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;

    // Fetch a page of distinct note ids. `GROUP BY` (not `SELECT DISTINCT`) so the
    // `ORDER BY` columns — which aren't in the `id` select list — remain
    // functionally present; the multi-deck `MIN(d.title)` aggregate satisfies the
    // `deck` sort key.
    let fetch_sql = format!(
        "SELECT n.id FROM notes n JOIN note_types nt ON nt.id = n.note_type_id JOIN cards c ON c.note_id = n.id JOIN decks d ON d.id = c.deck_id {base_where} GROUP BY n.id, n.created_at, n.fields_json, nt.name ORDER BY {order} LIMIT {per_page} OFFSET {offset}"
    );
    let rows: Vec<NoteIdRow> = sqlx::query_as(&fetch_sql)
        .bind(claims.school_id)
        .bind(claims.sub)
        .bind(q_param.as_deref())
        .fetch_all(&state.db)
        .await
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;

    let mut result = Vec::new();
    for n in rows {
        let note = fetch_note_with_cards(&state.db, claims.sub, n.id)
            .await
            .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;
        result.push(note);
    }

    Ok(Json(NoteBrowserPage {
        notes: result,
        page,
        per_page,
        total,
    }))
}

/// `GET /notes/{id}` — Fetch a single note.
pub async fn get_note(
    AuthUser(claims): AuthUser,
    State(state): State<AppState>,
    Path(note_id): Path<i64>,
) -> Result<Json<NoteResponse>, (StatusCode, &'static str)> {
    check_teacher_or_admin(&claims)?;

    // Reuse note-level authorization (requires access to all decks it spans).
    check_note_authorization(&state.db, note_id, claims.school_id, &claims).await?;

    let note = fetch_note_with_cards(&state.db, claims.sub, note_id)
        .await
        .map_err(|_| (StatusCode::NOT_FOUND, "Note not found"))?;

    Ok(Json(note))
}

/// `PATCH /notes/{id}` — Update a note's fields or note type.
pub async fn update_note(
    AuthUser(claims): AuthUser,
    State(state): State<AppState>,
    Path(note_id): Path<i64>,
    Json(body): Json<UpdateNote>,
) -> Result<Json<NoteResponse>, (StatusCode, String)> {
    check_teacher_or_admin(&claims).map_err(|(s, m)| (s, m.to_string()))?;
    check_note_authorization(&state.db, note_id, claims.school_id, &claims)
        .await
        .map_err(|(s, m)| (s, m.to_string()))?;

    let existing = sqlx::query!(
        "SELECT note_type_id, fields_json FROM notes WHERE id = $1",
        note_id
    )
    .fetch_optional(&state.db)
    .await
    .map_err(|_| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "Database error".to_string(),
        )
    })?
    .ok_or_else(|| (StatusCode::NOT_FOUND, "Note not found".to_string()))?;

    let new_note_type_id = body.note_type_id.unwrap_or(existing.note_type_id);
    let new_fields = match body.fields {
        Some(f) => f,
        None => serde_json::from_value(existing.fields_json).map_err(|_| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Invalid stored JSON".to_string(),
            )
        })?,
    };

    let nt = note_types::get_note_type(&state.db, new_note_type_id)
        .await
        .map_err(|msg| (StatusCode::BAD_REQUEST, msg))?;

    note_types::validate_fields(&nt.field_names, &new_fields)
        .map_err(|msg| (StatusCode::BAD_REQUEST, msg))?;

    let fields_json = sqlx::types::Json(new_fields);

    // Read the note's deck set up front (pool read; not part of the write unit).
    let deck_ids = if new_note_type_id != existing.note_type_id {
        Some(
            note_deck_ids(&state.db, note_id)
                .await
                .map_err(|s| (s, "Failed to read note decks".to_string()))?,
        )
    } else {
        None
    };

    // Update the note and, if the note type changed, re-sync its card rows,
    // atomically.
    let mut tx = crate::db::begin_immediate(&state.db).await.map_err(|_| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "Database error".to_string(),
        )
    })?;

    sqlx::query!(
        "UPDATE notes SET note_type_id = $1, fields_json = $2 WHERE id = $3",
        new_note_type_id,
        fields_json as _,
        note_id
    )
    .execute(&mut *tx)
    .await
    .map_err(|_| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "Database error".to_string(),
        )
    })?;

    // If the note type changed, re-sync card rows in every deck the note spans.
    if let Some(deck_ids) = deck_ids {
        for deck_id in deck_ids {
            sync_card_rows(&mut tx, note_id, deck_id, &nt)
                .await
                .map_err(|_| {
                    (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "Failed to update cards".to_string(),
                    )
                })?;
        }
    }

    tx.commit().await.map_err(|_| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "Database error".to_string(),
        )
    })?;

    let note = fetch_note_with_cards(&state.db, claims.sub, note_id)
        .await
        .map_err(|s| (s, "Failed to fetch updated note".to_string()))?;

    Ok(Json(note))
}

/// `DELETE /notes/{id}` — Delete a note and all its cards.
pub async fn delete_note(
    AuthUser(claims): AuthUser,
    State(state): State<AppState>,
    Path(note_id): Path<i64>,
) -> Result<Json<MessageResponse>, (StatusCode, &'static str)> {
    check_teacher_or_admin(&claims)?;
    check_note_authorization(&state.db, note_id, claims.school_id, &claims).await?;

    let result = sqlx::query!("DELETE FROM notes WHERE id = $1", note_id)
        .execute(&state.db)
        .await
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error"))?;

    if result.rows_affected() == 0 {
        return Err((StatusCode::NOT_FOUND, "Note not found"));
    }

    Ok(Json(MessageResponse {
        message: "Note deleted".to_string(),
    }))
}
