// Route definitions.

use axum::{
    Router,
    extract::DefaultBodyLimit,
    routing::{delete, get, patch, post},
};
use tower_http::cors::{Any, CorsLayer};
use utoipa::OpenApi;
use utoipa_swagger_ui::SwaggerUi;

use crate::{
    handlers::{
        admin_users, analytics, card_browser, card_mod, classes, dashboard, deck_options_handler,
        decks, health, import, login, logout, me, note_types_handler, notes, preferences, reviews,
        search_users, stats, study, tags, users,
    },
    media,
    openapi::ApiDoc,
    state::AppState,
};

pub fn router(state: AppState) -> Router {
    // CORS: permissive, for local development only. The React shell dev server
    // hosts on a different origin (127.0.0.1:5173) than the server
    // (127.0.0.1:3000), so the browser's same-origin policy blocks every fetch
    // without these headers. Tighten the origin list before production.
    let cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods(Any)
        .allow_headers(Any);

    Router::new()
        // OpenAPI / Swagger UI (documentation only)
        .merge(
            SwaggerUi::new("/api-docs")
                .url("/api-docs/openapi.json", ApiDoc::openapi()),
        )
        // Public
        .route("/health", get(health::health))
        // Media (signed capability URLs; public — no bearer needed)
        .route("/media/{id}", get(media::get_media))
        // Anki import (raw `.apkg` body; raised body limit for large decks)
        .route(
            "/import",
            post(import::import_deck).layer(DefaultBodyLimit::max(512 * 1024 * 1024)),
        )
        // Auth
        .route("/auth/login", post(login::login))
        .route("/auth/logout", post(logout::logout))
        // Users
        .route("/users/search", get(search_users::search_users))
        .route("/users", get(admin_users::list_users))
        .route("/users", post(users::create_user))
        .route("/users/{id}", get(admin_users::get_user))
        .route("/users/{id}", patch(admin_users::update_user))
        .route("/users/{id}", delete(admin_users::delete_user))
        .route("/me", get(me::me))
        // Preferences
        .route("/preferences", get(preferences::get_preferences))
        .route("/preferences", patch(preferences::update_preferences))
        // Classes
        .route("/classes", get(classes::list_classes))
        .route("/classes", post(classes::create_class))
        .route("/classes/{id}", get(classes::get_class))
        .route("/classes/{id}/rename", patch(classes::rename_class))
        .route("/classes/{id}/archive", post(classes::archive_class))
        .route("/classes/{id}", delete(classes::delete_class))
        .route("/classes/{id}/roster", get(classes::view_roster))
        .route("/classes/{id}/members", post(classes::add_member))
        .route(
            "/classes/{id}/members/{user_id}",
            delete(classes::remove_member),
        )
        // Study
        .route("/decks/{id}/study", get(study::deck_study))
        .route("/decks/{id}/study", post(study::deck_study_advance))
        // Card browser
        .route("/cards", get(card_browser::browse_cards))
        // Sandboxed card frame (server-owned srcdoc; study-gated)
        .route("/cards/{card_id}/frame", get(study::card_frame))
        // Reviews
        .route("/reviews", post(reviews::submit_review))
        .route("/cards/{card_id}/flag", patch(reviews::set_flag))
        // Card modification (suspend / bury / reschedule)
        .route("/cards/{card_id}/suspend", post(card_mod::suspend))
        .route("/cards/{card_id}/unsuspend", post(card_mod::unsuspend))
        .route("/cards/{card_id}/bury", post(card_mod::bury))
        .route("/cards/{card_id}/unbury", post(card_mod::unbury))
        .route("/cards/{card_id}/reschedule", patch(card_mod::reschedule))
        .route("/cards/{card_id}/reset", post(card_mod::reset))
        .route("/cards/{card_id}/position", patch(card_mod::reposition))
        .route("/notes/{note_id}/bury", post(card_mod::bury_note))
        .route("/notes/{note_id}/suspend", post(card_mod::suspend_note))
        .route("/notes/{note_id}/unbury", post(card_mod::unbury_note))
        .route("/notes/{note_id}/unsuspend", post(card_mod::unsuspend_note))
        // Move a card to another deck
        .route("/cards/{card_id}/deck", patch(card_mod::move_card))
        // Deck options (presets)
        .route(
            "/deck-options",
            get(deck_options_handler::list_deck_options),
        )
        .route(
            "/deck-options",
            post(deck_options_handler::create_deck_options),
        )
        .route(
            "/deck-options/{id}",
            get(deck_options_handler::get_deck_options),
        )
        .route(
            "/deck-options/{id}",
            patch(deck_options_handler::update_deck_options),
        )
        .route(
            "/deck-options/{id}",
            delete(deck_options_handler::delete_deck_options),
        )
        // Analytics
        // Dashboard
        .route("/dashboard", get(dashboard::dashboard))
        .route("/stats", get(stats::stats))
        .route("/stats/bundle", get(stats::stats_bundle))
        .route("/stats/answer-buttons", get(stats::answer_buttons))
        .route("/stats/review-counts", get(stats::review_counts))
        .route("/stats/hours", get(stats::hours))
        .route("/stats/intervals", get(stats::intervals))
        .route("/stats/retention", get(stats::retention))
        .route("/stats/retention-table", get(stats::retention_table))
        .route("/stats/future-due", get(stats::future_due))
        .route("/stats/added", get(stats::added))
        .route("/stats/retrievability", get(stats::retrievability))
        .route("/stats/activity", get(stats::activity))
        .route("/stats/export", get(stats::export))
        .route("/analytics/cards", get(analytics::card_difficulty))
        .route("/analytics/me", get(analytics::my_stats))
        .route("/analytics/me/daily", get(analytics::my_daily))
        .route("/analytics/classes/{id}", get(analytics::class_analytics))
        .route(
            "/analytics/classes/{id}/students/{student_id}",
            get(analytics::student_detail),
        )
        // Decks
        .route("/decks", get(decks::list_decks))
        .route("/decks", post(decks::create_deck))
        .route("/decks/counts", get(decks::deck_counts))
        .route("/decks/{id}", get(decks::get_deck))
        .route("/decks/{id}/rename", patch(decks::rename_deck))
        .route("/decks/{id}/options", patch(decks::set_deck_options))
        .route("/decks/{id}", delete(decks::delete_deck))
        .route("/decks/{id}/duplicate", post(decks::duplicate_deck))
        .route("/decks/{id}/share", post(decks::share_deck))
        .route("/decks/{id}/share/{user_id}", delete(decks::unshare_deck))
        .route("/decks/{id}/owner", patch(decks::transfer_owner))
        .route("/decks/{id}/classes", post(decks::add_deck_to_class))
        .route("/decks/{id}/classes", get(decks::list_deck_classes))
        .route(
            "/decks/{id}/classes/{class_id}",
            delete(decks::remove_deck_from_class),
        )
        // Note Types
        .route("/note-types", get(note_types_handler::list_note_types))
        .route("/note-types/{id}", get(note_types_handler::get_note_type))
        .route(
            "/note-types/{id}/clone",
            post(note_types_handler::clone_note_type),
        )
        .route(
            "/note-types/{id}",
            patch(note_types_handler::update_note_type),
        )
        .route(
            "/note-types/{id}",
            delete(note_types_handler::delete_note_type),
        )
        // Templates (under a note type)
        .route(
            "/note-types/{id}/templates",
            post(note_types_handler::create_template),
        )
        .route(
            "/note-types/{id}/templates/{template_id}",
            patch(note_types_handler::update_template),
        )
        .route(
            "/note-types/{id}/templates/{template_id}",
            delete(note_types_handler::delete_template),
        )
        .route(
            "/note-types/{id}/templates/order",
            patch(note_types_handler::reorder_templates),
        )
        // Notes (note-centric)
        .route("/notes", post(notes::create_note))
        .route("/notes", get(notes::list_notes))
        .route("/notes/{note_id}", get(notes::get_note))
        .route("/notes/{note_id}", patch(notes::update_note))
        .route("/notes/{note_id}", delete(notes::delete_note))
        // Note tags
        .route("/tags", get(tags::list_tags))
        .route("/tags/tree", get(tags::tag_tree))
        .route("/tags/stats", get(tags::unused_tags_stats))
        .route("/tags/find-replace", post(tags::find_replace_tags))
        .route("/tags", delete(tags::clear_unused_tags))
        .route("/tags/{id}", patch(tags::rename_tag))
        .route("/notes/{note_id}/tags", post(tags::add_tags))
        .route("/notes/{note_id}/tags", delete(tags::remove_tags))
        .layer(cors)
        .with_state(state)
}
