//! Phase 3 renderer parity — integration tests for the public render API and
//! the media-name resolver.

mod common;

use anjuman_server::note_types::{self, NoteFields, RenderContext};
use anjuman_contracts::note_types::Template;

fn fields(pairs: &[(&str, &str)]) -> NoteFields {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), serde_json::Value::String((*v).to_string())))
        .collect()
}

fn cloze_template() -> Template {
    Template {
        id: 1,
        ord: 0,
        name: "Cloze".to_string(),
        front_pattern: "{{cloze:Text}} {{#Tags}}<footer>{{Tags}}</footer>{{/Tags}}".to_string(),
        back_pattern: "{{cloze:Text}}<hr>{{FrontSide}}".to_string(),
    }
}

#[test]
fn renders_cloze_specials_and_filters() {
    let f = fields(&[
        ("Text", "{{c1::alpha}} and {{c2::beta}}"),
        ("Extra", "<b>x</b>"),
    ]);
    let media = std::collections::HashMap::new();
    let ctx = RenderContext {
        tags: vec!["bio".to_string(), "cells".to_string()],
        type_name: "Cloze".to_string(),
        deck_name: "Root::Child".to_string(),
        card_name: "Cloze".to_string(),
        card_flag: String::new(),
        cloze_ord: Some(0),
        media: Some(&media),
    };
    let rendered =
        note_types::render_card_with_context(&[cloze_template()], 1, &f, &ctx).expect("render");

    // Front hides the active cloze, reveals the other, expands Tags.
    assert!(rendered.front.contains("[...] and beta"), "{}", rendered.front);
    assert!(rendered.front.contains("bio cells"), "{}", rendered.front);
    // Back reveals the active cloze and includes the FrontSide.
    assert!(
        rendered.back.contains("<span class=\"cloze\">alpha</span>"),
        "{}",
        rendered.back
    );
    // `{{Extra}}` isn't referenced by this template; nothing unresolved leaks.
    assert!(!rendered.front.contains("{{"), "{}", rendered.front);
    assert!(!rendered.back.contains("{{"), "{}", rendered.back);
}

#[tokio::test]
async fn resolves_media_names_to_urls() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;

    let id: i64 = sqlx::query_scalar(
        "INSERT INTO media (school_id, original_name, mime, size, sha256, storage_path) \
         VALUES (1, 'a.png', 'image/png', 3, 'deadbeef', '1/deadbeef') \
         ON CONFLICT (school_id, original_name) DO UPDATE SET mime = EXCLUDED.mime \
         RETURNING id",
    )
    .fetch_one(&app.db)
    .await
    .expect("insert media");

    let f = fields(&[("Front", "<img src=\"a.png\"> and [sound:a.mp3]")]);
    let map = note_types::resolve_media_for_fields(&app.db, 1, &f).await;

    let url = map.get("a.png").expect("resolved a.png");
    assert!(
        url.starts_with(&format!("/media/{id}?exp=")),
        "unexpected url: {url}"
    );
    assert!(url.contains("&sig="), "unexpected url: {url}");
    // A missing media name resolves to nothing.
    assert!(map.get("a.mp3").is_none());
}
