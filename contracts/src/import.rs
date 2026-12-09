//! Anki `.apkg` import DTOs (stage 12, Phase 8 core surface).
//!
//! `POST /import` takes a raw `.apkg` body (see the plan: raw-body upload, one
//! synchronous request) and returns both what was written ([`ImportSummaryResponse`])
//! and the package's parsed feature report ([`ImportReportResponse`]) so the shell
//! can present a rich "what was imported" dialog.

use serde::{Deserialize, Serialize};

/// Row counts written by an import run.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ImportSummaryResponse {
    pub note_types: i64,
    pub decks: i64,
    pub notes: i64,
    pub cards: i64,
    pub media: i64,
    pub tags: i64,
}

/// One note type in the imported package.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ImportNoteTypeResponse {
    pub name: String,
    /// `"standard"` or `"cloze"`.
    pub kind: String,
    pub field_count: i64,
    pub template_count: i64,
}

/// Template tokens discovered across the package (the dry-run report).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ImportTokensResponse {
    pub fields: Vec<String>,
    pub special_fields: Vec<String>,
    pub filters: Vec<String>,
    pub conditionals: i64,
    pub replacements: i64,
}

/// Inline media references found in note fields.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ImportMediaRefsResponse {
    pub images: i64,
    pub sounds: i64,
    pub latex: i64,
    pub notes_with_images: i64,
}

/// The package's parsed feature report — what the `.apkg` *contains* (before
/// writing), independent of the row counts actually written.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ImportReportResponse {
    /// The collection container found (`collection.anki21` / `collection.anki2`).
    pub container: String,
    pub notes: i64,
    pub cards: i64,
    pub revlog: i64,
    pub decks: i64,
    pub media_files: i64,
    pub media_bytes: i64,
    pub note_types: Vec<ImportNoteTypeResponse>,
    pub tokens: ImportTokensResponse,
    pub media_refs: ImportMediaRefsResponse,
}

/// Response of `POST /import`: the run summary plus the package feature report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ImportDeckResponse {
    pub summary: ImportSummaryResponse,
    pub report: ImportReportResponse,
}
