//! `.apkg` → Postgres mapping — stage 12, Phase 2.
//!
//! Consumes a [`Package`] parsed by [`crate::apkg::read_package`] and writes it
//! into Anjuman's schema: note types (+ `kind`), templates, the deck tree,
//! notes (+ `guid`, tags), cards, and media (bytes under `/data/media`). The
//! whole DB write is one transaction.
//!
//! Idempotent re-import:
//! - note types keyed by `(school_id, name)`,
//! - templates by `(note_type_id, ord)`,
//! - decks by `(school_id, title, parent_id, created_by)`,
//! - notes by `(note_type_id, guid)` (partial unique index),
//! - cards by `(note_id, template_id)` (unique index),
//! - media by `(school_id, original_name)`.
//!
//! Imported cards are **New**: no `student_card_states` rows are created, so the
//! scheduler treats them as new when a student first studies them.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, Transaction};

use crate::apkg::{NoteTypeKind, Package};

/// Options controlling an import.
#[derive(Debug, Clone)]
pub struct ImportOptions {
    pub school_id: i64,
    /// User id that owns the imported note types/decks (the deck owner).
    pub created_by: i64,
    /// Directory under which media bytes are written (`<dir>/<school>/<sha256>`).
    pub media_dir: PathBuf,
    /// Human-readable source name recorded in `import_batches`.
    pub source_name: String,
}

/// Result counts of an import run.
#[derive(Debug, Clone, Default)]
pub struct ImportSummary {
    pub note_types: usize,
    pub decks: usize,
    pub notes: usize,
    pub cards: usize,
    pub media: usize,
    pub tags: usize,
}

#[derive(Debug)]
pub enum ImportError {
    Sqlx(sqlx::Error),
    Io(std::io::Error),
    Zip(zip::result::ZipError),
}

impl std::fmt::Display for ImportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ImportError::Sqlx(e) => write!(f, "database error: {e}"),
            ImportError::Io(e) => write!(f, "io error: {e}"),
            ImportError::Zip(e) => write!(f, "zip error: {e}"),
        }
    }
}

impl std::error::Error for ImportError {}

impl From<sqlx::Error> for ImportError {
    fn from(e: sqlx::Error) -> Self {
        ImportError::Sqlx(e)
    }
}
impl From<std::io::Error> for ImportError {
    fn from(e: std::io::Error) -> Self {
        ImportError::Io(e)
    }
}
impl From<zip::result::ZipError> for ImportError {
    fn from(e: zip::result::ZipError) -> Self {
        ImportError::Zip(e)
    }
}

/// Import a parsed package into the database. Idempotent by the keys above.
pub async fn import_package(
    apkg_path: &Path,
    package: &Package,
    pool: &PgPool,
    opts: &ImportOptions,
) -> Result<ImportSummary, ImportError> {
    let mut tx = pool.begin().await?;
    let mut summary = ImportSummary::default();

    // --- note types + templates ---
    let mut nt_map: HashMap<i64, i64> = HashMap::new(); // anki mid -> note_types.id
    let mut field_names_by_mid: HashMap<i64, Vec<String>> = HashMap::new();
    let mut template_map: HashMap<(i64, i64), i64> = HashMap::new(); // (nt_id, ord) -> template id
    let mut nt_kind: HashMap<i64, NoteTypeKind> = HashMap::new();
    // For cloze note types: the single template used by every cloze card.
    let mut cloze_template: HashMap<i64, i64> = HashMap::new();

    for model in &package.note_types {
        let nt_id = upsert_note_type(&mut tx, opts, model, &mut field_names_by_mid).await?;
        nt_map.insert(model.id, nt_id);
        nt_kind.insert(nt_id, model.kind);

        let mut first_template: Option<i64> = None;
        for template in &model.templates {
            let tid = upsert_template(&mut tx, nt_id, template).await?;
            template_map.insert((nt_id, template.ord), tid);
            first_template.get_or_insert(tid);
        }
        if model.kind == NoteTypeKind::Cloze {
            if let Some(tid) = first_template {
                cloze_template.insert(nt_id, tid);
            }
        }
        summary.note_types += 1;
    }

    // --- deck tree (parents before children) ---
    let mut deck_map: HashMap<i64, i64> = HashMap::new(); // anki deck id -> decks.id
    let mut deck_by_full: HashMap<String, i64> = HashMap::new();
    let mut decks: Vec<&crate::apkg::Deck> = package.decks.iter().collect();
    decks.sort_by_key(|d| d.full_name.matches("::").count());

    for deck in decks {
        let (parent_full, title) = match deck.full_name.rsplit_once("::") {
            Some((parent, title)) => (Some(parent.to_string()), title.to_string()),
            None => (None, deck.full_name.clone()),
        };
        let parent_id = parent_full
            .as_ref()
            .and_then(|p| deck_by_full.get(p).copied());
        let deck_id = upsert_deck(&mut tx, opts, &title, parent_id).await?;
        deck_map.insert(deck.anki_id, deck_id);
        deck_by_full.insert(deck.full_name.clone(), deck_id);
        summary.decks += 1;
    }

    // --- notes (+ guid) and tags ---
    let mut note_map: HashMap<i64, i64> = HashMap::new(); // anki note id -> notes.id
    let mut note_nt: HashMap<i64, i64> = HashMap::new(); // anki note id -> nt id
    let mut tag_cache: HashMap<String, i64> = HashMap::new();

    for note in &package.notes {
        let Some(&nt_id) = nt_map.get(&note.mid) else {
            continue;
        };
        let field_names = field_names_by_mid
            .get(&note.mid)
            .cloned()
            .unwrap_or_default();
        let mut obj = Map::new();
        for (i, name) in field_names.iter().enumerate() {
            let value = note.fields.get(i).cloned().unwrap_or_default();
            obj.insert(name.clone(), Value::String(value));
        }
        let guid = if note.guid.trim().is_empty() {
            format!("anki-{}", note.anki_id)
        } else {
            note.guid.clone()
        };

        let note_id: i64 = sqlx::query_scalar(
            "INSERT INTO notes (note_type_id, fields_json, guid, created_at) \
             VALUES ($1, $2, $3, $4) \
             ON CONFLICT (note_type_id, guid) WHERE guid IS NOT NULL DO UPDATE SET \
                 fields_json = EXCLUDED.fields_json, \
                 created_at = EXCLUDED.created_at \
             RETURNING id",
        )
        .bind(nt_id)
        .bind(sqlx::types::Json(Value::Object(obj)))
        .bind(&guid)
        .bind(note.created_at)
        .fetch_one(&mut *tx)
        .await?;
        note_map.insert(note.anki_id, note_id);
        note_nt.insert(note.anki_id, nt_id);
        summary.notes += 1;

        for tag in &note.tags {
            let tag = tag.trim();
            if tag.is_empty() {
                continue;
            }
            let tag_id = match tag_cache.get(tag) {
                Some(id) => *id,
                None => {
                    let id: i64 = sqlx::query_scalar(
                        "INSERT INTO tags (name) VALUES ($1) \
                         ON CONFLICT (name) DO UPDATE SET name = EXCLUDED.name RETURNING id",
                    )
                    .bind(tag)
                    .fetch_one(&mut *tx)
                    .await?;
                    tag_cache.insert(tag.to_string(), id);
                    id
                }
            };
            sqlx::query(
                "INSERT INTO note_tags (note_id, tag_id) VALUES ($1, $2) ON CONFLICT DO NOTHING",
            )
            .bind(note_id)
            .bind(tag_id)
            .execute(&mut *tx)
            .await?;
        }
    }
    summary.tags = tag_cache.len();

    // --- cards (New: no student_card_states rows) ---
    for card in &package.cards {
        let (Some(&note_id), Some(&nt_id), Some(&deck_id)) = (
            note_map.get(&card.nid),
            note_nt.get(&card.nid),
            deck_map.get(&card.did),
        ) else {
            continue;
        };

        // Standard note types: `ord` is the template index. Cloze note types
        // reuse one template; Anki's `ord` is the cloze ordinal, stored in
        // `cloze_ord`.
        let (template_id, cloze_ord) = match nt_kind.get(&nt_id) {
            Some(NoteTypeKind::Cloze) => match cloze_template.get(&nt_id) {
                Some(&tid) => (tid, card.ord),
                None => continue,
            },
            _ => match template_map.get(&(nt_id, card.ord)) {
                Some(&tid) => (tid, 0),
                None => continue,
            },
        };

        sqlx::query(
            "INSERT INTO cards (note_id, deck_id, template_id, cloze_ord, created_at) \
             VALUES ($1, $2, $3, $4, $5) \
             ON CONFLICT (note_id, template_id, cloze_ord) DO UPDATE SET deck_id = EXCLUDED.deck_id",
        )
        .bind(note_id)
        .bind(deck_id)
        .bind(template_id)
        .bind(cloze_ord)
        .bind(card.created_at)
        .execute(&mut *tx)
        .await?;
        summary.cards += 1;
    }

    // --- media bytes to disk + rows ---
    if !package.media.is_empty() {
        std::fs::create_dir_all(&opts.media_dir)?;
        let file = std::fs::File::open(apkg_path)?;
        let mut zip = zip::ZipArchive::new(file)?;
        for m in &package.media {
            let mut entry = match zip.by_name(&m.entry_name) {
                Ok(e) => e,
                Err(_) => continue,
            };
            let mut bytes = Vec::with_capacity(m.size as usize);
            entry.read_to_end(&mut bytes)?;

            let sha = sha256_hex(&bytes);
            let storage_path = format!("{}/{}", opts.school_id, sha);
            let dest = opts.media_dir.join(&storage_path);
            if !dest.exists() {
                if let Some(parent) = dest.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                std::fs::write(&dest, &bytes)?;
            }

            sqlx::query(
                "INSERT INTO media (school_id, original_name, mime, size, sha256, storage_path) \
                 VALUES ($1, $2, $3, $4, $5, $6) \
                 ON CONFLICT (school_id, original_name) DO UPDATE SET \
                     mime = EXCLUDED.mime, size = EXCLUDED.size, \
                     sha256 = EXCLUDED.sha256, storage_path = EXCLUDED.storage_path",
            )
            .bind(opts.school_id)
            .bind(&m.original_name)
            .bind(mime_for(&m.original_name))
            .bind(bytes.len() as i64)
            .bind(&sha)
            .bind(&storage_path)
            .execute(&mut *tx)
            .await?;
            summary.media += 1;
        }
    }

    // --- provenance ---
    sqlx::query(
        "INSERT INTO import_batches \
             (school_id, imported_by, source_name, note_count, card_count, media_count) \
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(opts.school_id)
    .bind(opts.created_by)
    .bind(&opts.source_name)
    .bind(summary.notes as i64)
    .bind(summary.cards as i64)
    .bind(summary.media as i64)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(summary)
}

async fn upsert_note_type(
    tx: &mut Transaction<'_, Postgres>,
    opts: &ImportOptions,
    model: &crate::apkg::Model,
    field_names_by_mid: &mut HashMap<i64, Vec<String>>,
) -> Result<i64, ImportError> {
    let field_names = json!(model.field_names);
    let sort_field = model.sort_field();
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO note_types (school_id, name, field_names, sort_field, created_by, styling, kind) \
         VALUES ($1, $2, $3, $4, $5, $6, $7::text::note_type_kind) \
         ON CONFLICT (school_id, name) DO UPDATE SET \
             field_names = EXCLUDED.field_names, \
             sort_field = EXCLUDED.sort_field, \
             styling = EXCLUDED.styling, \
             kind = EXCLUDED.kind \
         RETURNING id",
    )
    .bind(opts.school_id)
    .bind(&model.name)
    .bind(sqlx::types::Json(field_names))
    .bind(&sort_field)
    .bind(opts.created_by)
    .bind(&model.css)
    .bind(model.kind.as_str())
    .fetch_one(&mut **tx)
    .await?;
    field_names_by_mid.insert(model.id, model.field_names.clone());
    Ok(id)
}

async fn upsert_template(
    tx: &mut Transaction<'_, Postgres>,
    nt_id: i64,
    template: &crate::apkg::Template,
) -> Result<i64, ImportError> {
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO note_type_templates (note_type_id, ord, name, front_pattern, back_pattern) \
         VALUES ($1, $2, $3, $4, $5) \
         ON CONFLICT (note_type_id, ord) DO UPDATE SET \
             name = EXCLUDED.name, \
             front_pattern = EXCLUDED.front_pattern, \
             back_pattern = EXCLUDED.back_pattern \
         RETURNING id",
    )
    .bind(nt_id)
    .bind(template.ord)
    .bind(&template.name)
    .bind(&template.qfmt)
    .bind(&template.afmt)
    .fetch_one(&mut **tx)
    .await?;
    Ok(id)
}

async fn upsert_deck(
    tx: &mut Transaction<'_, Postgres>,
    opts: &ImportOptions,
    title: &str,
    parent_id: Option<i64>,
) -> Result<i64, ImportError> {
    let existing: Option<i64> = sqlx::query_scalar(
        "SELECT id FROM decks \
         WHERE school_id = $1 AND title = $2 AND created_by = $3 \
           AND parent_id IS NOT DISTINCT FROM $4 \
         ORDER BY id LIMIT 1",
    )
    .bind(opts.school_id)
    .bind(title)
    .bind(opts.created_by)
    .bind(parent_id)
    .fetch_optional(&mut **tx)
    .await?;

    if let Some(id) = existing {
        return Ok(id);
    }

    let id: i64 = sqlx::query_scalar(
        "INSERT INTO decks (school_id, title, created_by, parent_id) \
         VALUES ($1, $2, $3, $4) RETURNING id",
    )
    .bind(opts.school_id)
    .bind(title)
    .bind(opts.created_by)
    .bind(parent_id)
    .fetch_one(&mut **tx)
    .await?;
    Ok(id)
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn mime_for(name: &str) -> &'static str {
    let ext = name
        .rsplit('.')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "bmp" => "image/bmp",
        "mp3" => "audio/mpeg",
        "ogg" | "oga" => "audio/ogg",
        "wav" => "audio/wav",
        "m4a" => "audio/mp4",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        _ => "application/octet-stream",
    }
}
