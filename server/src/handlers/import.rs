// Anki `.apkg` import endpoint — stage 12, Phase 8 (core surface).
//
//   POST /import?filename=<name>   body: raw `.apkg` bytes
//
// Transport decision (mirrors the plan): a single synchronous request with the
// whole package as the raw body (`application/octet-stream`), rather than
// multipart — the Rust core owns HTTP and `crux_http` has no multipart encoder,
// so a raw body is the simplest thing that works end to end.
//
// The package's top-level decks are created fresh in the caller's school,
// owned by the caller. Re-importing by the same user is content-idempotent
// (keyed by GUID / template ordinal / media name), so it updates rather than
// duplicating.
//
// Returns both the written row counts and the package's parsed feature report
// so the shell can render a rich "what was imported" dialog.

use axum::{
    body::Bytes,
    extract::{Query, State},
    http::StatusCode,
    Json,
};
use serde::Deserialize;

use anjuman_contracts::import::{
    ImportDeckResponse, ImportMediaRefsResponse, ImportNoteTypeResponse, ImportReportResponse,
    ImportSummaryResponse, ImportTokensResponse,
};

use crate::{apkg, apkg_import, apkg_import::ImportOptions, auth::AuthUser, media, state::AppState};

/// Query parameters for `POST /import`.
#[derive(Debug, Deserialize)]
pub struct ImportQuery {
    /// Original filename, recorded as the import's provenance source.
    pub filename: Option<String>,
}

/// A temporary on-disk copy of the uploaded package, removed on drop (including
/// early-error returns), since the parser/importer both operate on a path.
struct TempUpload(std::path::PathBuf);

impl Drop for TempUpload {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn temp_upload_path() -> std::path::PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!(
        "anjuman_upload_{}_{nanos}.apkg",
        std::process::id()
    ))
}

/// Keep only the final path component of the client-supplied filename so it is
/// safe to record as a provenance string (never used as a filesystem path).
fn sanitize_filename(raw: Option<&str>) -> String {
    let name = raw
        .and_then(|f| f.rsplit(['/', '\\']).next())
        .map(str::trim)
        .filter(|f| !f.is_empty())
        .unwrap_or("upload.apkg");
    name.chars().filter(|c| !c.is_control()).collect()
}

pub async fn import_deck(
    State(state): State<AppState>,
    AuthUser(claims): AuthUser,
    Query(query): Query<ImportQuery>,
    body: Bytes,
) -> Result<Json<ImportDeckResponse>, (StatusCode, String)> {
    crate::permissions::require_teacher_or_admin(
        &claims,
        "Only teachers and admins can import decks",
    )
    .map_err(|(status, message)| (status, message.to_string()))?;

    if body.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "Empty upload".to_string()));
    }

    // Stage the bytes where the existing parser/importer expect a path.
    let path = temp_upload_path();
    std::fs::write(&path, &body)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("write upload: {e}")))?;
    let _upload = TempUpload(path.clone());

    let report = apkg::parse_apkg(&path)
        .map_err(|e| (StatusCode::BAD_REQUEST, format!("parse package: {e}")))?;
    let package = apkg::read_package(&path)
        .map_err(|e| (StatusCode::BAD_REQUEST, format!("read package: {e}")))?;

    let opts = ImportOptions {
        school_id: claims.school_id,
        created_by: claims.sub,
        media_dir: media::media_dir(),
        source_name: sanitize_filename(query.filename.as_deref()),
    };

    let summary = apkg_import::import_package(&path, &package, &state.db, &opts)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("import: {e}")))?;

    Ok(Json(ImportDeckResponse {
        summary: ImportSummaryResponse {
            note_types: summary.note_types as i64,
            decks: summary.decks as i64,
            notes: summary.notes as i64,
            cards: summary.cards as i64,
            media: summary.media as i64,
            tags: summary.tags as i64,
        },
        report: ImportReportResponse {
            container: report.container,
            notes: report.notes,
            cards: report.cards,
            revlog: report.revlog,
            decks: report.decks,
            media_files: report.media_files,
            media_bytes: report.media_bytes as i64,
            note_types: report
                .note_types
                .into_iter()
                .map(|nt| ImportNoteTypeResponse {
                    name: nt.name,
                    kind: nt.kind.as_str().to_string(),
                    field_count: nt.field_count as i64,
                    template_count: nt.template_count as i64,
                })
                .collect(),
            tokens: ImportTokensResponse {
                fields: report.tokens.fields.into_iter().collect(),
                special_fields: report.tokens.special_fields.into_iter().collect(),
                filters: report.tokens.filters.into_iter().collect(),
                conditionals: report.tokens.conditionals as i64,
                replacements: report.tokens.replacements as i64,
            },
            media_refs: ImportMediaRefsResponse {
                images: report.media_refs.images,
                sounds: report.media_refs.sounds,
                latex: report.media_refs.latex,
                notes_with_images: report.media_refs.notes_with_images,
            },
        },
    }))
}
