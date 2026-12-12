// Note type definitions and card rendering.
//
// Note types are stored in the database (not hardcoded). Each note type
// has a name, a set of field names, and one or more card templates.
//
// Templates define front and back patterns using `{{FieldName}}` placeholders.
// Cards are rendered at display time from the template patterns + note fields.

use serde::Serialize;
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};

pub use anjuman_contracts::note_types::Template;

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

/// A note type definition as stored in the database.
#[derive(Debug, Clone, Serialize)]
pub struct NoteType {
    pub id: i64,
    pub name: String,
    pub field_names: Vec<String>,
    pub sort_field: String,
    /// The shared styling CSS block (per note type).
    pub styling: String,
    pub templates: Vec<Template>,
}

impl NoteType {
    /// The effective sort field: uses the configured sort_field if set,
    /// otherwise falls back to the first field name (Anki default).
    pub fn effective_sort_field(&self) -> &str {
        if self.sort_field.is_empty() {
            self.field_names.first().map(|s| s.as_str()).unwrap_or("")
        } else {
            &self.sort_field
        }
    }
}


/// The fields of a note, as deserialised from JSON.
pub type NoteFields = serde_json::Map<String, serde_json::Value>;

/// The rendered output for a single card.
#[derive(Debug, Clone, Serialize)]
pub struct RenderedCard {
    /// The stable id of the template that generated this card.
    pub template_id: i64,
    /// The rendered front (question) text.
    pub front: String,
    /// The rendered back (answer) text.
    pub back: String,
}

// ---------------------------------------------------------------------------
// Public API
// ---------------------------------------------------------------------------

/// Look up a note type by ID, including its templates.
pub async fn get_note_type(db: &PgPool, id: i64) -> Result<NoteType, String> {
    let row = sqlx::query!(
        "SELECT id, name, field_names, sort_field, styling FROM note_types WHERE id = $1",
        id
    )
    .fetch_optional(db)
    .await
    .map_err(|e| format!("Database error: {e}"))?
    .ok_or_else(|| format!("Note type {id} not found"))?;

    let field_names: Vec<String> = serde_json::from_value(row.field_names)
        .map_err(|e| format!("Invalid field_names JSON: {e}"))?;

    let templates = sqlx::query!(
        "SELECT id, ord, name, front_pattern, back_pattern FROM note_type_templates WHERE note_type_id = $1 ORDER BY ord",
        id
    )
    .fetch_all(db)
    .await
    .map_err(|e| format!("Database error: {e}"))?;

    let templates: Vec<Template> = templates
        .into_iter()
        .map(|t| Template {
            id: t.id,
            ord: t.ord,
            name: t.name,
            front_pattern: t.front_pattern,
            back_pattern: t.back_pattern,
        })
        .collect();

    Ok(NoteType {
        id: row.id,
        name: row.name,
        field_names,
        sort_field: row.sort_field,
        styling: row.styling,
        templates,
    })
}

/// Look up a note type by name (for legacy compatibility).
pub async fn get_note_type_by_name(db: &PgPool, name: &str) -> Result<NoteType, String> {
    let row = sqlx::query!("SELECT id FROM note_types WHERE name = $1", name)
        .fetch_optional(db)
        .await
        .map_err(|e| format!("Database error: {e}"))?
        .ok_or_else(|| format!("Note type '{name}' not found"))?;

    get_note_type(db, row.id).await
}

/// List all note types in a school.
pub async fn list_note_types(db: &PgPool, school_id: i64) -> Result<Vec<NoteType>, String> {
    let rows = sqlx::query!(
        "SELECT id, name, field_names FROM note_types WHERE school_id = $1 ORDER BY name",
        school_id
    )
    .fetch_all(db)
    .await
    .map_err(|e| format!("Database error: {e}"))?;

    let mut result = Vec::new();
    for row in rows {
        let nt = get_note_type(db, row.id).await?;
        result.push(nt);
    }
    Ok(result)
}

/// Validate that the given fields match the note type's requirements.
pub fn validate_fields(field_names: &[String], fields: &NoteFields) -> Result<(), String> {
    let missing: Vec<&String> = field_names
        .iter()
        .filter(|name| !fields.contains_key(name.as_str()))
        .collect();

    if missing.is_empty() {
        Ok(())
    } else {
        let names: Vec<String> = missing.iter().map(|n| n.to_string()).collect();
        Err(format!("Missing required fields: {}", names.join(", ")))
    }
}

/// Extra context beyond the note fields: special fields, cloze ordinal, and a
/// media map for URL rewriting. Build with [`RenderContext::default`] and fill
/// the parts you have.
#[derive(Default, Clone)]
pub struct RenderContext<'a> {
    pub tags: Vec<String>,
    pub type_name: String,
    /// Full deck path (`Parent::Child`).
    pub deck_name: String,
    pub card_name: String,
    /// Flag label (`""` = unflagged).
    pub card_flag: String,
    /// 0-based cloze ordinal for a cloze card (`None` for standard cards).
    pub cloze_ord: Option<usize>,
    /// `original_name -> url` for media reference rewriting.
    pub media: Option<&'a HashMap<String, String>>,
}

/// Render all templates with a fields-only context (no specials/media).
pub fn render_cards(templates: &[Template], fields: &NoteFields) -> Vec<RenderedCard> {
    render_cards_with_context(templates, fields, &RenderContext::default())
}

/// Render a single template with a fields-only context.
pub fn render_card(
    templates: &[Template],
    template_id: i64,
    fields: &NoteFields,
) -> Option<RenderedCard> {
    render_card_with_context(templates, template_id, fields, &RenderContext::default())
}

/// Render all templates with a full [`RenderContext`].
pub fn render_cards_with_context(
    templates: &[Template],
    fields: &NoteFields,
    ctx: &RenderContext,
) -> Vec<RenderedCard> {
    templates
        .iter()
        .map(|template| render_one_card(template, fields, ctx))
        .collect()
}

/// Render a single template with a full [`RenderContext`].
pub fn render_card_with_context(
    templates: &[Template],
    template_id: i64,
    fields: &NoteFields,
    ctx: &RenderContext,
) -> Option<RenderedCard> {
    templates
        .iter()
        .find(|t| t.id == template_id)
        .map(|template| render_one_card(template, fields, ctx))
}

/// True if a rendered card side is empty (Anki's blank-front rule): after
/// stripping whitespace and empty `<br>`/`<div>` tags, nothing remains.
pub fn rendered_is_empty(html: &str) -> bool {
    field_is_empty(html)
}

/// Anki flag number → label (`""` when unflagged).
#[must_use]
pub fn flag_label(flag: i64) -> String {
    match flag {
        1 => "red",
        2 => "orange",
        3 => "green",
        4 => "blue",
        5 => "pink",
        6 => "turquoise",
        7 => "purple",
        _ => "",
    }
    .to_string()
}

/// Collect media names referenced by a note's fields (`src="…"`, `src='…'`,
/// `[sound:…]`).
#[must_use]
pub fn collect_media_names(fields: &NoteFields) -> Vec<String> {
    let mut set: HashSet<String> = HashSet::new();
    for value in fields.values() {
        let Some(text) = value.as_str() else { continue };
        for quote in ['"', '\''] {
            let pat = format!("src={quote}");
            let mut r = text;
            while let Some(pos) = r.find(&pat) {
                let after = &r[pos + pat.len()..];
                let Some(end) = after.find(quote) else { break };
                set.insert(after[..end].to_string());
                r = &after[end + 1..];
            }
        }
        let mut r = text;
        while let Some(pos) = r.find("[sound:") {
            let after = &r[pos + 7..];
            let Some(end) = after.find(']') else { break };
            set.insert(after[..end].to_string());
            r = &after[end + 1..];
        }
    }
    set.into_iter().collect()
}

/// Resolve the media names referenced by `fields` to `name -> /media/{id}` for
/// the given school. Returns an empty map on any error (rendering still works,
/// just without URL rewriting).
pub async fn resolve_media_for_fields(
    db: &PgPool,
    school_id: i64,
    fields: &NoteFields,
) -> HashMap<String, String> {
    let names = collect_media_names(fields);
    if names.is_empty() {
        return HashMap::new();
    }
    let rows: Vec<(String, i64)> = sqlx::query_as(
        "SELECT original_name, id FROM media \
         WHERE school_id = $1 AND original_name = ANY($2::text[])",
    )
    .bind(school_id)
    .bind(&names)
    .fetch_all(db)
    .await
    .unwrap_or_default();
    rows.into_iter()
        .map(|(name, id)| (name, crate::media::signed_url(id)))
        .collect()
}

/// Like [`resolve_media_for_fields`], but prefixes every signed URL with
/// `origin` so the URLs are absolute. Used for the sandboxed card document (an
/// `srcdoc` iframe resolves relative URLs against the *parent* origin, so media
/// must be absolute to reach the server). Empty `origin` leaves them relative.
pub async fn resolve_media_for_fields_with_origin(
    db: &PgPool,
    school_id: i64,
    fields: &NoteFields,
    origin: &str,
) -> HashMap<String, String> {
    let mut map = resolve_media_for_fields(db, school_id, fields).await;
    if !origin.is_empty() {
        for url in map.values_mut() {
            *url = format!("{origin}{url}");
        }
    }
    map
}

/// Render one template's front and back (unwrapped), sharing the front render so
/// the back can expand `{{FrontSide}}`. Also returns each side's resolved
/// `[sound:]` media names (in render order) for the frame's replay queue.
fn render_sides(
    template: &Template,
    fields: &NoteFields,
    ctx: &RenderContext,
) -> (String, String, Vec<String>, Vec<String>) {
    let mut front_sounds = Vec::new();
    let front = render_side_with_sounds(
        &template.front_pattern,
        fields,
        ctx,
        Side::Front,
        None,
        &mut front_sounds,
    );
    let mut back_sounds = Vec::new();
    let back = render_side_with_sounds(
        &template.back_pattern,
        fields,
        ctx,
        Side::Back,
        Some(front.as_str()),
        &mut back_sounds,
    );
    (front, back, front_sounds, back_sounds)
}

/// Render one template into a `RenderedCard`, wrapping each side in the
/// `.card card{N}` element keyed by the template's ordinal. The back side gets
/// the rendered front for `{{FrontSide}}`.
fn render_one_card(template: &Template, fields: &NoteFields, ctx: &RenderContext) -> RenderedCard {
    let (front, back, _front_sounds, _back_sounds) = render_sides(template, fields, ctx);
    RenderedCard {
        template_id: template.id,
        front: wrap_card(&front, template.ord),
        back: wrap_card(&back, template.ord),
    }
}

/// Render one template's side **without** the `.card` wrapper, plus the
/// template's 0-based ordinal and each side's resolved `[sound:]` names.
///
/// This is for the sandboxed study frame, which mirrors Anki's DOM: the
/// `card card{N}` class goes on `<body>` and the content lives, unwrapped, in
/// `<div id="qa">` (see [`crate::sandbox::build_card_document`]). Standalone
/// previews (browser / notes / summary) keep using [`RenderedCard`]'s wrapped
/// sides.
///
/// Returns `(side_html, ordinal, front_sounds, back_sounds)`. The back frame's
/// replay queue is `front_sounds ++ back_sounds` (Anki plays the question audio
/// again on reveal) unless `skip_question_when_replaying_answer` is set.
pub fn render_frame_side(
    templates: &[Template],
    template_id: i64,
    fields: &NoteFields,
    ctx: &RenderContext,
    back: bool,
) -> Option<(String, i64, Vec<String>, Vec<String>)> {
    let template = templates.iter().find(|t| t.id == template_id)?;
    let (front, back_html, front_sounds, back_sounds) = render_sides(template, fields, ctx);
    Some((
        if back { back_html } else { front },
        template.ord,
        front_sounds,
        back_sounds,
    ))
}

// ---------------------------------------------------------------------------
// Internals
// ---------------------------------------------------------------------------

/// The wrapper class for a template at the given 0-based ordinal, matching
/// Anki's `body_classes_for_card_ord`: the base `.card` class is always present
/// (so the note type's `.card { … }` styling always applies) plus a 1-based
/// `.cardN` — ord 0 → `card card1`, ord 1 → `card card2`.
fn card_wrapper_class(ord: i64) -> String {
    format!("card card{}", ord + 1)
}

/// Wrap a rendered card side (front/back) in Anki's per-card `.card` wrapper.
fn wrap_card(body: &str, ord: i64) -> String {
    format!("<div class=\"{}\">{body}</div>", card_wrapper_class(ord))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    Front,
    Back,
}

#[derive(Debug, Clone)]
enum Node {
    Text(String),
    Comment(String),
    Replacement { key: String, filters: Vec<String> },
    Conditional { key: String, negated: bool, children: Vec<Node> },
}

/// Test-only convenience wrapper (the production path uses
/// [`render_side_with_sounds`]).
#[cfg(test)]
fn render_side(
    template: &str,
    fields: &NoteFields,
    ctx: &RenderContext,
    side: Side,
    frontside: Option<&str>,
) -> String {
    render_side_with_sounds(template, fields, ctx, side, frontside, &mut Vec::new())
}

/// Like [`render_side`], additionally collecting the resolved `[sound:]` names
/// (in render order) into `sounds`.
fn render_side_with_sounds(
    template: &str,
    fields: &NoteFields,
    ctx: &RenderContext,
    side: Side,
    frontside: Option<&str>,
    sounds: &mut Vec<String>,
) -> String {
    let nodes = parse_template(template);
    let mut out = String::with_capacity(template.len());
    render_nodes(&nodes, fields, ctx, side, frontside, sounds, &mut out);
    out
}

fn render_nodes(
    nodes: &[Node],
    fields: &NoteFields,
    ctx: &RenderContext,
    side: Side,
    frontside: Option<&str>,
    sounds: &mut Vec<String>,
    out: &mut String,
) {
    for node in nodes {
        match node {
            Node::Text(t) => out.push_str(t),
            Node::Comment(c) => {
                out.push_str("<!--");
                out.push_str(c);
                out.push_str("-->");
            }
            Node::Replacement { key, filters } => {
                if key == "FrontSide" {
                    if side == Side::Back {
                        out.push_str(frontside.unwrap_or(""));
                    }
                    continue;
                }
                let raw = resolve_field(key, fields, ctx);
                let text = apply_filters(&raw, filters, ctx, side, sounds);
                out.push_str(&text);
            }
            Node::Conditional {
                key,
                negated,
                children,
            } => {
                if conditional_is_set(key, fields, ctx) != *negated {
                    render_nodes(children, fields, ctx, side, frontside, sounds, out);
                }
            }
        }
    }
}

fn is_special_key(key: &str) -> bool {
    matches!(
        key,
        "FrontSide" | "Tags" | "Type" | "Deck" | "Subdeck" | "Card" | "CardFlag"
    )
}

fn resolve_field(key: &str, fields: &NoteFields, ctx: &RenderContext) -> String {
    match key {
        "Tags" => ctx.tags.join(" "),
        "Type" => ctx.type_name.clone(),
        "Deck" => ctx.deck_name.clone(),
        "Subdeck" => ctx
            .deck_name
            .rsplit("::")
            .next()
            .unwrap_or("")
            .to_string(),
        "Card" => ctx.card_name.clone(),
        "CardFlag" => ctx.card_flag.clone(),
        _ => fields
            .get(key)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
    }
}

fn apply_filters(
    raw: &str,
    filters: &[String],
    ctx: &RenderContext,
    side: Side,
    sounds: &mut Vec<String>,
) -> String {
    // Media references (`<img src>` / `[sound:]`) are rewritten from the raw
    // field HTML before any escaping filter runs.
    let mut text = rewrite_media(raw, ctx.media, sounds);
    for filter in filters {
        text = match filter.as_str() {
            "text" => html_escape(&text),
            "cloze" => cloze_expand(&text, ctx.cloze_ord, side),
            "furigana" => furigana(&text),
            // `type:`/`kana:`/`kanji:` and unknown (add-on) filters are no-ops.
            _ => text,
        };
    }
    text
}

fn conditional_is_set(key: &str, fields: &NoteFields, ctx: &RenderContext) -> bool {
    if let Some(n) = cloze_key_number(key) {
        return cloze_ordinals(fields).contains(&n);
    }
    if !is_special_key(key) && !fields.contains_key(key) {
        return false;
    }
    !field_is_empty(&resolve_field(key, fields, ctx))
}

fn cloze_key_number(key: &str) -> Option<usize> {
    key.strip_prefix('c')
        .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|s| s.parse::<usize>().ok())
}

fn cloze_ordinals(fields: &NoteFields) -> HashSet<usize> {
    let mut out = HashSet::new();
    for value in fields.values() {
        let Some(text) = value.as_str() else { continue };
        let mut rest = text;
        while let Some(start) = rest.find("{{c") {
            let after = &rest[start + 3..];
            let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
            if !digits.is_empty() && after[digits.len()..].starts_with("::") {
                if let Ok(n) = digits.parse::<usize>() {
                    out.insert(n);
                }
            }
            rest = &rest[start + 3..];
        }
    }
    out
}

/// A field is empty iff it contains only whitespace and/or empty `<br>` / `<div>`
/// tags (Anki's `field_is_empty`).
fn field_is_empty(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let mut rest = lower.as_str();
    loop {
        rest = rest.trim_start();
        if rest.is_empty() {
            return true;
        }
        match strip_empty_tag(rest) {
            Some(after) => rest = after,
            None => return false,
        }
    }
}

fn strip_empty_tag(rest: &str) -> Option<&str> {
    let mut r = rest.strip_prefix('<')?;
    r = r.strip_prefix('/').unwrap_or(r);
    if let Some(x) = r.strip_prefix("br") {
        r = x;
    } else if let Some(x) = r.strip_prefix("div") {
        r = x;
    } else {
        return None;
    }
    r = r.trim_start();
    r = r.strip_prefix('/').unwrap_or(r);
    r = r.trim_start();
    r.strip_prefix('>')
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn rewrite_media(
    text: &str,
    media: Option<&HashMap<String, String>>,
    sounds: &mut Vec<String>,
) -> String {
    // Rewrite resolved `src="name"` / `src='name'` references first.
    let mut with_src = text.to_string();
    if let Some(map) = media {
        for (name, url) in map {
            with_src = with_src.replace(&format!("src=\"{name}\""), &format!("src=\"{url}\""));
            with_src = with_src.replace(&format!("src='{name}'"), &format!("src='{url}'"));
        }
    }
    // One ordered left-to-right pass over `[sound:…]`, so the recorded replay
    // queue matches the rendered control order (and duplicates are kept, as in
    // Anki). A resolved sound becomes an Anki-style replay control; an
    // unresolved/malformed marker degrades gracefully (no control, no literal
    // tag).
    let mut out = String::with_capacity(with_src.len());
    let mut rest = with_src.as_str();
    while let Some(pos) = rest.find("[sound:") {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + "[sound:".len()..];
        let Some(end) = after.find(']') else {
            out.push_str(&rest[pos..]);
            return out;
        };
        let name = &after[..end];
        if let Some(map) = media {
            if map.contains_key(name) {
                out.push_str(&replay_button(name));
                sounds.push(name.to_string());
            }
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

/// Render one `[sound:name]` as an Anki-style replay control: a `.replay-button`
/// with an inline play icon whose click calls `pycmd("play:<name>")`. The
/// sandbox shim resolves that to the signed media URL.
///
/// The name lives only in an HTML-escaped `data-pcmd` attribute (never
/// interpolated into JS), so a crafted filename cannot break out of the markup
/// or the inline handler.
fn replay_button(name: &str) -> String {
    let cmd = html_escape(&format!("play:{name}"));
    format!(
        "<a class=\"replay-button soundLink\" href=\"#\" role=\"button\" \
         draggable=\"false\" aria-label=\"Play audio\" title=\"Play audio\" \
         data-pcmd=\"{cmd}\" \
         onclick=\"if(window.pycmd){{pycmd(this.getAttribute('data-pcmd'));}}return false;\">\
         <svg class=\"playImage\" viewBox=\"0 0 64 64\">\
         <circle cx=\"32\" cy=\"32\" r=\"29\"/>\
         <path d=\"M56.502,32.301l-37.502,20.101l0.329,-40.804l37.173,20.703Z\"/>\
         </svg></a>"
    )
}

fn cloze_expand(text: &str, ord: Option<usize>, side: Side) -> String {
    let active = ord.map(|o| o + 1);
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("{{c") {
        let after = &rest[start + 3..];
        let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
        if digits.is_empty() {
            out.push_str(&rest[..start + 3]);
            rest = &rest[start + 3..];
            continue;
        }
        let after_num = &after[digits.len()..];
        let Some(body_start) = after_num.strip_prefix("::") else {
            out.push_str(&rest[..start + 3]);
            rest = &rest[start + 3..];
            continue;
        };
        let Some(end) = body_start.find("}}") else {
            out.push_str(&rest[..start + 3]);
            rest = &rest[start + 3..];
            continue;
        };
        let body = &body_start[..end];
        let n: usize = digits.parse().unwrap_or(0);
        let (answer, hint) = match body.split_once("::") {
            Some((a, h)) => (a, Some(h)),
            None => (body, None),
        };
        out.push_str(&rest[..start]);
        if Some(n) == active {
            match side {
                Side::Front => {
                    out.push('[');
                    out.push_str(hint.unwrap_or("..."));
                    out.push(']');
                }
                Side::Back => {
                    out.push_str("<span class=\"cloze\">");
                    out.push_str(answer);
                    out.push_str("</span>");
                }
            }
        } else {
            out.push_str(answer);
        }
        rest = &body_start[end + 2..];
    }
    out.push_str(rest);
    out
}

/// Basic `kanji[reading]` → ruby. (Japanese helper; low priority.)
fn furigana(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('[') {
        let after = &rest[open + 1..];
        let Some(close) = after.find(']') else {
            break;
        };
        let reading = &after[..close];
        // Only treat as furigana when the previous char is non-space text.
        if !reading.contains('[') {
            out.push_str(&rest[..open]);
            out.push_str("<ruby>");
            out.push_str(&rest[..open]);
            out.push_str("<rt>");
            out.push_str(reading);
            out.push_str("</rt></ruby>");
        }
        rest = &after[close + 1..];
    }
    out.push_str(rest);
    out
}

/// Parse a template into an AST.
fn parse_template(src: &str) -> Vec<Node> {
    let (nodes, _consumed, _close) = parse_inner(src, None);
    nodes
}

fn parse_inner(src: &str, expected_close: Option<&str>) -> (Vec<Node>, usize, Option<String>) {
    let mut nodes: Vec<Node> = Vec::new();
    let mut i = 0;
    while i < src.len() {
        let here = &src[i..];
        if let Some(after_open) = here.strip_prefix("<!--") {
            if let Some(end) = after_open.find("-->") {
                nodes.push(Node::Comment(after_open[..end].to_string()));
                i += 4 + end + 3;
                continue;
            }
        }
        if let Some(after_open) = here.strip_prefix("{{") {
            if let Some(end) = after_open.find("}}") {
                let inner = after_open[..end].trim();
                let after = i + 2 + end + 2;
                if let Some(rest) = inner.strip_prefix('#').or_else(|| inner.strip_prefix('^')) {
                    let negated = inner.starts_with('^');
                    let key = rest.trim().to_string();
                    let (children, consumed, _close) =
                        parse_inner(&src[after..], Some(key.as_str()));
                    nodes.push(Node::Conditional {
                        key,
                        negated,
                        children,
                    });
                    i = after + consumed;
                    continue;
                }
                if let Some(close_key) = inner.strip_prefix('/') {
                    let close_key = close_key.trim();
                    if expected_close.is_some_and(|e| e == close_key) {
                        return (nodes, after, Some(close_key.to_string()));
                    }
                    i = after;
                    continue;
                }
                let mut parts: Vec<&str> = inner.split(':').collect();
                let key = parts.pop().unwrap_or("").trim().to_string();
                let filters = parts
                    .iter()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
                nodes.push(Node::Replacement { key, filters });
                i = after;
                continue;
            }
        }
        // Plain text: consume one character.
        let ch = here.chars().next().unwrap();
        let len = ch.len_utf8();
        if let Some(Node::Text(t)) = nodes.last_mut() {
            t.push(ch);
        } else {
            nodes.push(Node::Text(ch.to_string()));
        }
        i += len;
    }
    (nodes, i, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fields() -> NoteFields {
        [
            ("Front".to_string(), serde_json::Value::String("hola".to_string())),
            ("Back".to_string(), serde_json::Value::String("hello".to_string())),
        ]
        .into_iter()
        .collect()
    }

    fn template(id: i64, ord: i64) -> Template {
        Template {
            id,
            ord,
            name: format!("Card {ord}"),
            front_pattern: "{{Front}}".to_string(),
            back_pattern: "{{Front}}<hr>{{Back}}".to_string(),
        }
    }

    /// `render_card` wraps the rendered front/back in `.card` so the note type's
    /// styling applies (US-4.6.1).
    #[test]
    fn render_card_wraps_sides_in_card_element() {
        let templates = vec![template(10, 0)];
        let rendered = render_card(&templates, 10, &fields()).expect("card rendered");

        assert_eq!(rendered.front, "<div class=\"card card1\">hola</div>");
        assert_eq!(rendered.back, "<div class=\"card card1\">hola<hr>hello</div>");
    }

    /// The wrapper class reflects the template's ordinal, matching Anki's
    /// `body_classes_for_card_ord` for standalone previews: `card card1` for the
    /// first template, `card card2` for the second — the base `.card` class is
    /// always present so the note type's `.card` styling applies to every template.
    #[test]
    fn render_cards_suffixes_wrapper_class_by_ordinal() {
        let templates = vec![template(10, 0), template(11, 1)];
        let rendered = render_cards(&templates, &fields());

        assert_eq!(rendered.len(), 2);
        assert_eq!(rendered[0].template_id, 10);
        assert!(rendered[0].front.starts_with("<div class=\"card card1\">"));
        assert_eq!(rendered[1].template_id, 11);
        assert!(
            rendered[1].front.starts_with("<div class=\"card card2\">"),
            "second template must keep the base .card class: {}",
            rendered[1].front
        );
        assert!(rendered[1].back.starts_with("<div class=\"card card2\">"));
    }

    /// In the sandboxed frame the `card cardN` classes live on `<body>` and the
    /// content is unwrapped inside `#qa` (Anki's structure). A `.card`-only note
    /// type therefore styles an ord-1 card in night mode too.
    #[test]
    fn later_template_keeps_base_card_class_in_night_mode() {
        let templates = vec![template(20, 0), template(21, 1)];
        let (side, ord, _front_sounds, _back_sounds) =
            render_frame_side(&templates, 21, &fields(), &RenderContext::default(), false)
                .expect("rendered");
        assert_eq!(ord, 1, "ord-1 template");
        assert_eq!(side, "hola", "the frame side is unwrapped");

        let doc = crate::sandbox::build_card_document(
            &side,
            ".card { color: red; }",
            &crate::sandbox::SandboxOptions {
                night_mode: true,
                card_ord: ord,
                ..crate::sandbox::SandboxOptions::default()
            },
        );
        assert!(doc.contains(".card { color: red; }"), "styling injected: {doc}");
        assert!(
            doc.contains("<body class=\"card card2 nightMode night_mode\">"),
            "body carries card card2 + night classes: {doc}"
        );
        assert!(doc.contains("<div id=\"qa\">hola</div>"), "content root: {doc}");
        assert!(!doc.contains("<div class=\"card "), "no inner .card wrapper: {doc}");
    }

    /// The renderer keeps author HTML inside the template intact, only wrapping
    /// around it (US-4.6.1 — no rewrite/strip).
    #[test]
    fn render_card_preserves_author_html_in_template() {
        let mut t = template(10, 0);
        t.front_pattern = "<div class='mine'>{{Front}}</div>".to_string();
        let rendered = render_card(&[t], 10, &fields()).expect("card rendered");

        assert_eq!(
            rendered.front,
            "<div class=\"card card1\"><div class='mine'>hola</div></div>"
        );
    }

    // --- Phase 3 renderer semantics ----------------------------------------

    fn fields_of(pairs: &[(&str, &str)]) -> NoteFields {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), serde_json::Value::String(v.to_string())))
            .collect()
    }

    #[test]
    fn conditionals_and_negation() {
        let f = fields_of(&[("Front", "x"), ("Back", "")]);
        let ctx = RenderContext::default();
        assert_eq!(
            render_side("{{#Front}}Y{{/Front}}{{^Back}}N{{/Back}}", &f, &ctx, Side::Front, None),
            "YN"
        );
        assert_eq!(
            render_side("{{#Back}}Y{{/Back}}{{^Front}}N{{/Front}}", &f, &ctx, Side::Front, None),
            ""
        );
    }

    #[test]
    fn field_is_empty_matches_anki() {
        assert!(field_is_empty(""));
        assert!(field_is_empty("  \n"));
        assert!(field_is_empty(" <div> <br> </div>"));
        assert!(field_is_empty("<br/>"));
        assert!(!field_is_empty("<div>x</div>"));
        assert!(!field_is_empty("hi"));
    }

    #[test]
    fn special_fields_resolve() {
        let f = fields_of(&[("Front", "x")]);
        let ctx = RenderContext {
            tags: vec!["a".to_string(), "b".to_string()],
            type_name: "Basic".to_string(),
            deck_name: "Parent::Child".to_string(),
            card_name: "Card 1".to_string(),
            ..RenderContext::default()
        };
        assert_eq!(
            render_side(
                "{{Tags}}|{{Type}}|{{Deck}}|{{Subdeck}}|{{Card}}",
                &f,
                &ctx,
                Side::Front,
                None
            ),
            "a b|Basic|Parent::Child|Child|Card 1"
        );
    }

    #[test]
    fn frontside_empty_on_front_rendered_on_back() {
        let f = fields_of(&[("Front", "Q"), ("Back", "A")]);
        let ctx = RenderContext::default();
        let front = render_side("{{FrontSide}}{{Front}}", &f, &ctx, Side::Front, None);
        assert_eq!(front, "Q");
        let back = render_side("{{FrontSide}}<hr>{{Back}}", &f, &ctx, Side::Back, Some("Q"));
        assert_eq!(back, "Q<hr>A");
    }

    #[test]
    fn text_filter_escapes_html() {
        let f = fields_of(&[("Front", "<b>x</b>")]);
        let ctx = RenderContext::default();
        assert_eq!(
            render_side("{{text:Front}}", &f, &ctx, Side::Front, None),
            "&lt;b&gt;x&lt;/b&gt;"
        );
    }

    #[test]
    fn cloze_expansion_front_and_back() {
        let f = fields_of(&[("Text", "{{c1::alpha}} and {{c2::beta}}")]);
        let ctx = RenderContext {
            cloze_ord: Some(0),
            ..RenderContext::default()
        };
        let front = render_side("{{cloze:Text}}", &f, &ctx, Side::Front, None);
        assert_eq!(front, "[...] and beta");
        let back = render_side("{{cloze:Text}}", &f, &ctx, Side::Back, None);
        assert_eq!(back, "<span class=\"cloze\">alpha</span> and beta");
        // A different ordinal reveals the other cloze on the front.
        let ctx2 = RenderContext {
            cloze_ord: Some(1),
            ..RenderContext::default()
        };
        assert_eq!(
            render_side("{{cloze:Text}}", &f, &ctx2, Side::Front, None),
            "alpha and [...]"
        );
    }

    #[test]
    fn unknown_filter_with_known_chain_still_applies_known() {
        // `edit:` is an add-on filter → dropped; `cloze` still applies.
        let f = fields_of(&[("Text", "{{c1::alpha}}")]);
        let ctx = RenderContext {
            cloze_ord: Some(0),
            ..RenderContext::default()
        };
        assert_eq!(
            render_side("{{edit:cloze:Text}}", &f, &ctx, Side::Back, None),
            "<span class=\"cloze\">alpha</span>"
        );
    }

    #[test]
    fn media_references_are_rewritten() {
        let f = fields_of(&[(
            "Front",
            "<img src=\"a.png\"> and [sound:a.mp3]",
        )]);
        let mut media = HashMap::new();
        media.insert("a.png".to_string(), "/media/1".to_string());
        media.insert("a.mp3".to_string(), "/media/2".to_string());
        let ctx = RenderContext {
            media: Some(&media),
            ..RenderContext::default()
        };
        let out = render_side("{{Front}}", &f, &ctx, Side::Front, None);
        // The image is served from its signed URL…
        assert!(out.contains("<img src=\"/media/1\">"), "{out}");
        // …and the sound is a replay control wired to `play:a.mp3`, not a bare
        // attribute-less <audio> (which renders nothing and never plays).
        assert!(out.contains("class=\"replay-button soundLink\""), "{out}");
        assert!(out.contains("data-pcmd=\"play:a.mp3\""), "{out}");
        assert!(out.contains("pycmd"), "the control must call pycmd: {out}");
        assert!(!out.contains("<audio"), "no bare <audio> element: {out}");
        assert!(!out.contains("[sound:"), "no literal sound tag: {out}");
    }

    /// The `[sound:]` replay control matches Anki's DOM exactly: an anchor with
    /// the `.replay-button soundLink` classes wrapping Anki's `playImage` svg
    /// (64-unit disc + a single play-triangle path). The CSS hooks are
    /// `svg circle` / `svg path`; there are no per-element classes and no wave
    /// paths (Anki draws a play triangle, not a speaker).
    #[test]
    fn replay_control_matches_anki_dom() {
        let f = fields_of(&[("Front", "[sound:a.mp3]")]);
        let mut media = HashMap::new();
        media.insert("a.mp3".to_string(), "/media/2".to_string());
        let ctx = RenderContext {
            media: Some(&media),
            ..RenderContext::default()
        };
        let out = render_side("{{Front}}", &f, &ctx, Side::Front, None);
        assert!(out.contains("<a class=\"replay-button soundLink\""), "{out}");
        assert!(out.contains("draggable=\"false\""), "{out}");
        assert!(out.contains("<svg class=\"playImage\" viewBox=\"0 0 64 64\">"), "{out}");
        assert!(out.contains("<circle cx=\"32\" cy=\"32\" r=\"29\"/>"), "{out}");
        // Anki's exact play-triangle glyph.
        assert!(
            out.contains(
                "<path d=\"M56.502,32.301l-37.502,20.101l0.329,-40.804l37.173,20.703Z\"/>"
            ),
            "{out}"
        );
        // Exactly one path: no speaker-body/wave paths.
        assert_eq!(out.matches("<path").count(), 1, "only the triangle path: {out}");
        // No per-element classes (Anki themes via `svg circle` / `svg path`).
        assert!(!out.contains("replay-button-bg"), "{out}");
        assert!(!out.contains("replay-button-fg"), "{out}");
        assert!(!out.contains("replay-button-wave"), "{out}");
        // The click behaviour is unchanged.
        assert!(out.contains("data-pcmd=\"play:a.mp3\""), "{out}");
        assert!(out.contains("pycmd"), "{out}");
    }

    #[test]
    fn unresolved_sound_degrades_without_literal_tag() {
        // The media map does not contain the referenced sound.
        let f = fields_of(&[("Front", "before [sound:missing.mp3] after")]);
        let media = HashMap::new();
        let ctx = RenderContext {
            media: Some(&media),
            ..RenderContext::default()
        };
        let out = render_side("{{Front}}", &f, &ctx, Side::Front, None);
        assert_eq!(out, "before  after", "unresolved tag is removed cleanly: {out}");
        assert!(!out.contains("[sound:"), "no literal sound tag: {out}");
        assert!(!out.contains("replay-button"), "no control for missing media: {out}");
    }

    #[test]
    fn replay_control_escapes_a_quoted_filename() {
        // A filename containing a double quote must not break out of the
        // `data-pcmd` attribute.
        let f = fields_of(&[("Front", "[sound:a\"b.mp3]")]);
        let mut media = HashMap::new();
        media.insert("a\"b.mp3".to_string(), "/media/9".to_string());
        let ctx = RenderContext {
            media: Some(&media),
            ..RenderContext::default()
        };
        let out = render_side("{{Front}}", &f, &ctx, Side::Front, None);
        assert!(out.contains("data-pcmd=\"play:a&quot;b.mp3\""), "escaped: {out}");
        // The raw quote must not appear unescaped inside the attribute.
        assert!(!out.contains("data-pcmd=\"play:a\"b"), "no attribute breakout: {out}");
    }

    #[test]
    fn comments_are_preserved_and_not_parsed() {
        let f = fields_of(&[("Front", "x")]);
        let ctx = RenderContext::default();
        assert_eq!(
            render_side("a<!--{{Front}}-->b{{Front}}", &f, &ctx, Side::Front, None),
            "a<!--{{Front}}-->bx"
        );
    }

    #[test]
    fn cloze_conditionals_follow_ordinals() {
        let f = fields_of(&[("Text", "{{c1::a}}{{c3::b}}")]);
        let ctx = RenderContext {
            cloze_ord: Some(2),
            ..RenderContext::default()
        };
        // c1 and c3 exist; c2 does not.
        assert_eq!(
            render_side("{{#c1}}1{{/c1}}{{#c2}}2{{/c2}}{{#c3}}3{{/c3}}", &f, &ctx, Side::Front, None),
            "13"
        );
    }
}
