//! Anki `.apkg` parser — stage 12, Phase 1.
//!
//! Reads an Anki package (a zip containing an SQLite collection) and produces a
//! **feature report without writing anything**: counts, note-type kinds,
//! template tokens/filters, and media stats. Phase 2 maps the same parsed data
//! into the database.
//!
//! The sample target deck (`decks/!Spranki Clinical V1 12.9.25.apkg`) is
//! gitignored; tests build tiny synthetic `.apkg` fixtures instead.

use std::collections::{BTreeSet, HashMap};
use std::io::Read;
use std::path::Path;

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

/// One note type discovered in the package.
#[derive(Debug, Clone)]
pub struct NoteTypeInfo {
    pub id: i64,
    pub name: String,
    pub kind: NoteTypeKind,
    pub field_count: usize,
    pub template_count: usize,
}

/// Distinct template tokens seen across all note types.
#[derive(Debug, Clone, Default)]
pub struct TokenReport {
    /// Referenced ordinary fields (`{{Field}}`, `{{#Field}}`, …).
    pub fields: BTreeSet<String>,
    /// Referenced Anki special/pseudo fields (`FrontSide`, `Tags`, …).
    pub special_fields: BTreeSet<String>,
    /// Filter names used (`{{cloze:…}}`, `{{type:…}}`, …).
    pub filters: BTreeSet<String>,
    /// Number of `{{#Field}}` / `{{^Field}}` blocks.
    pub conditionals: usize,
    /// Number of `{{…}}` replacements.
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

/// The parsed feature report (no data is imported).
#[derive(Debug, Clone)]
pub struct ApkgReport {
    /// Which collection entry was used (`collection.anki21` or `….anki2`).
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

/// Parse an `.apkg` and return a feature report. Reads only; never writes.
pub fn parse_apkg(path: &Path) -> Result<ApkgReport, ApkgError> {
    let file = std::fs::File::open(path)?;
    let mut zip = zip::ZipArchive::new(file)?;

    // Enumerate entry names up front.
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

    // Extract the collection DB to a temp file, since rusqlite needs a path.
    let db_path = unique_temp_path("sqlite");
    {
        let mut entry = zip.by_name(&container)?;
        let mut out = std::fs::File::create(&db_path)?;
        std::io::copy(&mut entry, &mut out)?;
    }

    let result = read_collection(&db_path, &container);

    // Media manifest may be absent (no media) or JSON `{entry_name: original}`.
    let media_map = read_media_manifest(&mut zip).unwrap_or_default();

    let _ = std::fs::remove_file(&db_path);
    let mut report = result?;

    report.media_files = media_map.len() as i64;
    let mut media_bytes = 0u64;
    for entry_name in media_map.keys() {
        if let Ok(f) = zip.by_name(entry_name) {
            media_bytes = media_bytes.saturating_add(f.size());
        }
    }
    report.media_bytes = media_bytes;

    Ok(report)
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

fn read_collection(db_path: &Path, container: &str) -> Result<ApkgReport, ApkgError> {
    let conn = rusqlite::Connection::open(db_path)?;

    let count = |table: &str| -> i64 {
        conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
            .unwrap_or(0)
    };

    let notes = count("notes");
    let cards = count("cards");
    let revlog = count("revlog");

    // `col.models` / `col.decks` are JSON text in the legacy schema.
    let (models_json, decks_json): (String, String) = conn
        .query_row("SELECT models, decks FROM col LIMIT 1", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap_or_default();

    let decks_value: Value = serde_json::from_str(&decks_json).unwrap_or(Value::Null);
    let decks = decks_value
        .as_object()
        .map(|m| m.len() as i64)
        .unwrap_or(0);

    let mut note_types = Vec::new();
    let mut tokens = TokenReport::default();

    let models_value: Value = serde_json::from_str(&models_json).unwrap_or(Value::Null);
    if let Some(models) = models_value.as_object() {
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
            let field_count = model
                .get("flds")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            let templates = model.get("tmpls").and_then(Value::as_array);

            if let Some(tmpls) = templates {
                for t in tmpls {
                    for key in ["qfmt", "afmt"] {
                        if let Some(text) = t.get(key).and_then(Value::as_str) {
                            scan_tokens(text, &mut tokens);
                        }
                    }
                }
            }

            note_types.push(NoteTypeInfo {
                id,
                name,
                kind,
                field_count,
                template_count: templates.map_or(0, Vec::len),
            });
        }
    }
    note_types.sort_by_key(|n| n.id);

    let media_refs = scan_media_refs(&conn)?;

    Ok(ApkgReport {
        container: container.to_string(),
        notes,
        cards,
        revlog,
        decks,
        note_types,
        tokens,
        media_files: 0,
        media_bytes: 0,
        media_refs,
    })
}

fn is_special_field(key: &str) -> bool {
    matches!(
        key,
        "FrontSide" | "Tags" | "Type" | "Deck" | "Subdeck" | "Card" | "CardFlag"
    ) || (key
        .strip_prefix('c')
        .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())))
}

/// Scan a template for `{{…}}` replacements, conditionals, and filters.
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

        // Conditionals: {{#Field}} / {{^Field}} (and their closers {{/Field}}).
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

        // Replacement with optional `filter:…:key` chain.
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

fn scan_media_refs(conn: &rusqlite::Connection) -> Result<MediaRefs, ApkgError> {
    let mut refs = MediaRefs::default();
    let mut stmt = match conn.prepare("SELECT flds FROM notes") {
        Ok(s) => s,
        Err(_) => return Ok(refs),
    };
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let flds: String = row.get(0).unwrap_or_default();
        let lower = flds.to_ascii_lowercase();
        let images = lower.matches("<img").count() as i64;
        if images > 0 {
            refs.notes_with_images += 1;
        }
        refs.images += images;
        refs.sounds += lower.matches("[sound:").count() as i64;
        refs.latex += lower.matches("[latex]").count() as i64 + lower.matches("$$").count() as i64;
    }
    Ok(refs)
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
                 CREATE TABLE notes (id INTEGER PRIMARY KEY, guid TEXT, mid INTEGER, flds TEXT);
                 CREATE TABLE cards (id INTEGER PRIMARY KEY, nid INTEGER, did INTEGER);
                 CREATE TABLE revlog (id INTEGER PRIMARY KEY, cid INTEGER);",
            )
            .unwrap();
            let models = r#"{
                "10": {"id":10,"name":"Basic","type":0,
                       "flds":[{"name":"Front"},{"name":"Back"}],
                       "tmpls":[{"name":"Card 1","qfmt":"{{Front}}","afmt":"{{FrontSide}}<hr>{{Back}}"}]},
                "11": {"id":11,"name":"Cloze","type":1,
                       "flds":[{"name":"Text"}],
                       "tmpls":[{"name":"Cloze","qfmt":"{{cloze:Text}}","afmt":"{{cloze:Text}}"}]}
            }"#;
            let decks = r#"{"1":{"id":1,"name":"Default"}}"#;
            conn.execute(
                "INSERT INTO col (id, models, decks) VALUES (1, ?1, ?2)",
                rusqlite::params![models, decks],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO notes (id, guid, mid, flds) VALUES (1, 'g1', 10, 'front\u{1f}back with <img src=\"a.png\">')",
                [],
            )
            .unwrap();
            conn.execute("INSERT INTO cards (id, nid, did) VALUES (1, 1, 1)", [])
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
