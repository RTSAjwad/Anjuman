//! `GET /cards/{id}/frame` — the server-owned sandboxed card document
//! (stage 12, Phase 8). Asserts the document shape, the sandbox attribute, the
//! absolute media URLs + night mode, and study-access gating.

mod common;

use anjuman_contracts::study::CardFrame;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use tower::ServiceExt;

async fn get_frame(
    app: &common::TestApp,
    card_id: i64,
    query: &str,
    token: &str,
) -> (StatusCode, Option<CardFrame>) {
    let res = app
        .app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/cards/{card_id}/frame?{query}"))
                // Present a Host so the server builds absolute media URLs.
                .header("host", "127.0.0.1:3000")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    let frame = serde_json::from_slice(&bytes).ok();
    (status, frame)
}

#[tokio::test]
async fn card_frame_is_a_sandboxed_document_with_absolute_media() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;

    let (student_id, token) = common::create_user(&app, common::UserRole::Student).await;
    let card_id = common::seed_studiable_card(&app, student_id, "review", 0, 5, 0).await;

    // Attach a media row + reference it from the note's Front field.
    let note_id: i64 = sqlx::query_scalar("SELECT note_id FROM cards WHERE id = $1")
        .bind(card_id)
        .fetch_one(&app.db)
        .await
        .unwrap();
    let media_id: i64 = sqlx::query_scalar(
        "INSERT INTO media (school_id, original_name, mime, size, sha256, storage_path) \
         VALUES (1, 'pic.png', 'image/png', 3, 'abc', '1/abc') RETURNING id",
    )
    .fetch_one(&app.db)
    .await
    .unwrap();
    sqlx::query("UPDATE notes SET fields_json = $1 WHERE id = $2")
        .bind(sqlx::types::Json(
            serde_json::json!({"Front": "<img src=\"pic.png\">Q", "Back": "A"}),
        ))
        .bind(note_id)
        .execute(&app.db)
        .await
        .unwrap();

    // Front, light mode.
    let (status, frame) = get_frame(&app, card_id, "side=front&night=false", &token).await;
    assert_eq!(status, StatusCode::OK);
    let frame = frame.expect("CardFrame body");
    assert_eq!(frame.sandbox, "allow-scripts");
    assert!(!frame.sandbox.contains("allow-same-origin"));
    assert!(frame.srcdoc.starts_with("<!doctype html>"));
    assert!(
        frame.srcdoc.contains("Content-Security-Policy"),
        "srcdoc must carry the CSP"
    );
    assert!(frame.srcdoc.contains("window.pycmd"), "shim must be injected");
    assert!(frame.srcdoc.contains("Q"), "rendered front field");
    assert!(
        frame
            .srcdoc
            .contains(&format!("http://127.0.0.1:3000/media/{media_id}")),
        "media URLs must be absolute (srcdoc: {})",
        frame.srcdoc
    );
    assert!(!frame.srcdoc.contains("nightMode"));
    // Identity is echoed for stale-response rejection.
    assert_eq!(frame.card_id, card_id);
    assert_eq!(frame.side, "front");
    assert!(!frame.night);
    // The media map is injected for internal `pycmd("play:…")` playback.
    assert!(frame.srcdoc.contains("window.__anjumanMedia"), "media map");
    assert!(frame.srcdoc.contains("pic.png"));
    assert!(frame.srcdoc.contains("new Audio(url)"), "shim play logic");

    // Back, night mode.
    let (status, frame) = get_frame(&app, card_id, "side=back&night=true", &token).await;
    assert_eq!(status, StatusCode::OK);
    let frame = frame.expect("CardFrame body");
    assert!(frame.srcdoc.contains("A"), "rendered back field");
    assert!(
        frame.srcdoc.contains("nightMode"),
        "night=true must emit the nightMode class"
    );
    assert_eq!(frame.card_id, card_id);
    assert_eq!(frame.side, "back");
    assert!(frame.night);

    // Unknown side falls back to front (still 200).
    let (status, _) = get_frame(&app, card_id, "side=bogus", &token).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn sound_tag_renders_a_replay_control() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;

    let (student_id, token) = common::create_user(&app, common::UserRole::Student).await;
    let card_id = common::seed_studiable_card(&app, student_id, "review", 0, 5, 0).await;
    let note_id: i64 = sqlx::query_scalar("SELECT note_id FROM cards WHERE id = $1")
        .bind(card_id)
        .fetch_one(&app.db)
        .await
        .unwrap();

    // A media row + a `[sound:]` reference in the Front field.
    let media_id: i64 = sqlx::query_scalar(
        "INSERT INTO media (school_id, original_name, mime, size, sha256, storage_path) \
         VALUES (1, 'clip.mp3', 'audio/mpeg', 3, 'abc', '1/abc') RETURNING id",
    )
    .fetch_one(&app.db)
    .await
    .unwrap();
    sqlx::query("UPDATE notes SET fields_json = $1 WHERE id = $2")
        .bind(sqlx::types::Json(
            serde_json::json!({"Front": "[sound:clip.mp3] word", "Back": "A"}),
        ))
        .bind(note_id)
        .execute(&app.db)
        .await
        .unwrap();

    let (status, frame) = get_frame(&app, card_id, "side=front", &token).await;
    assert_eq!(status, StatusCode::OK);
    let frame = frame.expect("CardFrame body");

    // The sound is an Anki-style replay control wired to `play:clip.mp3`…
    assert!(
        frame.srcdoc.contains("class=\"replay-button soundLink\""),
        "replay control rendered: {}",
        frame.srcdoc
    );
    assert!(
        frame.srcdoc.contains("data-pcmd=\"play:clip.mp3\""),
        "control wired to play:<name>: {}",
        frame.srcdoc
    );
    // …the media name is in the injected map (absolute signed URL)…
    assert!(frame.srcdoc.contains("window.__anjumanMedia"));
    assert!(frame.srcdoc.contains("clip.mp3"));
    assert!(
        frame.srcdoc.contains(&format!("/media/{media_id}")),
        "signed media URL present: {}",
        frame.srcdoc
    );
    // …not a bare, attribute-less <audio>, and no literal tag.
    assert!(!frame.srcdoc.contains("<audio"), "no bare <audio>: {}", frame.srcdoc);
    assert!(!frame.srcdoc.contains("[sound:"), "no literal tag: {}", frame.srcdoc);
}

#[tokio::test]
async fn later_template_keeps_base_card_class_in_night_frame() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;
    let (student_id, token) = common::create_user(&app, common::UserRole::Student).await;

    // Deck owned by the student (studyable).
    let deck_id: i64 = sqlx::query_scalar(
        "INSERT INTO decks (school_id, title, created_by) VALUES (1, 'Styled', $1) RETURNING id",
    )
    .bind(student_id)
    .fetch_one(&app.db)
    .await
    .unwrap();

    // A note type whose styling only targets `.card` (no .card1/.card2), with two
    // templates; the card is on ord 1.
    let note_type_id: i64 = sqlx::query_scalar(
        "INSERT INTO note_types (school_id, name, field_names, styling) \
         VALUES (1, $1, '[\"Front\",\"Back\"]', '.card { color: red; }') RETURNING id",
    )
    .bind(uuid::Uuid::new_v4().to_string())
    .fetch_one(&app.db)
    .await
    .unwrap();
    let tpl0: i64 = sqlx::query_scalar(
        "INSERT INTO note_type_templates (note_type_id, ord, name, front_pattern, back_pattern) \
         VALUES ($1, 0, 'Listen', '{{Front}}', '{{Front}}<hr>{{Back}}') RETURNING id",
    )
    .bind(note_type_id)
    .fetch_one(&app.db)
    .await
    .unwrap();
    let tpl1: i64 = sqlx::query_scalar(
        "INSERT INTO note_type_templates (note_type_id, ord, name, front_pattern, back_pattern) \
         VALUES ($1, 1, 'Read', '{{Front}}', '{{Front}}<hr>{{Back}}') RETURNING id",
    )
    .bind(note_type_id)
    .fetch_one(&app.db)
    .await
    .unwrap();
    let _ = tpl0;
    let note_id: i64 = sqlx::query_scalar(
        "INSERT INTO notes (note_type_id, fields_json) VALUES ($1, '{\"Front\":\"Q\",\"Back\":\"A\"}') RETURNING id",
    )
    .bind(note_type_id)
    .fetch_one(&app.db)
    .await
    .unwrap();
    let card_id: i64 = sqlx::query_scalar(
        "INSERT INTO cards (note_id, deck_id, template_id) VALUES ($1, $2, $3) RETURNING id",
    )
    .bind(note_id)
    .bind(deck_id)
    .bind(tpl1)
    .fetch_one(&app.db)
    .await
    .unwrap();

    let (status, frame) = get_frame(&app, card_id, "side=front&night=true", &token).await;
    assert_eq!(status, StatusCode::OK);
    let frame = frame.expect("CardFrame body");
    // The note type's `.card` styling is injected; Anki's structure puts
    // `card card2` on `<body>` (with `nightMode`) and the side, unwrapped, in
    // `#qa` — so the reading template is styled exactly like the listening one.
    assert!(
        frame.srcdoc.contains(".card { color: red; }"),
        "styling must be injected: {}",
        frame.srcdoc
    );
    assert!(
        frame.srcdoc.contains("<body class=\"card card2 nightMode night_mode\">"),
        "ord-1 body must carry card card2 + night classes: {}",
        frame.srcdoc
    );
    assert!(
        frame.srcdoc.contains("<div id=\"qa\">Q</div>"),
        "content must live unwrapped in #qa: {}",
        frame.srcdoc
    );
    assert!(
        !frame.srcdoc.contains("<div class=\"card "),
        "no content .card wrapper in the frame: {}",
        frame.srcdoc
    );
}

#[tokio::test]
async fn autoplay_follows_dont_play_audio_automatically() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;

    let (student_id, token) = common::create_user(&app, common::UserRole::Student).await;
    let card_id = common::seed_studiable_card(&app, student_id, "review", 0, 5, 0).await;
    let deck_id: i64 = sqlx::query_scalar("SELECT deck_id FROM cards WHERE id = $1")
        .bind(card_id)
        .fetch_one(&app.db)
        .await
        .unwrap();

    // Default preset (no explicit options) → autoplay on.
    let (status, frame) = get_frame(&app, card_id, "side=front", &token).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        frame.unwrap().srcdoc.contains("window.__anjumanAutoPlay = true"),
        "audio autoplays by default"
    );

    // A preset that opts out turns autoplay off.
    let preset_id: i64 = sqlx::query_scalar(
        "INSERT INTO deck_options (school_id, name, dont_play_audio_automatically) \
         VALUES (1, $1, TRUE) RETURNING id",
    )
    .bind(uuid::Uuid::new_v4().to_string())
    .fetch_one(&app.db)
    .await
    .unwrap();
    sqlx::query("UPDATE decks SET options_id = $1 WHERE id = $2")
        .bind(preset_id)
        .bind(deck_id)
        .execute(&app.db)
        .await
        .unwrap();

    let (status, frame) = get_frame(&app, card_id, "side=front", &token).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        frame.unwrap().srcdoc.contains("window.__anjumanAutoPlay = false"),
        "dont_play_audio_automatically disables autoplay"
    );
}

#[tokio::test]
async fn card_frame_requires_study_access() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;

    let (owner_id, _owner_token) = common::create_user(&app, common::UserRole::Student).await;
    let card_id = common::seed_studiable_card(&app, owner_id, "review", 0, 5, 0).await;

    // A different student with no relationship to the deck cannot get the frame.
    let (_other, other_token) = common::create_user(&app, common::UserRole::Student).await;
    let (status, _) = get_frame(&app, card_id, "side=front", &other_token).await;
    assert!(
        status.is_client_error(),
        "expected 4xx for a non-studyable deck, got {status}"
    );
}

/// Seed a card whose back template references only `{{Back}}` (so the front
/// sound isn't re-rendered into the back side's own sounds), with the given
/// fields and media rows. Returns `(card_id, deck_id)`.
async fn seed_audio_card(
    app: &common::TestApp,
    student_id: i64,
    front: &str,
    back: &str,
    sounds: &[&str],
) -> (i64, i64) {
    let card_id = common::seed_studiable_card(app, student_id, "review", 0, 5, 0).await;
    let (note_id, deck_id, template_id): (i64, i64, i64) = sqlx::query_as(
        "SELECT note_id, deck_id, template_id FROM cards WHERE id = $1",
    )
    .bind(card_id)
    .fetch_one(&app.db)
    .await
    .unwrap();

    sqlx::query("UPDATE note_type_templates SET back_pattern = '{{Back}}' WHERE id = $1")
        .bind(template_id)
        .execute(&app.db)
        .await
        .unwrap();

    for name in sounds {
        sqlx::query(
            "INSERT INTO media (school_id, original_name, mime, size, sha256, storage_path) \
             VALUES (1, $1, 'audio/mpeg', 3, 'abc', '1/abc') \
             ON CONFLICT (school_id, original_name) DO NOTHING",
        )
        .bind(name)
        .execute(&app.db)
        .await
        .unwrap();
    }

    sqlx::query("UPDATE notes SET fields_json = $1 WHERE id = $2")
        .bind(sqlx::types::Json(
            serde_json::json!({ "Front": front, "Back": back }),
        ))
        .bind(note_id)
        .execute(&app.db)
        .await
        .unwrap();

    (card_id, deck_id)
}

#[tokio::test]
async fn back_replay_includes_question_audio_when_only_front_has_sound() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;
    let (student_id, token) = common::create_user(&app, common::UserRole::Student).await;
    let (card_id, deck_id) =
        seed_audio_card(&app, student_id, "[sound:q.mp3] Q", "A", &["q.mp3"]).await;

    // Front replays its own sound.
    let (status, frame) = get_frame(&app, card_id, "side=front", &token).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        frame.unwrap().srcdoc.contains("window.__anjumanReplay = [\"q.mp3\"]"),
        "front replay queue = front sound"
    );

    // The answer has no own sound, but replay includes the question audio.
    let (status, frame) = get_frame(&app, card_id, "side=back", &token).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        frame.unwrap().srcdoc.contains("window.__anjumanReplay = [\"q.mp3\"]"),
        "back replay queue includes the front sound"
    );

    // `skip_question_when_replaying_answer` → the back replays only its own (none).
    let preset_id: i64 = sqlx::query_scalar(
        "INSERT INTO deck_options (school_id, name, skip_question_when_replaying_answer) \
         VALUES (1, $1, TRUE) RETURNING id",
    )
    .bind(uuid::Uuid::new_v4().to_string())
    .fetch_one(&app.db)
    .await
    .unwrap();
    sqlx::query("UPDATE decks SET options_id = $1 WHERE id = $2")
        .bind(preset_id)
        .bind(deck_id)
        .execute(&app.db)
        .await
        .unwrap();

    let (status, frame) = get_frame(&app, card_id, "side=back", &token).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        frame.unwrap().srcdoc.contains("window.__anjumanReplay = []"),
        "skip_question_when_replaying_answer drops the question audio"
    );
}

#[tokio::test]
async fn back_replay_concatenates_question_then_answer_audio() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;
    let (student_id, token) = common::create_user(&app, common::UserRole::Student).await;
    let (card_id, _deck) = seed_audio_card(
        &app,
        student_id,
        "[sound:q.mp3] Q",
        "[sound:a.mp3] A",
        &["q.mp3", "a.mp3"],
    )
    .await;

    let (status, frame) = get_frame(&app, card_id, "side=back", &token).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        frame
            .unwrap()
            .srcdoc
            .contains("window.__anjumanReplay = [\"q.mp3\",\"a.mp3\"]"),
        "back replay = question then answer audio"
    );
}

#[tokio::test]
async fn frame_echoes_and_applies_card_dark_style() {
    let _guard = common::db_guard().await;
    let app = common::TestApp::new().await;
    let (student_id, token) = common::create_user(&app, common::UserRole::Student).await;
    let card_id = common::seed_studiable_card(&app, student_id, "review", 0, 5, 0).await;

    // Default (no param) → Anki tokens.
    let (status, frame) = get_frame(&app, card_id, "side=front&night=true", &token).await;
    assert_eq!(status, StatusCode::OK);
    let frame = frame.expect("frame");
    assert_eq!(frame.card_dark_style, "anki");
    assert!(
        frame
            .srcdoc
            .contains("<body class=\"card card1 nightMode night_mode\">"),
        "{}",
        frame.srcdoc
    );
    assert!(frame.srcdoc.contains("--canvas: #2c2c2c"), "{}", frame.srcdoc);

    // AnkiDroid (black canvas).
    let (status, frame) = get_frame(
        &app,
        card_id,
        "side=front&night=true&card_dark_style=ankidroid",
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let frame = frame.expect("frame");
    assert_eq!(frame.card_dark_style, "ankidroid");
    assert!(
        frame
            .srcdoc
            .contains("<body class=\"card card1 night_mode nightMode\">"),
        "{}",
        frame.srcdoc
    );
    assert!(frame.srcdoc.contains("background-color: #000"), "{}", frame.srcdoc);

    // AnkiDroid Dark.
    let (_status, frame) = get_frame(
        &app,
        card_id,
        "side=front&night=true&card_dark_style=ankidroid-dark",
        &token,
    )
    .await;
    let frame = frame.expect("frame");
    assert_eq!(frame.card_dark_style, "ankidroid-dark");
    assert!(frame.srcdoc.contains("ankidroid_dark_mode"), "{}", frame.srcdoc);
    assert!(frame.srcdoc.contains("#303030"), "{}", frame.srcdoc);

    // Anjuman (app-chrome palette, same class set as Anki).
    let (_status, frame) = get_frame(
        &app,
        card_id,
        "side=front&night=true&card_dark_style=anjuman",
        &token,
    )
    .await;
    let frame = frame.expect("frame");
    assert_eq!(frame.card_dark_style, "anjuman");
    assert!(
        frame
            .srcdoc
            .contains("<body class=\"card card1 nightMode night_mode\">"),
        "{}",
        frame.srcdoc
    );
    assert!(frame.srcdoc.contains("--canvas: oklch(0.145 0 0)"), "{}", frame.srcdoc);

    // Unknown → anki.
    let (_status, frame) = get_frame(
        &app,
        card_id,
        "side=front&night=true&card_dark_style=bogus",
        &token,
    )
    .await;
    assert_eq!(frame.expect("frame").card_dark_style, "anki");

    // Light mode ignores the style (still echoed, but no night classes/base).
    let (_status, frame) = get_frame(
        &app,
        card_id,
        "side=front&night=false&card_dark_style=ankidroid",
        &token,
    )
    .await;
    let frame = frame.expect("frame");
    assert_eq!(frame.card_dark_style, "ankidroid");
    assert!(
        frame.srcdoc.contains("<body class=\"card card1\">"),
        "{}",
        frame.srcdoc
    );
    assert!(!frame.srcdoc.contains("nightMode"), "{}", frame.srcdoc);
}
