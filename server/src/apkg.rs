//! Anki `.apkg` parser — stage 12, Phases 1–2.
//!
//! [`read_package`] reads an Anki package (a zip containing an SQLite
//! collection) into an in-memory [`Package`] without touching the database.
//! [`parse_apkg`] / [`format_report`] are the Phase 1 dry-run feature report;
//! [`crate::apkg_import`] maps a [`Package`] into Postgres (Phase 2).
//!
//! The sample target deck (`decks/!Spranki Clinical V1 12.9.25.apkg`) is
//! gitignored; tests build tiny synthetic `.apkg` fixtures instead.

use std::collections::{BTreeSet, HashMap};
use std::io::Read;
use std::path::Path;

use chrono::{DateTime, Utc};
use serde_json::Value;

/// A note type's card-generation kind (Anki `model.type`: 0 = standard,
/// 1 = cloze).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoteTypeKind {
    Standard,
    Cloze,
}

impl NoteTypeKind {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            NoteTypeKind::Standard => "standard",
            NoteTypeKind::Cloze => "cloze",
        }
    }
}

/// One card template of a note type.
#[derive(Debug, Clone)]
pub struct Template {
    pub ord: i64,
    pub name: String,
    pub qfmt: String,
    pub afmt: String,
}

/// A parsed note type (Anki "model").
#[derive(Debug, Clone)]
pub struct Model {
    pub id: i64,
    pub name: String,
    pub kind: NoteTypeKind,
    /// Field names in display/sort order.
    pub field_names: Vec<String>,
    /// Index of the sort field within `field_names`.
    pub sort_field_index: usize,
    /// The shared styling (CSS) block.
    pub css: String,
    pub templates: Vec<Template>,
}

impl Model {
    #[must_use]
    pub fn sort_field(&self) -> String {
        self.field_names
            .get(self.sort_field_index)
            .cloned()
            .unwrap_or_default()
    }
}

/// A parsed deck (full `Parent::Child` name).
#[derive(Debug, Clone)]
pub struct Deck {
    pub anki_id: i64,
    pub full_name: String,
    /// Anki deck-options preset id (ignored on import for now).
    pub conf: Option<i64>,
}

/// One note from the package.
#[derive(Debug, Clone)]
pub struct Note {
    pub anki_id: i64,
    pub guid: String,
    pub mid: i64,
    /// Raw field values, in the note type's field order.
    pub fields: Vec<String>,
    pub tags: Vec<String>,
    pub created_at: DateTime<Utc>,
}

/// One card from the package.
#[derive(Debug, Clone)]
pub struct Card {
    pub anki_id: i64,
    pub nid: i64,
    pub did: i64,
    pub ord: i64,
    pub created_at: DateTime<Utc>,
}

/// One media file entry (bytes are streamed from the zip during import).
#[derive(Debug, Clone)]
pub struct MediaFile {
    pub entry_name: String,
    pub original_name: String,
    pub size: u64,
}

/// All parsed contents of an `.apkg` (no database writes).
#[derive(Debug, Clone)]
pub struct Package {
    pub container: String,
    pub note_types: Vec<Model>,
    pub decks: Vec<Deck>,
    pub notes: Vec<Note>,
    pub cards: Vec<Card>,
    pub media: Vec<MediaFile>,
    pub revlog_count: i64,
    pub media_refs: MediaRefs,
}

/// Distinct template tokens seen across all note types.
#[derive(Debug, Clone, Default)]
pub struct TokenReport {
    pub fields: BTreeSet<String>,
    pub special_fields: BTreeSet<String>,
    pub filters: BTreeSet<String>,
    pub conditionals: usize,
    pub replacements: usize,
}

/// Media references found inline in note fields.
#[derive(Debug, Clone, Default)]
pub struct MediaRefs {
    pub notes_with_images: i64,
    pub images: i64,
    pub sounds: i64,
    pub latex: i64,
}

/// A note type summary for the report.
#[derive(Debug, Clone)]
pub struct NoteTypeInfo {
    pub id: i64,
    pub name: String,
    pub kind: NoteTypeKind,
    pub field_count: usize,
    pub template_count: usize,
}

/// The parsed feature report (no data is imported).
#[derive(Debug, Clone)]
pub struct ApkgReport {
    pub container: String,
    pub notes: i64,
    pub cards: i64,
    pub revlog: i64,
    pub decks: i64,
    pub note_types: Vec<NoteTypeInfo>,
    pub tokens: TokenReport,
    pub media_files: i64,
    pub media_bytes: u64,
    pub media_refs: MediaRefs,
}

#[derive(Debug)]
pub enum ApkgError {
    Io(std::io::Error),
    Zip(zip::result::ZipError),
    Sqlite(rusqlite::Error),
    Json(serde_json::Error),
    Unsupported(String),
    MissingCollection,
}

impl std::fmt::Display for ApkgError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ApkgError::Io(e) => write!(f, "io error: {e}"),
            ApkgError::Zip(e) => write!(f, "zip error: {e}"),
            ApkgError::Sqlite(e) => write!(f, "sqlite error: {e}"),
            ApkgError::Json(e) => write!(f, "json error: {e}"),
            ApkgError::Unsupported(s) => write!(f, "unsupported package: {s}"),
            ApkgError::MissingCollection => {
                write!(f, "no collection.anki21 / collection.anki2 in package")
            }
        }
    }
}

impl std::error::Error for ApkgError {}

impl From<std::io::Error> for ApkgError {
    fn from(e: std::io::Error) -> Self {
        ApkgError::Io(e)
    }
}
impl From<zip::result::ZipError> for ApkgError {
    fn from(e: zip::result::ZipError) -> Self {
        ApkgError::Zip(e)
    }
}
impl From<rusqlite::Error> for ApkgError {
    fn from(e: rusqlite::Error) -> Self {
        ApkgError::Sqlite(e)
    }
}
impl From<serde_json::Error> for ApkgError {
    fn from(e: serde_json::Error) -> Self {
        ApkgError::Json(e)
    }
}

fn unique_temp_path(ext: &str) -> std::path::PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!("anjuman_apkg_{}_{nanos}.{ext}", std::process::id()))
}

fn anki_timestamp(id: i64) -> DateTime<Utc> {
    DateTime::<Utc>::from_timestamp_millis(id).unwrap_or_else(Utc::now)
}

/// Read an `.apkg` into an in-memory [`Package`]. Reads only; never writes.
pub fn read_package(path: &Path) -> Result<Package, ApkgError> {
    let file = std::fs::File::open(path)?;
    let mut zip = zip::ZipArchive::new(file)?;

    let mut names: Vec<String> = Vec::with_capacity(zip.len());
    for i in 0..zip.len() {
        if let Ok(entry) = zip.by_index(i) {
            names.push(entry.name().to_string());
        }
    }
    let has = |n: &str| names.iter().any(|x| x == n);
    let container = if has("collection.anki21") {
        "collection.anki21"
    } else if has("collection.anki2") {
        "collection.anki2"
    } else if has("collection.anki21b") {
        return Err(ApkgError::Unsupported(
            "collection.anki21b (zstd + protobuf) is not supported yet".to_string(),
        ));
    } else {
        return Err(ApkgError::MissingCollection);
    }
    .to_string();

    let db_path = unique_temp_path("sqlite");
    {
        let mut entry = zip.by_name(&container)?;
        let mut out = std::fs::File::create(&db_path)?;
        std::io::copy(&mut entry, &mut out)?;
    }

    let parsed = read_collection(&db_path);
    let _ = std::fs::remove_file(&db_path);
    let mut package = parsed?;
    package.container = container;

    // Media manifest: JSON `{zip_entry_name: original_name}`.
    let manifest = read_media_manifest(&mut zip).unwrap_or_default();
    let mut media = Vec::with_capacity(manifest.len());
    for (entry_name, original_name) in manifest {
        let size = zip
            .by_name(&entry_name)
            .map(|f| f.size())
            .unwrap_or_default();
        media.push(MediaFile {
            entry_name,
            original_name,
            size,
        });
    }
    media.sort_by(|a, b| a.original_name.cmp(&b.original_name));
    package.media = media;
    package.media_refs = scan_media_refs(&package.notes);

    Ok(package)
}

fn read_media_manifest<R: Read + std::io::Seek>(
    zip: &mut zip::ZipArchive<R>,
) -> Result<HashMap<String, String>, ApkgError> {
    match zip.by_name("media") {
        Ok(mut f) => {
            let mut s = String::new();
            f.read_to_string(&mut s)?;
            if s.trim().is_empty() {
                Ok(HashMap::new())
            } else {
                Ok(serde_json::from_str(&s)?)
            }
        }
        Err(zip::result::ZipError::FileNotFound) => Ok(HashMap::new()),
        Err(e) => Err(ApkgError::Zip(e)),
    }
}

fn read_collection(db_path: &Path) -> Result<Package, ApkgError> {
    let conn = rusqlite::Connection::open(db_path)?;

    let count = |table: &str| -> i64 {
        conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
            .unwrap_or(0)
    };
    let revlog_count = count("revlog");

    let (models_json, decks_json): (String, String) = conn
        .query_row("SELECT models, decks FROM col LIMIT 1", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap_or_default();

    let note_types = parse_models(&models_json);
    let decks = parse_decks(&decks_json);
    let notes = read_notes(&conn)?;
    let cards = read_cards(&conn)?;

    Ok(Package {
        container: String::new(),
        note_types,
        decks,
        notes,
        cards,
        media: Vec::new(),
        revlog_count,
        media_refs: MediaRefs::default(),
    })
}

fn parse_models(models_json: &str) -> Vec<Model> {
    let value: Value = serde_json::from_str(models_json).unwrap_or(Value::Null);
    let Some(models) = value.as_object() else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(models.len());
    for model in models.values() {
        let id = model.get("id").and_then(Value::as_i64).unwrap_or(0);
        let name = model
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let kind = match model.get("type").and_then(Value::as_i64).unwrap_or(0) {
            1 => NoteTypeKind::Cloze,
            _ => NoteTypeKind::Standard,
        };
        let field_names: Vec<String> = model
            .get("flds")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .map(|f| f.get("name").and_then(Value::as_str).unwrap_or("").to_string())
                    .collect()
            })
            .unwrap_or_default();
        let sort_field_index = model
            .get("sortf")
            .and_then(Value::as_i64)
            .unwrap_or(0)
            .max(0) as usize;
        let css = model
            .get("css")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let mut templates: Vec<Template> = model
            .get("tmpls")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .enumerate()
                    .map(|(idx, t)| Template {
                        ord: t.get("ord").and_then(Value::as_i64).unwrap_or(idx as i64),
                        name: t.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
                        qfmt: t.get("qfmt").and_then(Value::as_str).unwrap_or("").to_string(),
                        afmt: t.get("afmt").and_then(Value::as_str).unwrap_or("").to_string(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        templates.sort_by_key(|t| t.ord);

        out.push(Model {
            id,
            name,
            kind,
            field_names,
            sort_field_index,
            css,
            templates,
        });
    }
    out.sort_by_key(|m| m.id);
    out
}

fn parse_decks(decks_json: &str) -> Vec<Deck> {
    let value: Value = serde_json::from_str(decks_json).unwrap_or(Value::Null);
    let Some(decks) = value.as_object() else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(decks.len());
    for (key, deck) in decks {
        let anki_id = deck
            .get("id")
            .and_then(Value::as_i64)
            .or_else(|| key.parse().ok())
            .unwrap_or(0);
        let full_name = deck
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if full_name.is_empty() {
            continue;
        }
        let conf = deck.get("conf").and_then(Value::as_i64);
        out.push(Deck {
            anki_id,
            full_name,
            conf,
        });
    }
    out.sort_by(|a, b| a.full_name.cmp(&b.full_name));
    out
}

fn read_notes(conn: &rusqlite::Connection) -> Result<Vec<Note>, ApkgError> {
    let mut stmt = conn.prepare("SELECT id, guid, mid, flds, tags FROM notes")?;
    let mut rows = stmt.query([])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        let anki_id: i64 = row.get(0).unwrap_or(0);
        let guid: String = row.get(1).unwrap_or_default();
        let mid: i64 = row.get(2).unwrap_or(0);
        let flds: String = row.get(3).unwrap_or_default();
        let tags: String = row.get(4).unwrap_or_default();
        out.push(Note {
            anki_id,
            guid,
            mid,
            fields: flds.split('\u{1f}').map(str::to_string).collect(),
            tags: tags.split_whitespace().map(str::to_string).collect(),
            created_at: anki_timestamp(anki_id),
        });
    }
    Ok(out)
}

fn read_cards(conn: &rusqlite::Connection) -> Result<Vec<Card>, ApkgError> {
    // `did`/`odid`: use the current deck (odid is only set on filtered decks).
    let mut stmt = conn.prepare("SELECT id, nid, did, ord FROM cards")?;
    let mut rows = stmt.query([])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        let anki_id: i64 = row.get(0).unwrap_or(0);
        out.push(Card {
            anki_id,
            nid: row.get(1).unwrap_or(0),
            did: row.get(2).unwrap_or(0),
            ord: row.get(3).unwrap_or(0),
            created_at: anki_timestamp(anki_id),
        });
    }
    Ok(out)
}

fn scan_media_refs(notes: &[Note]) -> MediaRefs {
    let mut refs = MediaRefs::default();
    for note in notes {
        let mut images = 0i64;
        for field in &note.fields {
            let lower = field.to_ascii_lowercase();
            images += lower.matches("<img").count() as i64;
            refs.sounds += lower.matches("[sound:").count() as i64;
            refs.latex +=
                lower.matches("[latex]").count() as i64 + lower.matches("$$").count() as i64;
        }
        if images > 0 {
            refs.notes_with_images += 1;
        }
        refs.images += images;
    }
    refs
}

fn is_special_field(key: &str) -> bool {
    matches!(
        key,
        "FrontSide" | "Tags" | "Type" | "Deck" | "Subdeck" | "Card" | "CardFlag"
    ) || (key
        .strip_prefix('c')
        .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())))
}

fn scan_tokens(template: &str, out: &mut TokenReport) {
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            break;
        };
        let inner = after[..end].trim();
        rest = &after[end + 2..];
        if inner.is_empty() {
            continue;
        }
        if let Some(key) = inner
            .strip_prefix('#')
            .or_else(|| inner.strip_prefix('^'))
            .map(str::trim)
        {
            out.conditionals += 1;
            classify_key(key, out);
            continue;
        }
        if inner.starts_with('/') {
            continue;
        }
        let mut parts: Vec<&str> = inner.split(':').collect();
        let key = parts.pop().unwrap_or("").trim();
        for filter in &parts {
            let filter = filter.trim();
            if !filter.is_empty() {
                out.filters.insert(filter.to_string());
            }
        }
        out.replacements += 1;
        classify_key(key, out);
    }
}

fn classify_key(key: &str, out: &mut TokenReport) {
    if key.is_empty() {
        return;
    }
    if is_special_field(key) {
        out.special_fields.insert(key.to_string());
    } else {
        out.fields.insert(key.to_string());
    }
}

/// Build the Phase 1 feature report from a [`Package`].
#[must_use]
pub fn report(package: &Package) -> ApkgReport {
    let mut tokens = TokenReport::default();
    for model in &package.note_types {
        for template in &model.templates {
            scan_tokens(&template.qfmt, &mut tokens);
            scan_tokens(&template.afmt, &mut tokens);
        }
    }
    let note_types = package
        .note_types
        .iter()
        .map(|m| NoteTypeInfo {
            id: m.id,
            name: m.name.clone(),
            kind: m.kind,
            field_count: m.field_names.len(),
            template_count: m.templates.len(),
        })
        .collect();
    let media_bytes = package.media.iter().map(|m| m.size).sum();
    ApkgReport {
        container: package.container.clone(),
        notes: package.notes.len() as i64,
        cards: package.cards.len() as i64,
        revlog: package.revlog_count,
        decks: package.decks.len() as i64,
        note_types,
        tokens,
        media_files: package.media.len() as i64,
        media_bytes,
        media_refs: package.media_refs.clone(),
    }
}

/// Parse an `.apkg` and return a feature report. Reads only; never writes.
pub fn parse_apkg(path: &Path) -> Result<ApkgReport, ApkgError> {
    read_package(path).map(|p| report(&p))
}

/// Render a human-readable feature report.
#[must_use]
pub fn format_report(report: &ApkgReport) -> String {
    let cloze = report
        .note_types
        .iter()
        .filter(|n| n.kind == NoteTypeKind::Cloze)
        .count();
    let mut out = String::new();
    out.push_str("Anki .apkg feature report\n");
    out.push_str("=========================\n");
    out.push_str(&format!("container:   {}\n", report.container));
    out.push_str(&format!("notes:       {}\n", report.notes));
    out.push_str(&format!("cards:       {}\n", report.cards));
    out.push_str(&format!("revlog rows: {}\n", report.revlog));
    out.push_str(&format!("decks:       {}\n", report.decks));
    out.push_str(&format!(
        "media:       {} files, {} bytes\n",
        report.media_files, report.media_bytes
    ));
    out.push_str(&format!(
        "note types:  {} ({} cloze, {} standard)\n",
        report.note_types.len(),
        cloze,
        report.note_types.len() - cloze
    ));
    for nt in &report.note_types {
        out.push_str(&format!(
            "  - #{} {} [{}] — {} fields, {} templates\n",
            nt.id,
            nt.name,
            nt.kind.as_str(),
            nt.field_count,
            nt.template_count
        ));
    }
    out.push_str(&format!(
        "templates:   {} replacements, {} conditionals\n",
        report.tokens.replacements, report.tokens.conditionals
    ));
    out.push_str(&format!(
        "fields:      {}\n",
        join_or_none(&report.tokens.fields)
    ));
    out.push_str(&format!(
        "special:     {}\n",
        join_or_none(&report.tokens.special_fields)
    ));
    out.push_str(&format!(
        "filters:     {}\n",
        join_or_none(&report.tokens.filters)
    ));
    out.push_str(&format!(
        "media refs:  {} images in {} notes, {} sounds, {} latex\n",
        report.media_refs.images,
        report.media_refs.notes_with_images,
        report.media_refs.sounds,
        report.media_refs.latex
    ));
    out
}

fn join_or_none(set: &BTreeSet<String>) -> String {
    if set.is_empty() {
        "(none)".to_string()
    } else {
        set.iter().cloned().collect::<Vec<_>>().join(", ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// Build a minimal `.apkg` (zip + SQLite collection) and parse it.
    fn build_fixture() -> (std::path::PathBuf, std::path::PathBuf) {
        let db_path = unique_temp_path("fixture_sqlite");
        {
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "CREATE TABLE col (id INTEGER PRIMARY KEY, models TEXT, decks TEXT);
                 CREATE TABLE notes (id INTEGER PRIMARY KEY, guid TEXT, mid INTEGER, flds TEXT, tags TEXT);
                 CREATE TABLE cards (id INTEGER PRIMARY KEY, nid INTEGER, did INTEGER, ord INTEGER);
                 CREATE TABLE revlog (id INTEGER PRIMARY KEY, cid INTEGER);",
            )
            .unwrap();
            let models = r#"{
                "10": {"id":10,"name":"Basic","type":0,"sortf":0,
                       "flds":[{"name":"Front"},{"name":"Back"}],
                       "css":".card {}",
                       "tmpls":[{"ord":0,"name":"Card 1","qfmt":"{{Front}}","afmt":"{{FrontSide}}<hr>{{Back}}"}]},
                "11": {"id":11,"name":"Cloze","type":1,"sortf":0,
                       "flds":[{"name":"Text"}],
                       "css":".card {}",
                       "tmpls":[{"ord":0,"name":"Cloze","qfmt":"{{cloze:Text}}","afmt":"{{cloze:Text}}"}]}
            }"#;
            let decks = r#"{"1":{"id":1,"name":"Default"}}"#;
            conn.execute(
                "INSERT INTO col (id, models, decks) VALUES (1, ?1, ?2)",
                rusqlite::params![models, decks],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO notes (id, guid, mid, flds, tags) VALUES (1, 'g1', 10, 'front\u{1f}back with <img src=\"a.png\">', 'bio cells')",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO cards (id, nid, did, ord) VALUES (1, 1, 1, 0)",
                [],
            )
            .unwrap();
        }
        let db_bytes = std::fs::read(&db_path).unwrap();

        let apkg_path = unique_temp_path("apkg");
        {
            let f = std::fs::File::create(&apkg_path).unwrap();
            let mut zip = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            zip.start_file("collection.anki21", opts).unwrap();
            zip.write_all(&db_bytes).unwrap();
            zip.start_file("media", opts).unwrap();
            zip.write_all(br#"{"0":"a.png"}"#).unwrap();
            zip.start_file("0", opts).unwrap();
            zip.write_all(b"PNGDATA").unwrap();
            zip.finish().unwrap();
        }
        (apkg_path, db_path)
    }

    #[test]
    fn parses_counts_kinds_and_tokens() {
        let (apkg, db) = build_fixture();
        let report = parse_apkg(&apkg).expect("parse");

        assert_eq!(report.container, "collection.anki21");
        assert_eq!(report.notes, 1);
        assert_eq!(report.cards, 1);
        assert_eq!(report.revlog, 0);
        assert_eq!(report.decks, 1);
        assert_eq!(report.media_files, 1);
        assert_eq!(report.media_bytes, b"PNGDATA".len() as u64);

        assert_eq!(report.note_types.len(), 2);
        let cloze: Vec<_> = report
            .note_types
            .iter()
            .filter(|n| n.kind == NoteTypeKind::Cloze)
            .collect();
        assert_eq!(cloze.len(), 1);
        assert_eq!(cloze[0].name, "Cloze");

        assert!(report.tokens.filters.contains("cloze"));
        assert!(report.tokens.special_fields.contains("FrontSide"));
        assert!(report.tokens.fields.contains("Front"));
        assert!(report.tokens.fields.contains("Text"));
        assert_eq!(report.media_refs.images, 1);
        assert_eq!(report.media_refs.notes_with_images, 1);

        let _ = std::fs::remove_file(&apkg);
        let _ = std::fs::remove_file(&db);
    }

    #[test]
    fn reads_note_rows() {
        let (apkg, db) = build_fixture();
        let package = read_package(&apkg).expect("read");
        assert_eq!(package.notes.len(), 1);
        let note = &package.notes[0];
        assert_eq!(note.guid, "g1");
        assert_eq!(note.mid, 10);
        assert_eq!(note.fields[0], "front");
        assert_eq!(note.tags, vec!["bio".to_string(), "cells".to_string()]);
        assert_eq!(package.cards.len(), 1);
        assert_eq!(package.cards[0].ord, 0);
        assert_eq!(package.decks[0].full_name, "Default");
        assert_eq!(package.note_types.len(), 2);
        let _ = std::fs::remove_file(&apkg);
        let _ = std::fs::remove_file(&db);
    }

    #[test]
    fn scan_tokens_handles_conditionals_and_chains() {
        let mut t = TokenReport::default();
        scan_tokens(
            "{{#Personal Notes}}x{{/Personal Notes}}{{^Extra}}{{edit:cloze:Text}}{{/Extra}}",
            &mut t,
        );
        assert_eq!(t.conditionals, 2);
        assert!(t.fields.contains("Personal Notes"));
        assert!(t.fields.contains("Extra"));
        assert!(t.fields.contains("Text"));
        assert!(t.filters.contains("edit"));
        assert!(t.filters.contains("cloze"));
        assert_eq!(t.replacements, 1);
    }

    #[test]
    fn special_field_classification() {
        assert!(is_special_field("FrontSide"));
        assert!(is_special_field("Tags"));
        assert!(is_special_field("c1"));
        assert!(is_special_field("c12"));
        assert!(!is_special_field("Text"));
        assert!(!is_special_field("c"));
    }
}
