//! Core application logic (Elm-style `Model` / `Event` / `ViewModel` / `Effect`).
//!
//! This module has **no knowledge of any UI**. It only declares what changes and
//! what side effects to perform; each shell decides *how* to render and execute.

use crux_core::{
    Command,
    macros::effect,
    render::{self, RenderOperation},
};
use crux_http::{command::Http, protocol::HttpRequest};
use std::collections::HashMap;

use crux_kv::protocol::KeyValueOperation;
use facet::Facet;
use serde::{Deserialize, Serialize};

use anjuman_contracts::auth::{LoginRequest, LoginResponse, Permissions, UserResponse};
use anjuman_contracts::analytics::{
    ActivityStats, AddedDay, AddedStats, AnswerButtonBucket, AnswerButtonCounts, AnswerButtonsStats,
    AttentionStudent, Breakdown, CardDifficultyReport, CardDifficultyRow, CardStateCounts,
    ClassAnalytics, ClassCard, DailyPoint, DashboardResponse, DayCount, DeckCoverage, DifficultCard,
    ExportResponse, FutureDueDay, FutureDueStats, HourBucket, HourCount, HourlyStats, IntervalStats,
    RetentionPoint, RetentionRow, RetentionStats, RetentionTable, RetrievabilityBin,
    RetrievabilityStats, ReviewCountDay, ReviewCounts, StatBucket, StateReviewCounts, StatsBundle,
    StatsPeriodSummary, StatsSummary, StudentDetail, StudentStats, StudentStatsWithEmail, TrendPoint,
};
use anjuman_contracts::classes::{
    AddMember, ClassResponse, CreateClass, MemberResponse, RenameClass, RosterResponse,
};
use anjuman_contracts::cards::{
    CardBrowserPage, CardBrowserQuery, CardBrowserResponse, CardModResponse, MoveCardBody,
    MoveCardResponse, NoteModResponse, RepositionBody, RepositionResponse, RescheduleBody,
};
use anjuman_contracts::decks::{
    AddDeckToClass, ClassInfo, CollaboratorResponse, CreateDeck, DeckCountsResponse,
    DeckDetailResponse, DeckResponse, DeleteDeckQuery, LimitMode, SetDeckOptions, ShareDeck,
    TransferOwner, UpdateDeck,
};
use anjuman_contracts::deck_options::{DeckOptions, UpdateDeckOptions};
use anjuman_contracts::note_types::NoteTypeResponse;
use anjuman_contracts::note_types::Template;
use anjuman_contracts::note_types::{CreateTemplate, ReorderTemplates, UpdateNoteType, UpdateTemplate};
use anjuman_contracts::notes::{
    CreateNote, ListNotesQuery, NoteBrowserPage, NoteResponse, UpdateNote,
};
use anjuman_contracts::preferences::{UpdatePreferences, UserPreferences};
use anjuman_contracts::reviews::{FlagResponse, ReviewResponse, SetFlag, SubmitReview};
use anjuman_contracts::MessageResponse;
use anjuman_contracts::import::{ImportDeckResponse, ImportNoteTypeResponse};
use anjuman_contracts::study::{CardFrame, StudyAdvance, StudyAdvanceBody, StudyCard, StudyCounts};
use anjuman_contracts::tags::{
    AddTags, FindReplaceTags, RemoveTags, RenameTag, Tag, TagNode, UnusedTagsResponse,
};
use anjuman_contracts::users::{SearchQuery, SearchResult};

/// The base URL of the Anjuman server.
///
/// Uses `127.0.0.1` rather than `localhost` to avoid the browser resolving
/// `localhost` to IPv6 `::1` first (the server binds IPv4 `127.0.0.1` only),
/// which would fail the connection even after CORS is configured.
const API_URL: &str = "http://127.0.0.1:3000";

/// The key under which the JWT is persisted (by the shell's KV capability).
const TOKEN_KEY: &str = "auth_token";

/// Percent-encode a query-string value (conservative: encodes everything except
/// unreserved characters). Used for the stats tag filter.
fn urlencoding(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Which sub-view of the selected deck is showing. This is the core-owned
/// source of truth for the deck "route" (the shell renders it, it doesn't hold
/// its own). `Study` is the default when re-opening a deck.
#[derive(Serialize, Deserialize, Facet, Default, Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum DeckView {
    #[default]
    Study,
    Options,
}

/// The single top-level route the user is on. This is the **core-owned** source
/// of truth for navigation — every shell renders `ViewModel.route`, and never
/// holds its own routing state.
///
/// The flat variants cover every top-level destination:
/// - `DeckList`    — the deck list (default when authenticated, nothing selected).
/// - `Cards`       — the card browser (US-4.12).
/// - `Notes`       — the notes browser (US-4.13).
/// - `Study`       — a deck, on its Study panel.
/// - `DeckOptions` — a deck, on its Options panel.
#[derive(Serialize, Deserialize, Facet, Default, Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum CurrentRoute {
    #[default]
    DeckList,
    Cards,
    Notes,
    Study,
    DeckOptions,
    NoteTypes,
    Classes,
    Dashboard,
}

/// The time window a single-user stats request covers (US-10.1), mirroring
/// Anki's Today / This Month / All Time toggle. Core-local `Facet` enum (the
/// wire vocabulary is `anjuman_contracts::analytics::StatsPeriod`; this is the
/// FFI-crossing form the shell sends via `Event::StatsRequested`).
#[derive(Serialize, Deserialize, Facet, Default, Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum StatsPeriod {
    Today,
    #[default]
    Month,
    /// ~90 days back (Anki's "3 months").
    ThreeMonths,
    /// ~365 days back (Anki's "1 year").
    Year,
    All,
}

impl StatsPeriod {
    /// The `period` query-string value.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Today => "today",
            Self::Month => "month",
            Self::ThreeMonths => "threemonths",
            Self::Year => "year",
            Self::All => "all",
        }
    }
}

/// A subject filter for the single-user stats (US-10.4): restrict to one deck,
/// one note type, and/or a tag. All-`None` means "everything".
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Eq, Debug)]
pub struct StatsFilter {
    pub deck_id: Option<i64>,
    pub note_type_id: Option<i64>,
    pub tag: Option<String>,
}

/// The entire application state.
#[derive(Default, Serialize, Deserialize)]
pub struct Model {
    /// The authenticated session, if any.
    pub auth: Auth,
    /// True while a login/restore round-trip is in flight (to show a spinner).
    pub busy: bool,
    /// A human-readable error from the last auth attempt, if any.
    pub error: Option<String>,
    /// Transient token carried from `RestoreSession` → `/me` → `MeResult` (the
    /// token is known at restore time but the user comes back from `/me`).
    pub pending_token: Option<String>,
    /// The signed-in user's decks (from `GET /decks`).
    pub decks: Vec<DeckResponse>,
    /// A human-readable error from the last decks fetch, if any.
    pub decks_error: Option<String>,
    /// True once the decks fetch has *settled* (a `DecksResult` was applied,
    /// success or error), regardless of how many decks resulted. Distinct from
    /// `decks.is_empty()` — a user with zero decks is still "loaded". Reset to
    /// false on `Logout` and while a fresh `DecksRequested` is in flight.
    pub decks_loaded: bool,
    /// The governance detail (owner + collaborators + classes) of the deck whose
    /// manage-collaborators dialog is open, from `GET /decks/{id}`.
    pub deck_detail: Option<DeckDetailResponse>,
    /// A human-readable error from the last deck-detail fetch, if any.
    pub deck_detail_error: Option<String>,
    /// School users returned by `GET /users/search` (the share/transfer picker).
    pub user_search: Vec<SearchResult>,
    /// A human-readable error from the last user search, if any.
    pub user_search_error: Option<String>,
    /// The deck the user has opened to study (null until one is selected).
    pub selected_deck: Option<DeckSummary>,
    /// Which sub-view of the selected deck is showing (Study or Options).
    pub selected_deck_view: DeckView,
    /// The top-level route the user is on (the single navigation source of
    /// truth). Derived in `view()` from selection + this explicit field.
    pub route: CurrentRoute,
    /// The card currently shown, if study has started and a card is due.
    pub current_card: Option<StudyCard>,
    /// Due counts for the deck being studied.
    pub counts: StudyCounts,
    /// A human-readable error from the last study request, if any.
    pub study_error: Option<String>,
    /// The server-built sandboxed document for the current card side, once
    /// requested (`StudyFrameRequested`). Cleared when the shown card changes.
    pub study_frame: Option<CardFrame>,
    /// A human-readable error from the last card-frame request, if any.
    pub study_frame_error: Option<String>,
    /// The `(card_id, side, night, card_dark_style)` of the most recent frame
    /// request, so a late response for a since-superseded request can be dropped.
    pub pending_frame: Option<(i64, String, bool, String)>,
    /// The selected deck's scheduling preset (from `GET /deck-options/{id}`),
    /// once fetched.
    pub deck_options: Option<DeckOptions>,
    /// A human-readable error from the last deck-options fetch, if any.
    pub deck_options_error: Option<String>,
    /// The school's reusable presets (from `GET /deck-options`), for the
    /// US-4.11 assign-preset affordance.
    pub presets: Vec<DeckOptions>,
    /// A human-readable error from the last preset-list fetch, if any.
    pub presets_error: Option<String>,
    /// The distinct tag namespace (from `GET /tags`), for the sidebar.
    pub tags: Vec<Tag>,
    /// The distinct tag namespace as a `::` tree (from `GET /tags/tree`).
    pub tag_tree: Vec<TagNode>,
    /// Number of unused (orphan) tags, from `GET /tags/stats`. Gates the sidebar's
    /// "Clear Unused Tags" affordance.
    pub unused_tags: i64,
    /// A human-readable error from the last tag-list fetch, if any.
    pub tags_error: Option<String>,
    /// A human-readable error from the last card action (bury/suspend/
    /// reschedule/flag) during study, if any.
    pub card_action_error: Option<String>,
    /// The card-browser result set + page info (from `GET /cards`).
    pub browser_cards: Vec<CardBrowserResponse>,
    pub browser_page: i64,
    pub browser_per_page: i64,
    pub browser_total: i64,
    /// The card currently selected in the browser (for per-card actions).
    pub browser_selected: Option<CardBrowserResponse>,
    /// The last filter used to fetch the browser (so actions can refresh).
    pub browser_filter: Option<CardBrowserFilter>,
    /// A human-readable error from the last card-browser fetch, if any.
    pub browser_error: Option<String>,
    /// The school's note types (from `GET /note-types`), for the browser's
    /// note-type filter dropdown (US-4.12 carve-out).
    pub note_types: Vec<NoteTypeResponse>,
    /// A human-readable error from the last note-types fetch, if any.
    pub note_types_error: Option<String>,
    /// The note type currently open in the note-type editor (full detail).
    pub selected_note_type: Option<NoteTypeResponse>,
    /// The caller's classes (from `GET /classes`).
    pub classes: Vec<ClassResponse>,
    /// The class roster currently open in the classes screen (class + members).
    pub selected_class: Option<RosterResponse>,
    /// A human-readable error from the last class request, if any.
    pub class_error: Option<String>,
    /// The teacher/admin dashboard (from `GET /dashboard`), if loaded.
    pub dashboard: Option<DashboardResponse>,
    /// The caller's own aggregate stats (from `GET /analytics/me`), if loaded.
    pub my_stats: Option<StudentStats>,
    /// The caller's daily breakdown (from `GET /analytics/me/daily`), if loaded.
    pub my_daily: Vec<DailyPoint>,
    /// Aggregate analytics for the class being inspected
    /// (`GET /analytics/classes/{id}`), if loaded.
    pub class_analytics: Option<ClassAnalytics>,
    /// Per-student detail (`GET /analytics/classes/{id}/students/{student_id}`).
    pub student_detail: Option<StudentDetail>,
    /// A human-readable error from the last dashboard/analytics request, if any.
    pub analytics_error: Option<String>,
    /// The caller's single-user stats summary (from `GET /stats`), if loaded.
    pub stats: Option<StatsSummary>,
    /// All three periods for one filter (from `GET /stats/bundle`), if loaded.
    pub stats_bundle: Option<StatsBundle>,
    /// Anki's grouped answer-buttons crosstab (from `GET /stats/answer-buttons`).
    pub answer_buttons_stats: Option<AnswerButtonsStats>,
    /// Anki's "Reviews" per-day counts/time graph (from `GET /stats/review-counts`).
    pub review_counts: Option<ReviewCounts>,
    /// Anki's "Hours" per-hour breakdown (from `GET /stats/hours`).
    pub hours_stats: Option<HourlyStats>,
    /// A human-readable error from the last stats request, if any.
    pub stats_error: Option<String>,
    /// The caller's interval/stability/difficulty stats (from `GET /stats/intervals`).
    pub interval_stats: Option<IntervalStats>,
    /// A human-readable error from the last intervals request, if any.
    pub interval_stats_error: Option<String>,
    /// The caller's retention stats (from `GET /stats/retention`).
    pub retention_stats: Option<RetentionStats>,
    /// Anki's true-retention table (from `GET /stats/retention-table`).
    pub retention_table: Option<RetentionTable>,
    /// Anki's "Future due" graph data (from `GET /stats/future-due`).
    pub future_due_stats: Option<FutureDueStats>,
    /// Anki's "Added" graph data (from `GET /stats/added`).
    pub added_stats: Option<AddedStats>,
    /// Anki's "Card retrievability" histogram (from `GET /stats/retrievability`).
    pub retrievability_stats: Option<RetrievabilityStats>,
    /// The caller's activity stats (from `GET /stats/activity`).
    pub activity: Option<ActivityStats>,
    /// The last CSV export payload (from `GET /stats/export`).
    pub export_data: Option<ExportResponse>,
    /// A deck's per-card difficulty report (from `GET /analytics/cards`).
    pub card_difficulty: Option<CardDifficultyReport>,
    /// A human-readable error from the last retention/activity/export/card request.
    pub stats_extra_error: Option<String>,
    /// The caller's server-side preferences (from `GET /preferences`), if loaded.
    pub preferences: Option<UserPreferences>,
    /// A human-readable error from the last preferences request, if any.
    pub preferences_error: Option<String>,
    /// The notes browser result set (from `GET /notes`).
    pub notes: Vec<NoteResponse>,
    /// Notes page info (page/per-page/total).
    pub notes_page: i64,
    pub notes_per_page: i64,
    pub notes_total: i64,
    /// The note currently selected in the browser (for editor/actions).
    pub notes_selected: Option<NoteResponse>,
    /// The last notes filter used, so create/save/delete can refresh.
    pub notes_filter: Option<NoteBrowserFilter>,
    /// A human-readable error from the last notes fetch, if any.
    pub notes_error: Option<String>,
    /// The note id currently being deleted, so `NoteDeleted(Ok)` can tell whether
    /// the deletion hit the in-study note (to advance/close the study loop).
    pub pending_note_delete: Option<i64>,
    /// The full note backing the in-study card, fetched on demand
    /// (`NoteDetailRequested`) so the shell can prefill a Duplicate-Note dialog
    /// (note type id, fields, tags, deck).
    pub study_note: Option<NoteResponse>,
    /// Result of the last successful Anki import (summary + feature report), or
    /// `None` until one completes. Cleared on logout.
    pub import_result: Option<ImportDeckResponse>,
    /// A human-readable error from the last import attempt, if any.
    pub import_error: Option<String>,
}

/// Authentication state.
#[derive(Default, Serialize, Deserialize, Debug, Clone)]
pub enum Auth {
    #[default]
    Unauthenticated,
    Authenticated {
        token: String,
        user: UserResponse,
    },
}

/// Actions the user (or a running effect) can trigger.
///
/// The `#[serde(skip)]`/`#[facet(skip)]` events are *core-local*: they carry
/// deserialized capability responses and never cross the FFI boundary (the shell
/// forwards raw bytes via `resolve`, and the core constructs these itself).
#[derive(Serialize, Deserialize, Facet, Debug, Clone)]
#[repr(C)]
pub enum Event {
    /// Submit the login form.
    LoginSubmit {
        email: String,
        password: String,
    },
    /// Attempt to restore a persisted session on startup.
    RestoreSession,
    /// Sign out (clear the stored token + drop session state).
    Logout,
    /// Fetch the signed-in user's decks (fired after a successful login/restore).
    DecksRequested,
    /// Import an Anki `.apkg` package (teacher/admin). `bytes` is the raw package
    /// body, read by the shell from the chosen file; `filename` is recorded as
    /// provenance. On success the core refreshes the deck list.
    ImportDeck {
        filename: String,
        bytes: Vec<u8>,
    },
    /// Completion of `ImportDeck` (core-local): carries the summary + report, or
    /// an error. Never crosses the FFI boundary.
    #[serde(skip)]
    #[facet(skip)]
    ImportDeckDone(#[facet(opaque)] crux_http::Result<crux_http::Response<ImportDeckResponse>>),
    /// Create a new deck (teacher/admin). `parent_id: None` = root deck.
    DeckCreate {
        title: String,
        description: Option<String>,
        parent_id: Option<i64>,
    },
    /// Delete a deck (teacher/admin, deck owner). When `cascade` is true, the
    /// deck and all its descendants are deleted; otherwise children are
    /// re-parented to the root and only the deck is removed.
    DeckDelete {
        deck_id: i64,
        cascade: bool,
    },
    /// Update a deck's details (title + description). `description: None` means
    /// "clear"; an empty-string description is also treated as "clear".
    DeckUpdate {
        deck_id: i64,
        title: String,
        description: Option<String>,
    },
    /// Move a deck under a new parent (or to the root). `parent_id: None` moves
    /// it to the root; `Some(id)` moves it under that deck. The server rejects
    /// cycles (moving a deck under its own descendant).
    DeckMove {
        deck_id: i64,
        parent_id: Option<i64>,
    },
    /// Fetch a deck's governance detail (owner + collaborators + classes) for the
    /// manage-collaborators dialog.
    DeckDetailRequested {
        deck_id: i64,
    },
    /// Share a deck with a teacher (adds a collaborator).
    DeckShare {
        deck_id: i64,
        user_id: i64,
    },
    /// Remove a collaborator from a deck.
    DeckUnshare {
        deck_id: i64,
        user_id: i64,
    },
    /// Transfer deck ownership to another teacher.
    DeckTransferOwner {
        deck_id: i64,
        user_id: i64,
    },
    /// Assign a deck to one of the caller's classes (grants study to its members).
    AddDeckToClass {
        deck_id: i64,
        class_id: i64,
    },
    /// Remove a deck from a class (revokes that class's members' study access).
    RemoveDeckFromClass {
        deck_id: i64,
        class_id: i64,
    },
    /// Search the school's teachers/admins (for the share/transfer picker).
    UsersSearchRequested {
        q: String,
    },
    /// Fetch the authoritative per-deck due counts (`GET /decks/counts`) — fired
    /// after a browser action that changes scheduling, so deck-list badges stay
    /// in sync without a full `GET /decks` round-trip.
    DecksCountsRequested,
    /// Open a deck (by id) to study it — records the selection and switches the
    /// shell from the list view to the study screen.
    OpenDeck {
        deck_id: i64,
    },
    /// Open a deck directly into its Options sub-view (deck-options screen).
    OpenDeckOptions {
        deck_id: i64,
    },
    /// Begin studying the selected deck: fetch the first due card (+ counts).
    StartStudy,
    /// Request a server-built, sandboxed HTML document for one side of a card
    /// (`GET /cards/{id}/frame`). `side` is `"front"` or `"back"`; `night`
    /// selects night-mode styling and `card_dark_style` chooses its palette
    /// (`"anki"`, `"ankidroid"`, `"ankidroid-dark"`; unknown → `"anki"`). The
    /// shell renders it as an `<iframe
    /// sandbox={view.study_frame.sandbox} srcdoc={view.study_frame.srcdoc}>` and
    /// hosts the `anki:*` / `pycmd` bridge.
    StudyFrameRequested {
        card_id: i64,
        side: String,
        night: bool,
        card_dark_style: String,
    },
    /// Completion of [`Event::StudyFrameRequested`] (core-local).
    #[serde(skip)]
    #[facet(skip)]
    StudyFrameDone(#[facet(opaque)] crux_http::Result<crux_http::Response<CardFrame>>),
    /// Fetch the selected deck's scheduling preset (its deck options), resolved
    /// via the deck's effective `options_id`.
    DeckOptionsRequested {
        deck_id: i64,
    },
    /// Save edits to the selected deck's preset (only `Some` fields are changed).
    DeckOptionsSave(DeckOptionsEdit),
    /// Assign the selected deck's scheduling preset (US-4.11). `options_id: 0`
    /// means "use the default".
    DeckOptionsAssign {
        deck_id: i64,
        options_id: i64,
    },
    /// Fetch the school's reusable presets (for the assign-preset affordance).
    DeckOptionsListRequested,
    /// Fetch the distinct tag namespace (for the sidebar).
    TagsRequested,
    /// Fetch the distinct tag namespace as a `::` tree (for the sidebar).
    TagTreeRequested,
    /// Clear unused tags (remove `tags` rows no note references) — the sidebar's
    /// "Clear Unused Tags" affordance (teacher/admin).
    ClearUnusedTags,
    /// Rename a tag (by id) — the server renames its whole `::`-subtree and
    /// merges onto an existing target (US-6.7).
    RenameTag {
        tag_id: i64,
        name: String,
    },
    /// Find-and-replace a substring across every tag name (US-6.8).
    FindReplaceTags {
        find: String,
        replace: String,
    },
    /// Fetch the number of unused (orphan) tags, for gating "Clear Unused Tags".
    TagsStatsRequested,
    /// Fetch the school's note types (for the card-browser note-type filter).
    NoteTypesRequested,
    /// Fetch a single note type's full detail (for the note-type editor).
    NoteTypeSelect {
        note_type_id: i64,
    },
    /// Clone (duplicate) an existing note type and its templates (Anki's
    /// "Add note type": there is no create-from-scratch).
    NoteTypeClone {
        note_type_id: i64,
    },
    /// Update a note type's name/field names/sort field/styling (all optional).
    NoteTypeUpdate {
        note_type_id: i64,
        name: Option<String>,
        field_names: Option<Vec<String>>,
        sort_field: Option<String>,
        styling: Option<String>,
    },
    /// Delete a note type (and its templates/notes/cards).
    NoteTypeDelete {
        note_type_id: i64,
    },
    /// Append a template to the selected note type.
    NoteTypeTemplateCreate {
        note_type_id: i64,
        name: String,
        front_pattern: String,
        back_pattern: String,
    },
    /// Edit a template's name/patterns.
    NoteTypeTemplateUpdate {
        note_type_id: i64,
        template_id: i64,
        name: Option<String>,
        front_pattern: Option<String>,
        back_pattern: Option<String>,
    },
    /// Delete a template (and its cards).
    NoteTypeTemplateDelete {
        note_type_id: i64,
        template_id: i64,
    },
    /// Reorder the selected note type's templates.
    NoteTypeTemplatesReorder {
        note_type_id: i64,
        template_ids: Vec<i64>,
    },
    /// Fetch the caller's classes (list).
    ClassesRequested,
    /// Fetch a single class's roster (class + members) for the class screen.
    ClassRosterRequested {
        class_id: i64,
    },
    /// Create a new class (teacher/admin).
    ClassCreate {
        name: String,
        description: Option<String>,
    },
    /// Rename a class (teacher/admin member).
    ClassRename {
        class_id: i64,
        name: String,
    },
    /// Toggle a class's archive status (teacher/admin member).
    ClassArchive {
        class_id: i64,
    },
    /// Delete a class (creator only — no admin trump).
    ClassDelete {
        class_id: i64,
    },
    /// Add a user to a class (teacher/admin member).
    ClassAddMember {
        class_id: i64,
        user_id: i64,
    },
    /// Remove a user from a class (teacher/admin member).
    ClassRemoveMember {
        class_id: i64,
        user_id: i64,
    },
    /// Fetch notes with a filter (page/filter/sort), the note analog of
    /// `CardsRequested`.
    NotesRequested {
        filter: NoteBrowserFilter,
    },
    /// Create a note (fields keyed by note-type field name → text value).
    NoteCreate {
        note_type_id: i64,
        deck_id: i64,
        fields: HashMap<String, String>,
        tags: Vec<String>,
    },
    /// Save edits to a note (only `Some` fields change).
    NoteSave {
        note_id: i64,
        note_type_id: Option<i64>,
        fields: Option<HashMap<String, String>>,
    },
    /// Delete a note (and its cards).
    NoteDelete {
        note_id: i64,
    },
    /// Add tags to a note (free-form names; the server normalises + dedups).
    NoteAddTags {
        note_id: i64,
        tags: Vec<String>,
    },
    /// Remove tags from a note (by name).
    NoteRemoveTags {
        note_id: i64,
        tags: Vec<String>,
    },
    /// Answer the current card with a rating (1-4: Again/Hard/Good/Easy).
    Answer {
        rating: i32,
    },
    /// Bury the current card until the next day-start.
    BuryCard,
    /// Bury all cards of the current card's note until the next day-start.
    BuryNote,
    /// Suspend the current card.
    SuspendCard,
    /// Unsuspend the current card.
    UnsuspendCard,
    /// Bury the current card until the next day-start.
    UnburyCard,
    /// Suspend all cards of the current card's note.
    SuspendNote,
    /// Reschedule the current card to `days` days from now (Anki "set due date").
    RescheduleCard {
        days: i64,
    },
    /// Set the current card's flag (0-7; 0 clears the flag).
    FlagCard {
        flag: i32,
    },
    /// Reset the current card's scheduling back to "new" (Anki "Forget"); then
    /// re-advances the study loop (the card is likely no longer the due card).
    ResetCard,
    /// Fetch the full note backing the in-study card (for Duplicate-Note prefill).
    NoteDetailRequested {
        note_id: i64,
    },
    /// Fetch the card browser (US-4.12) with the given filter.
    CardsRequested {
        filter: CardBrowserFilter,
    },
    /// Select a card in the browser (enables per-card actions).
    BrowserSelectCard {
        card_id: i64,
    },
    /// Select a note in the browser (enables the editor/actions).
    NoteBrowserSelectNote {
        note_id: i64,
    },
    /// Suspend a browser card by id.
    BrowserSuspendCard {
        card_id: i64,
    },
    /// Unsuspend a browser card by id.
    BrowserUnsuspendCard {
        card_id: i64,
    },
    /// Bury a browser card by id.
    BrowserBuryCard {
        card_id: i64,
    },
    /// Unbury a browser card by id.
    BrowserUnburyCard {
        card_id: i64,
    },
    /// Reschedule a browser card by id to `days` from now.
    BrowserRescheduleCard {
        card_id: i64,
        days: i64,
    },
    /// Reposition a new browser card (by id) to a new-card queue position.
    BrowserRepositionCard {
        card_id: i64,
        position: i64,
    },
    /// Grade a browser card now (regardless of due state) with a rating 1-4.
    BrowserGradeCard {
        card_id: i64,
        rating: i32,
    },
    /// Reset a browser card's scheduling back to "new" (Anki "Forget").
    BrowserResetCard {
        card_id: i64,
    },
    /// Move a browser card (by id) to another deck.
    BrowserMoveCard {
        card_id: i64,
        deck_id: i64,
    },
    /// Set a browser card's flag by id (0-7).
    BrowserFlagCard {
        card_id: i64,
        flag: i32,
    },
    /// Suspend a browser note (and its cards) by note id.
    BrowserSuspendNote {
        note_id: i64,
    },
    /// Unsuspend a browser note (and its cards) by note id.
    BrowserUnsuspendNote {
        note_id: i64,
    },
    /// Bury a browser note's cards until the next day-start, by note id.
    BrowserBuryNote {
        note_id: i64,
    },
    /// Unbury a browser note's cards, by note id.
    BrowserUnburyNote {
        note_id: i64,
    },
    /// Leave the study screen and return to the deck list: clear the selection
    /// and reset in-flight study state (keeps auth + deck data intact).
    CloseDeck,
    /// Navigate to the deck list (top-level nav — clears any open deck).
    ShowDeckList,
    /// Navigate to the card browser (top-level nav — clears any open deck).
    ShowCards,
    /// Navigate to the notes browser (top-level nav — clears any open deck).
    ShowNotes,
    /// Navigate to the note-type editor (top-level nav — clears any open deck).
    ShowNoteTypes,
    /// Navigate to the classes screen (top-level nav — clears any open deck).
    ShowClasses,
    /// Navigate to the dashboard screen (top-level nav — clears any open deck).
    ShowDashboard,

    // --- Dashboard / analytics (teacher/admin) ---

    /// Fetch the teacher dashboard (`GET /dashboard`).
    DashboardRequested,
    /// Fetch the caller's own aggregate stats (`GET /analytics/me`).
    MyStatsRequested,
    /// Fetch the caller's daily breakdown (`GET /analytics/me/daily`).
    MyDailyRequested,
    /// Fetch aggregate analytics for a class (`GET /analytics/classes/{id}`).
    ClassAnalyticsRequested {
        class_id: i64,
    },
    /// Fetch per-student detail (`GET /analytics/classes/{id}/students/{student_id}`).
    StudentDetailRequested {
        class_id: i64,
        student_id: i64,
    },

    // --- Single-user statistics (US-10.1) ---

    /// Fetch the caller's single-user stats summary (`GET /stats`).
    StatsRequested {
        period: StatsPeriod,
        filter: StatsFilter,
    },
    /// Fetch all three periods (today/month/all) for one filter in one call
    /// (`GET /stats/bundle`) — drives independent per-card period toggles.
    StatsBundleRequested {
        filter: StatsFilter,
    },
    /// Fetch Anki's grouped answer-buttons crosstab (`GET /stats/answer-buttons`).
    AnswerButtonsRequested {
        period: StatsPeriod,
        filter: StatsFilter,
    },
    /// Fetch Anki's "Reviews" per-day counts/time graph (`GET /stats/review-counts`).
    ReviewCountsRequested {
        period: StatsPeriod,
    },
    /// Fetch Anki's "Hours" per-hour breakdown (`GET /stats/hours`).
    HoursRequested {
        period: StatsPeriod,
    },
    /// Fetch the caller's interval/stability/difficulty stats (`GET /stats/intervals`).
    IntervalsRequested,
    /// Fetch the caller's retention stats (`GET /stats/retention`).
    RetentionRequested,
    /// Fetch Anki's true-retention table (`GET /stats/retention-table`).
    RetentionTableRequested,
    /// Fetch Anki's "Future due" graph (`GET /stats/future-due`).
    FutureDueRequested,
    /// Fetch Anki's "Added" graph (`GET /stats/added`).
    AddedRequested,
    /// Fetch Anki's "Card retrievability" histogram (`GET /stats/retrievability`).
    RetrievabilityRequested,
    /// Fetch the caller's activity stats (`GET /stats/activity`).
    ActivityRequested,
    /// Fetch a CSV export of the caller's daily review series (`GET /stats/export`).
    ExportRequested {
        period: StatsPeriod,
    },
    /// Fetch a deck's per-card difficulty report (`GET /analytics/cards`).
    CardDifficultyRequested {
        deck_id: i64,
    },

    // --- Preferences (US-4.19) ---

    /// Fetch the caller's server-side preferences (`GET /preferences`).
    PreferencesRequested,
    /// Save (partially update) the caller's server-side preferences
    /// (`PATCH /preferences`). `None` fields are left unchanged.
    PreferencesSave {
        learn_ahead_minutes: Option<i64>,
        day_start_hour: Option<i64>,
        timezone: Option<String>,
        timebox_time_limit: Option<i64>,
    },

    // --- Core-local completion events (never cross the FFI boundary) ---

    #[serde(skip)]
    #[facet(skip)]
    StudyStarted(#[facet(opaque)] crux_http::Result<crux_http::Response<StudyAdvance>>),

    #[serde(skip)]
    #[facet(skip)]
    DeckOptionsResult(#[facet(opaque)] crux_http::Result<crux_http::Response<DeckOptions>>),

    #[serde(skip)]
    #[facet(skip)]
    DeckOptionsSaved(#[facet(opaque)] crux_http::Result<crux_http::Response<DeckOptions>>),

    #[serde(skip)]
    #[facet(skip)]
    DeckOptionsListResult(#[facet(opaque)] crux_http::Result<crux_http::Response<Vec<DeckOptions>>>),

    #[serde(skip)]
    #[facet(skip)]
    DeckOptionsAssigned(#[facet(opaque)] crux_http::Result<crux_http::Response<DeckResponse>>),

    #[serde(skip)]
    #[facet(skip)]
    StudyAdvanced(#[facet(opaque)] crux_http::Result<crux_http::Response<StudyAdvance>>),

    #[serde(skip)]
    #[facet(skip)]
    DecksResult(#[facet(opaque)] crux_http::Result<crux_http::Response<Vec<DeckResponse>>>),

    #[serde(skip)]
    #[facet(skip)]
    DeckCreated(#[facet(opaque)] crux_http::Result<crux_http::Response<DeckResponse>>),

    #[serde(skip)]
    #[facet(skip)]
    DeckDeleted(#[facet(opaque)] crux_http::Result<crux_http::Response<MessageResponse>>),

    #[serde(skip)]
    #[facet(skip)]
    DeckUpdated(#[facet(opaque)] crux_http::Result<crux_http::Response<DeckResponse>>),

    #[serde(skip)]
    #[facet(skip)]
    DeckMoved(#[facet(opaque)] crux_http::Result<crux_http::Response<DeckResponse>>),

    #[serde(skip)]
    #[facet(skip)]
    DeckDetailResult(
        #[facet(opaque)] crux_http::Result<crux_http::Response<DeckDetailResponse>>,
    ),

    #[serde(skip)]
    #[facet(skip)]
    DeckShared(
        #[facet(opaque)] crux_http::Result<crux_http::Response<CollaboratorResponse>>,
    ),

    #[serde(skip)]
    #[facet(skip)]
    DeckUnshared(#[facet(opaque)] crux_http::Result<crux_http::Response<MessageResponse>>),

    #[serde(skip)]
    #[facet(skip)]
    DeckOwnerTransferred(#[facet(opaque)] crux_http::Result<crux_http::Response<DeckResponse>>),

    #[serde(skip)]
    #[facet(skip)]
    DeckClassAdded(#[facet(opaque)] crux_http::Result<crux_http::Response<MessageResponse>>),

    #[serde(skip)]
    #[facet(skip)]
    DeckClassRemoved(#[facet(opaque)] crux_http::Result<crux_http::Response<MessageResponse>>),

    #[serde(skip)]
    #[facet(skip)]
    UsersSearchResult(
        #[facet(opaque)] crux_http::Result<crux_http::Response<Vec<SearchResult>>>,
    ),

    #[serde(skip)]
    #[facet(skip)]
    DecksCountsResult(#[facet(opaque)] crux_http::Result<crux_http::Response<DeckCountsResponse>>),

    #[serde(skip)]
    #[facet(skip)]
    LoginResult(#[facet(opaque)] crux_http::Result<crux_http::Response<LoginResponse>>),

    #[serde(skip)]
    #[facet(skip)]
    MeResult(#[facet(opaque)] crux_http::Result<crux_http::Response<UserResponse>>),

    #[serde(skip)]
    #[facet(skip)]
    TokenRead(#[facet(opaque)] crux_kv::DataResult),

    #[serde(skip)]
    #[facet(skip)]
    TokenStored(#[facet(opaque)] crux_kv::DataResult),

    #[serde(skip)]
    #[facet(skip)]
    TokenDeleted(#[facet(opaque)] crux_kv::DataResult),

    #[serde(skip)]
    #[facet(skip)]
    TagsResult(#[facet(opaque)] crux_http::Result<crux_http::Response<Vec<Tag>>>),

    #[serde(skip)]
    #[facet(skip)]
    TagTreeResult(#[facet(opaque)] crux_http::Result<crux_http::Response<Vec<TagNode>>>),

    #[serde(skip)]
    #[facet(skip)]
    CardActionDone(#[facet(opaque)] crux_http::Result<crux_http::Response<CardModResponse>>),

    #[serde(skip)]
    #[facet(skip)]
    NoteActionDone(#[facet(opaque)] crux_http::Result<crux_http::Response<NoteModResponse>>),

    #[serde(skip)]
    #[facet(skip)]
    BrowserNoteActionDone(
        #[facet(opaque)] crux_http::Result<crux_http::Response<NoteModResponse>>,
    ),

    #[serde(skip)]
    #[facet(skip)]
    RescheduleDone(#[facet(opaque)] crux_http::Result<crux_http::Response<CardModResponse>>),

    #[serde(skip)]
    #[facet(skip)]
    ResetCardDone(#[facet(opaque)] crux_http::Result<crux_http::Response<CardModResponse>>),

    #[serde(skip)]
    #[facet(skip)]
    FlagDone(#[facet(opaque)] crux_http::Result<crux_http::Response<FlagResponse>>),

    #[serde(skip)]
    #[facet(skip)]
    NoteTypesResult(#[facet(opaque)] crux_http::Result<crux_http::Response<Vec<NoteTypeResponse>>>),

    #[serde(skip)]
    #[facet(skip)]
    NoteTypeResult(#[facet(opaque)] crux_http::Result<crux_http::Response<NoteTypeResponse>>),

    #[serde(skip)]
    #[facet(skip)]
    NoteTypeCloned(#[facet(opaque)] crux_http::Result<crux_http::Response<NoteTypeResponse>>),

    #[serde(skip)]
    #[facet(skip)]
    NoteTypeUpdated(#[facet(opaque)] crux_http::Result<crux_http::Response<NoteTypeResponse>>),

    #[serde(skip)]
    #[facet(skip)]
    NoteTypeDeleted(#[facet(opaque)] crux_http::Result<crux_http::Response<MessageResponse>>),

    #[serde(skip)]
    #[facet(skip)]
    NoteTypeTemplateChanged(#[facet(opaque)] crux_http::Result<crux_http::Response<NoteTypeResponse>>),

    #[serde(skip)]
    #[facet(skip)]
    ClassesResult(#[facet(opaque)] crux_http::Result<crux_http::Response<Vec<ClassResponse>>>),

    #[serde(skip)]
    #[facet(skip)]
    ClassRosterResult(#[facet(opaque)] crux_http::Result<crux_http::Response<RosterResponse>>),

    #[serde(skip)]
    #[facet(skip)]
    ClassCreated(#[facet(opaque)] crux_http::Result<crux_http::Response<ClassResponse>>),

    #[serde(skip)]
    #[facet(skip)]
    ClassRenamed(#[facet(opaque)] crux_http::Result<crux_http::Response<ClassResponse>>),

    #[serde(skip)]
    #[facet(skip)]
    ClassArchived(#[facet(opaque)] crux_http::Result<crux_http::Response<ClassResponse>>),

    #[serde(skip)]
    #[facet(skip)]
    ClassDeleted(#[facet(opaque)] crux_http::Result<crux_http::Response<MessageResponse>>),

    #[serde(skip)]
    #[facet(skip)]
    ClassMemberAdded(#[facet(opaque)] crux_http::Result<crux_http::Response<MemberResponse>>),

    #[serde(skip)]
    #[facet(skip)]
    ClassMemberRemoved(#[facet(opaque)] crux_http::Result<crux_http::Response<MessageResponse>>),

    #[serde(skip)]
    #[facet(skip)]
    DashboardResult(#[facet(opaque)] crux_http::Result<crux_http::Response<DashboardResponse>>),

    #[serde(skip)]
    #[facet(skip)]
    MyStatsResult(#[facet(opaque)] crux_http::Result<crux_http::Response<StudentStats>>),

    #[serde(skip)]
    #[facet(skip)]
    MyDailyResult(#[facet(opaque)] crux_http::Result<crux_http::Response<Vec<DailyPoint>>>),

    #[serde(skip)]
    #[facet(skip)]
    ClassAnalyticsResult(#[facet(opaque)] crux_http::Result<crux_http::Response<ClassAnalytics>>),

    #[serde(skip)]
    #[facet(skip)]
    StudentDetailResult(#[facet(opaque)] crux_http::Result<crux_http::Response<StudentDetail>>),

    #[serde(skip)]
    #[facet(skip)]
    StatsResult(#[facet(opaque)] crux_http::Result<crux_http::Response<StatsSummary>>),

    #[serde(skip)]
    #[facet(skip)]
    StatsBundleResult(#[facet(opaque)] crux_http::Result<crux_http::Response<StatsBundle>>),

    #[serde(skip)]
    #[facet(skip)]
    AnswerButtonsResult(
        #[facet(opaque)] crux_http::Result<crux_http::Response<AnswerButtonsStats>>,
    ),

    #[serde(skip)]
    #[facet(skip)]
    ReviewCountsResult(#[facet(opaque)] crux_http::Result<crux_http::Response<ReviewCounts>>),

    #[serde(skip)]
    #[facet(skip)]
    HoursResult(#[facet(opaque)] crux_http::Result<crux_http::Response<HourlyStats>>),

    #[serde(skip)]
    #[facet(skip)]
    IntervalsResult(#[facet(opaque)] crux_http::Result<crux_http::Response<IntervalStats>>),

    #[serde(skip)]
    #[facet(skip)]
    RetentionResult(#[facet(opaque)] crux_http::Result<crux_http::Response<RetentionStats>>),

    #[serde(skip)]
    #[facet(skip)]
    RetentionTableResult(
        #[facet(opaque)] crux_http::Result<crux_http::Response<RetentionTable>>,
    ),

    #[serde(skip)]
    #[facet(skip)]
    FutureDueResult(
        #[facet(opaque)] crux_http::Result<crux_http::Response<FutureDueStats>>,
    ),

    #[serde(skip)]
    #[facet(skip)]
    AddedResult(#[facet(opaque)] crux_http::Result<crux_http::Response<AddedStats>>),

    #[serde(skip)]
    #[facet(skip)]
    RetrievabilityResult(
        #[facet(opaque)] crux_http::Result<crux_http::Response<RetrievabilityStats>>,
    ),

    #[serde(skip)]
    #[facet(skip)]
    ActivityResult(#[facet(opaque)] crux_http::Result<crux_http::Response<ActivityStats>>),

    #[serde(skip)]
    #[facet(skip)]
    ExportResult(#[facet(opaque)] crux_http::Result<crux_http::Response<ExportResponse>>),

    #[serde(skip)]
    #[facet(skip)]
    CardDifficultyResult(
        #[facet(opaque)] crux_http::Result<crux_http::Response<CardDifficultyReport>>,
    ),

    #[serde(skip)]
    #[facet(skip)]
    PreferencesResult(#[facet(opaque)] crux_http::Result<crux_http::Response<UserPreferences>>),

    #[serde(skip)]
    #[facet(skip)]
    PreferencesSaved(#[facet(opaque)] crux_http::Result<crux_http::Response<UserPreferences>>),

    #[serde(skip)]
    #[facet(skip)]
    NotesResult(#[facet(opaque)] crux_http::Result<crux_http::Response<NoteBrowserPage>>),

    #[serde(skip)]
    #[facet(skip)]
    NoteCreated(#[facet(opaque)] crux_http::Result<crux_http::Response<NoteResponse>>),

    #[serde(skip)]
    #[facet(skip)]
    NoteSaved(#[facet(opaque)] crux_http::Result<crux_http::Response<NoteResponse>>),

    #[serde(skip)]
    #[facet(skip)]
    NoteDetailResult(#[facet(opaque)] crux_http::Result<crux_http::Response<NoteResponse>>),

    #[serde(skip)]
    #[facet(skip)]
    NoteDeleted(#[facet(opaque)] crux_http::Result<crux_http::Response<MessageResponse>>),

    #[serde(skip)]
    #[facet(skip)]
    NoteTagsChanged(#[facet(opaque)] crux_http::Result<crux_http::Response<Vec<Tag>>>),

    #[serde(skip)]
    #[facet(skip)]
    ClearUnusedTagsDone(
        #[facet(opaque)] crux_http::Result<crux_http::Response<MessageResponse>>,
    ),

    #[serde(skip)]
    #[facet(skip)]
    RenameTagDone(#[facet(opaque)] crux_http::Result<crux_http::Response<Tag>>),

    #[serde(skip)]
    #[facet(skip)]
    FindReplaceTagsDone(
        #[facet(opaque)] crux_http::Result<crux_http::Response<MessageResponse>>,
    ),

    #[serde(skip)]
    #[facet(skip)]
    TagsStatsResult(
        #[facet(opaque)] crux_http::Result<crux_http::Response<UnusedTagsResponse>>,
    ),

    #[serde(skip)]
    #[facet(skip)]
    CardsResult(#[facet(opaque)] crux_http::Result<crux_http::Response<CardBrowserPage>>),

    #[serde(skip)]
    #[facet(skip)]
    BrowserCardActionDone(
        #[facet(opaque)] crux_http::Result<crux_http::Response<CardModResponse>>,
    ),

    #[serde(skip)]
    #[facet(skip)]
    BrowserRescheduleDone(
        #[facet(opaque)] crux_http::Result<crux_http::Response<CardModResponse>>,
    ),

    #[serde(skip)]
    #[facet(skip)]
    BrowserRepositionDone(
        #[facet(opaque)] crux_http::Result<crux_http::Response<RepositionResponse>>,
    ),

    #[serde(skip)]
    #[facet(skip)]
    BrowserGradeDone(
        #[facet(opaque)] crux_http::Result<crux_http::Response<ReviewResponse>>,
    ),

    #[serde(skip)]
    #[facet(skip)]
    BrowserResetDone(
        #[facet(opaque)] crux_http::Result<crux_http::Response<CardModResponse>>,
    ),

    #[serde(skip)]
    #[facet(skip)]
    BrowserFlagDone(#[facet(opaque)] crux_http::Result<crux_http::Response<FlagResponse>>),

    #[serde(skip)]
    #[facet(skip)]
    BrowserMoveCardDone(
        #[facet(opaque)] crux_http::Result<crux_http::Response<MoveCardResponse>>,
    ),
}

/// Side effects the core requests from the shell.
///
/// `Http` carries an `HttpRequest` (performed by the shell via `crux_http`);
/// `KeyValue` carries a `KeyValueOperation` (persisted by the shell via
/// `crux_kv`); `Render` asks for a UI refresh.
///
/// NOTE: `#[effect(facet_typegen)]` generates the necessary traits (including
/// serialization and `Facet`) for the FFI enum itself — it must NOT be combined
/// with a manual `#[derive(Serialize, Deserialize)]`.
#[effect(facet_typegen)]
#[derive(Debug)]
pub enum Effect {
    Render(RenderOperation),
    Http(HttpRequest),
    KeyValue(KeyValueOperation),
}

/// The precise state the UI needs to render.
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Debug)]
pub struct ViewModel {
    pub email: String,
    pub authenticated: bool,
    /// The signed-in user's display name, when authenticated.
    pub display_name: String,
    /// The user's global capabilities (server-resolved role bundle); the shell
    /// gates management affordances on these. Study is gated per-deck via
    /// `DeckSummary.studyable`, not here.
    pub permissions: PermissionsView,
    pub busy: bool,
    pub error: Option<String>,
    /// Decks to render (title + per-state counts).
    pub decks: Vec<DeckSummary>,
    /// The selected deck (id + title + studyable) to show on the study screen,
    /// or `None` when showing the list.
    pub selected_deck: Option<DeckSummary>,
    /// Which sub-view of the selected deck is showing (Study or Options).
    pub selected_deck_view: DeckView,
    /// The top-level route to render (`DeckList` | `Cards` | `Notes` | `Study` |
    /// `DeckOptions`). The shell renders this; it never holds routing state.
    pub route: CurrentRoute,
    /// A human-readable error from the last decks fetch, if any.
    pub decks_error: Option<String>,
    /// True once the decks fetch has *settled* (success or error), so the shell
    /// can distinguish "still loading" from "loaded, but zero decks".
    pub decks_loaded: bool,
    /// The governance detail of the deck whose manage-collaborators dialog is
    /// open (owner + collaborators + classes), or `None` when no dialog is open.
    pub deck_detail: Option<DeckDetailView>,
    /// A human-readable error from the last deck-detail fetch, if any.
    pub deck_detail_error: Option<String>,
    /// School users returned by `GET /users/search` (the share/transfer picker).
    pub user_search: Vec<UserSearchView>,
    /// A human-readable error from the last user search, if any.
    pub user_search_error: Option<String>,
    /// The card currently shown during study, or `None` when nothing is due
    /// (study not started, or the deck is finished).
    pub current_card: Option<StudyCardView>,
    /// Due counts for the deck being studied.
    pub counts: StudyCountsView,
    /// A human-readable error from the last study request, if any.
    pub study_error: Option<String>,
    /// The self-contained sandboxed document for the current card side, if
    /// loaded. Feed `srcdoc` to an iframe with the `sandbox` attribute.
    pub study_frame: Option<StudyFrameView>,
    /// A human-readable error from the last card-frame request, if any.
    pub study_frame_error: Option<String>,
    /// The selected deck's scheduling preset, once fetched (US-4.9).
    pub deck_options: Option<DeckOptionsView>,
    /// A human-readable error from the last deck-options fetch, if any.
    pub deck_options_error: Option<String>,
    /// The school's reusable presets (id + name) for the assign-preset
    /// affordance (US-4.11).
    pub presets: Vec<PresetSummary>,
    /// A human-readable error from the last preset-list fetch, if any.
    pub presets_error: Option<String>,
    /// The distinct tag namespace (for the sidebar).
    pub tags: Vec<TagView>,
    /// The distinct tag namespace as a `::` tree (for the sidebar).
    pub tag_tree: Vec<TagNodeView>,
    /// True when there are unused (orphan) tags — gates the "Clear Unused Tags"
    /// affordance.
    pub has_unused_tags: bool,
    /// A human-readable error from the last tag-list fetch, if any.
    pub tags_error: Option<String>,
    /// A human-readable error from the last card action (bury/suspend/
    /// reschedule/flag) during study, if any.
    pub card_action_error: Option<String>,
    /// The card-browser results to render (US-4.12).
    pub browser_cards: Vec<CardBrowserView>,
    pub browser_page: i64,
    pub browser_per_page: i64,
    pub browser_total: i64,
    /// The card currently selected in the browser, for per-card actions.
    pub browser_selected: Option<CardBrowserView>,
    /// A human-readable error from the last card-browser fetch, if any.
    pub browser_error: Option<String>,
    /// The school's note types (id + name) for the browser's filter dropdown.
    pub note_types: Vec<NoteTypeView>,
    /// A human-readable error from the last note-types fetch, if any.
    pub note_types_error: Option<String>,
    /// The note type open in the note-type editor (full detail), if any.
    pub selected_note_type: Option<NoteTypeView>,
    /// The caller's classes (for the classes screen).
    pub classes: Vec<ClassView>,
    /// The class roster open in the classes screen, if any.
    pub selected_class: Option<RosterView>,
    /// A human-readable error from the last class request, if any.
    pub class_error: Option<String>,
    /// The teacher dashboard (for the dashboard screen), if loaded.
    pub dashboard: Option<DashboardView>,
    /// The caller's own aggregate stats, if loaded.
    pub my_stats: Option<StudentStatsView>,
    /// The caller's daily breakdown.
    pub my_daily: Vec<DailyPointView>,
    /// Aggregate analytics for the class being inspected, if loaded.
    pub class_analytics: Option<ClassAnalyticsView>,
    /// Per-student detail, if loaded.
    pub student_detail: Option<StudentDetailView>,
    /// A human-readable error from the last dashboard/analytics request, if any.
    pub analytics_error: Option<String>,
    /// The caller's single-user stats summary, if loaded.
    pub stats: Option<StatsSummaryView>,
    /// All three periods for one filter, if loaded.
    pub stats_bundle: Option<StatsBundleView>,
    /// Anki's grouped answer-buttons crosstab, if loaded.
    pub answer_buttons_stats: Option<AnswerButtonsStatsView>,
    /// Anki's "Reviews" per-day counts/time graph, if loaded.
    pub review_counts: Option<ReviewCountsView>,
    /// Anki's "Hours" per-hour breakdown, if loaded.
    pub hours_stats: Option<HourlyStatsView>,
    /// A human-readable error from the last stats request, if any.
    pub stats_error: Option<String>,
    /// The caller's interval/stability/difficulty stats, if loaded.
    pub interval_stats: Option<IntervalStatsView>,
    /// A human-readable error from the last intervals request, if any.
    pub interval_stats_error: Option<String>,
    /// The caller's retention stats, if loaded.
    pub retention_stats: Option<RetentionStatsView>,
    /// Anki's true-retention table, if loaded.
    pub retention_table: Option<RetentionTableView>,
    /// Anki's "Future due" graph data, if loaded.
    pub future_due_stats: Option<FutureDueStatsView>,
    /// Anki's "Added" graph data, if loaded.
    pub added_stats: Option<AddedStatsView>,
    /// Anki's "Card retrievability" histogram, if loaded.
    pub retrievability_stats: Option<RetrievabilityStatsView>,
    /// The caller's activity stats, if loaded.
    pub activity: Option<ActivityStatsView>,
    /// The last CSV export payload, if loaded.
    pub export_data: Option<ExportView>,
    /// A deck's per-card difficulty report, if loaded.
    pub card_difficulty: Option<CardDifficultyReportView>,
    /// A human-readable error from the last retention/activity/export/card request.
    pub stats_extra_error: Option<String>,
    /// The caller's server-side preferences, if loaded.
    pub preferences: Option<PreferencesView>,
    /// A human-readable error from the last preferences request, if any.
    pub preferences_error: Option<String>,
    /// The notes browser results to render (US-4.13).
    pub notes: Vec<NoteView>,
    /// Notes page info.
    pub notes_page: i64,
    pub notes_per_page: i64,
    pub notes_total: i64,
    /// The note currently selected in the browser, for the editor/actions.
    pub notes_selected: Option<NoteView>,
    /// The full note backing the in-study card, once fetched (`NoteDetailRequested`),
    /// so the shell can prefill a Duplicate-Note dialog.
    pub study_note: Option<NoteView>,
    /// A human-readable error from the last notes fetch/action, if any.
    pub notes_error: Option<String>,
    /// Result of the last successful Anki import (summary + feature report), if
    /// any. The shell renders this as the rich "what was imported" dialog.
    pub import_result: Option<ImportDeckView>,
    /// A human-readable error from the last import attempt, if any.
    pub import_error: Option<String>,
}

/// The shell-facing view of the user's global capabilities (a Facet mirror of
/// the wire `Permissions`). Study is *not* here — it is per-deck
/// (`DeckSummary.studyable`); these are the management/role-bundle capabilities.
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Eq, Debug)]
pub struct PermissionsView {
    pub can_administer_school: bool,
    pub can_manage_users: bool,
    pub can_manage_decks: bool,
    pub can_manage_notes: bool,
    pub can_manage_presets: bool,
    pub can_manage_note_types: bool,
    pub can_manage_tags: bool,
    pub can_manage_classes: bool,
    pub can_view_dashboard: bool,
    pub can_view_analytics: bool,
}

impl From<&Permissions> for PermissionsView {
    fn from(p: &Permissions) -> Self {
        PermissionsView {
            can_administer_school: p.can_administer_school,
            can_manage_users: p.can_manage_users,
            can_manage_decks: p.can_manage_decks,
            can_manage_notes: p.can_manage_notes,
            can_manage_presets: p.can_manage_presets,
            can_manage_note_types: p.can_manage_note_types,
            can_manage_tags: p.can_manage_tags,
            can_manage_classes: p.can_manage_classes,
            can_view_dashboard: p.can_view_dashboard,
            can_view_analytics: p.can_view_analytics,
        }
    }
}

/// The shell-facing card-browser filter (US-4.12). The core folds these into the
/// wire `CardBrowserQuery`'s comma-separated strings when building the request.
/// Empty `Vec`s mean "no filter"; `None` means "not set".
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Eq, Debug)]
pub struct CardBrowserFilter {
    pub deck_ids: Vec<i64>,
    pub note_type_ids: Vec<i64>,
    pub q: Option<String>,
    /// `new`, `learning`, `review`, `relearning`.
    pub states: Vec<String>,
    /// Statuses to filter by: `"buried"`, `"suspended"` (OR'd). Empty = no
    /// status filter.
    pub statuses: Vec<String>,
    /// Tag names to filter by (note-scoped; cards whose note has any of these).
    /// Empty = no tag filter.
    pub tags: Vec<String>,
    /// Anki-style flag values 0-7 (empty = no filter).
    pub flags: Vec<i64>,
    pub sort: String,
    pub page: i64,
    pub per_page: i64,
}

impl CardBrowserFilter {
    /// Fold into the wire `CardBrowserQuery` (comma-separated multi-values),
    /// defaulting `sort`/`page`/`per_page` when unset.
    pub fn to_wire_query(&self) -> CardBrowserQuery {
        CardBrowserQuery {
            deck_id: csv_i64(&self.deck_ids),
            note_type_id: csv_i64(&self.note_type_ids),
            q: self.q.clone(),
            state: self.states.join(","),
            status: self.statuses.join(","),
            tag: self.tags.join(","),
            flag: csv_i64(&self.flags),
            sort: if self.sort.is_empty() {
                "created_at".to_string()
            } else {
                self.sort.clone()
            },
            page: if self.page > 0 { self.page } else { 1 },
            per_page: if self.per_page > 0 { self.per_page } else { 50 },
        }
    }

    /// True when `other` is the same filter except for its page number. The core
    /// uses this to reset to page 1 when the *filter* changes (vs. honoring the
    /// page when only pagination changed) — so no shell has to remember to do it.
    fn same_filter(&self, other: &Self) -> bool {
        self.deck_ids == other.deck_ids
            && self.note_type_ids == other.note_type_ids
            && self.q == other.q
            && self.states == other.states
            && self.statuses == other.statuses
            && self.tags == other.tags
            && self.flags == other.flags
            && self.sort == other.sort
    }
}

/// The shell-facing note-browser filter (US-4.13, widened for the merged
/// browser). Mirrors `CardBrowserFilter` but carries only note-appropriate
/// filters (`deck_ids`, `note_type_ids`, `q`, `sort`, `page`, `per_page`).
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Eq, Debug)]
pub struct NoteBrowserFilter {
    pub deck_ids: Vec<i64>,
    pub note_type_ids: Vec<i64>,
    pub q: Option<String>,
    /// Tag names to filter by (a note is included if it has any of these).
    /// Empty = no tag filter.
    pub tags: Vec<String>,
    pub sort: String,
    pub page: i64,
    pub per_page: i64,
}

impl NoteBrowserFilter {
    /// Fold into the wire `ListNotesQuery` (comma-separated multi-values),
    /// defaulting `sort`/`page`/`per_page` when unset.
    pub fn to_wire_query(&self) -> ListNotesQuery {
        ListNotesQuery {
            deck_id: csv_i64(&self.deck_ids),
            note_type_id: csv_i64(&self.note_type_ids),
            q: self.q.clone(),
            tag: self.tags.join(","),
            sort: if self.sort.is_empty() {
                "created_at".to_string()
            } else {
                self.sort.clone()
            },
            page: if self.page > 0 { self.page } else { 1 },
            per_page: if self.per_page > 0 { self.per_page } else { 50 },
        }
    }

    /// True when `other` is the same filter except for its page number. See
    /// `CardBrowserFilter::same_filter`.
    fn same_filter(&self, other: &Self) -> bool {
        self.deck_ids == other.deck_ids
            && self.note_type_ids == other.note_type_ids
            && self.q == other.q
            && self.tags == other.tags
            && self.sort == other.sort
    }
}

/// Join `i64`s into a comma-separated string (empty for an empty list).
fn csv_i64(vals: &[i64]) -> String {
    vals.iter()
        .map(|v| v.to_string())
        .collect::<Vec<_>>()
        .join(",")
}

/// Clear the deck selection + any in-flight study/options state (shared by
/// `CloseDeck` and the top-level `Show*` navigation events). Does not touch
/// auth, decks, tags, or the card/notes browser data.
fn clear_deck_selection(model: &mut Model) {
    model.selected_deck = None;
    model.selected_deck_view = DeckView::Study;
    model.current_card = None;
    model.counts = StudyCounts::default();
    model.study_error = None;
    model.study_frame = None;
    model.study_frame_error = None;
    model.pending_frame = None;
    model.deck_options = None;
    model.deck_options_error = None;
    model.card_action_error = None;
    model.study_note = None;
    model.pending_note_delete = None;
}

/// A shell-facing browser card (a Facet mirror of the wire `CardBrowserResponse`).
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Debug)]
pub struct CardBrowserView {
    pub card_id: i64,
    pub note_id: i64,
    pub deck_id: i64,
    pub deck_title: String,
    pub note_type_name: String,
    pub note_type_id: i64,
    pub front: String,
    pub back: String,
    pub state: String,
    pub flag: i64,
    pub suspended: bool,
    pub buried: bool,
    /// True if *all* of the note's cards are suspended (note-level toggle state).
    pub note_suspended: bool,
    /// True if *all* of the note's cards are buried (note-level toggle state).
    pub note_buried: bool,
    /// The number of cards generated by this note (all templates, across decks).
    pub card_count: i64,
    /// FSRS-predicted interval (seconds) per rating for the Grade dialog, mirrored
    /// from the study screen (`rating → seconds`). `None` when none applies.
    pub predicted_interval: Option<HashMap<i32, i64>>,
    /// The stored collection-wide new-card queue position (`Some` only for new
    /// cards; Anki's Due column shows a position for new cards, an interval for
    /// scheduled ones).
    pub position: Option<i64>,
    /// The note's fields, flattened to string values (mirrors `NoteView.fields`,
    /// so the shared note-details panel can edit a card's note directly).
    pub fields: HashMap<String, String>,
    /// The note's tags as flattened names (mirrors `NoteView.tags`; ordered by
    /// name from the server), for the shared note-details panel's tag editor.
    pub tags: Vec<String>,
    /// The card type's template name (the browser's "Card Type" column).
    pub template_name: String,
    /// The resolved sort-field value (Anki's "Sort Field" column).
    pub sort_field: Option<String>,
    /// Due date as a pre-formatted `%Y-%m-%d %H:%M` (UTC) string, or `None` when
    /// not scheduled (the shell renders it verbatim — no client-side date math).
    pub due_at: Option<String>,
    /// The card's deck's full ancestor path, top-down, `::`-joined.
    pub deck_path: String,
}

impl From<&CardBrowserResponse> for CardBrowserView {
    fn from(c: &CardBrowserResponse) -> Self {
        let fields = c
            .fields
            .iter()
            .map(|(k, v)| {
                let s = match v {
                    serde_json::Value::String(s) => s.clone(),
                    other => other.to_string(),
                };
                (k.clone(), s)
            })
            .collect();
        let tags = c.tags.iter().map(|t| t.name.clone()).collect();
        let due_at = c.due_at.map(|dt| dt.format("%Y-%m-%d %H:%M").to_string());
        CardBrowserView {
            card_id: c.card_id,
            note_id: c.note_id,
            deck_id: c.deck_id,
            deck_title: c.deck_title.clone(),
            note_type_name: c.note_type_name.clone(),
            note_type_id: c.note_type_id,
            front: c.front.clone(),
            back: c.back.clone(),
            state: c.state.clone().unwrap_or_default(),
            flag: c.flag.unwrap_or(0),
            suspended: c.suspended.unwrap_or(false),
            buried: c.buried_at.is_some(),
            note_suspended: c.note_suspended,
            note_buried: c.note_buried,
            card_count: c.card_count,
            predicted_interval: c.predicted_interval.as_ref().map(|m| {
                m.iter()
                    .filter_map(|(k, v)| k.parse::<i32>().ok().map(|rating| (rating, *v)))
                    .collect()
            }),
            position: c.position,
            fields,
            tags,
            template_name: c.template_name.clone(),
            sort_field: c.sort_field.clone(),
            due_at,
            deck_path: c.deck_path.clone(),
        }
    }
}

/// A card template within a note type (Facet mirror of the wire `Template`).
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Eq, Debug)]
pub struct TemplateView {
    pub id: i64,
    pub ord: i64,
    pub name: String,
    pub front_pattern: String,
    pub back_pattern: String,
}

impl From<&Template> for TemplateView {
    fn from(t: &Template) -> Self {
        TemplateView {
            id: t.id,
            ord: t.ord,
            name: t.name.clone(),
            front_pattern: t.front_pattern.clone(),
            back_pattern: t.back_pattern.clone(),
        }
    }
}

/// A shell-facing note type (a Facet mirror of the wire `NoteTypeResponse`,
/// carrying the full editor surface: fields, sort field, styling, templates,
/// and note count).
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Eq, Debug)]
pub struct NoteTypeView {
    pub id: i64,
    pub name: String,
    /// The note type's field names, in order (drives the note editor inputs).
    pub field_names: Vec<String>,
    /// The sort field (empty = fall back to the first field, Anki default).
    pub sort_field: String,
    /// The shared styling CSS block (per note type).
    pub styling: String,
    pub templates: Vec<TemplateView>,
    pub note_count: i64,
}

impl From<&NoteTypeResponse> for NoteTypeView {
    fn from(n: &NoteTypeResponse) -> Self {
        NoteTypeView {
            id: n.id,
            name: n.name.clone(),
            field_names: n.field_names.clone(),
            sort_field: n.sort_field.clone(),
            styling: n.styling.clone(),
            templates: n.templates.iter().map(TemplateView::from).collect(),
            note_count: n.note_count,
        }
    }
}

/// A shell-facing note (a Facet mirror of the wire `NoteResponse`). Fields are
/// flattened to string values (the editor's text inputs); tags to names.
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Eq, Debug)]
pub struct NoteView {
    pub id: i64,
    pub note_type_id: i64,
    pub note_type_name: String,
    pub fields: HashMap<String, String>,
    pub tags: Vec<String>,
    /// The resolved sort-field value (see `NoteResponse.sort_field`).
    pub sort_field: Option<String>,
    /// True if *all* of the note's cards are suspended for the authenticated user.
    pub note_suspended: bool,
    /// True if *all* of the note's cards are buried for the authenticated user.
    pub note_buried: bool,
    /// The number of cards generated by this note (all templates, across decks).
    pub card_count: i64,
    /// The note's deck for "duplicate" prefill: the first card's deck, or `None`
    /// when the note has no cards.
    pub deck_id: Option<i64>,
}

impl From<&NoteResponse> for NoteView {
    fn from(n: &NoteResponse) -> Self {
        let fields = n
            .fields
            .iter()
            .map(|(k, v)| {
                let s = match v {
                    serde_json::Value::String(s) => s.clone(),
                    other => other.to_string(),
                };
                (k.clone(), s)
            })
            .collect();
        let tags = n.tags.iter().map(|t| t.name.clone()).collect();
        NoteView {
            id: n.id,
            note_type_id: n.note_type_id,
            note_type_name: n.note_type_name.clone(),
            fields,
            tags,
            sort_field: n.sort_field.clone(),
            note_suspended: n.note_suspended,
            note_buried: n.note_buried,
            card_count: n.cards.len() as i64,
            deck_id: n.cards.first().map(|c| c.deck_id),
        }
    }
}

/// The shell-facing view of a card during study (a Facet/FFI-friendly mirror of
/// the wire `StudyCard`, following the same core-local mapping as `DeckSummary`
/// vs. `DeckResponse`). Bury/suspend and flags are out of scope for now.
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Eq, Debug)]
pub struct StudyCardView {
    pub card_id: i64,
    /// The note this card was generated from (for note-level bury/suspend).
    pub note_id: i64,
    pub front: String,
    pub back: String,
    /// The scheduling state label (`new`, `learning`, `review`, `relearning`).
    pub state: String,
    /// Current position in the learning/relearning steps list (0-based).
    pub step_index: i64,
    /// Predicted interval (in seconds) until next review per rating, keyed by
    /// rating 1..=4 (1=Again, 2=Hard, 3=Good, 4=Easy). `None` when the server
    /// returned no prediction (e.g. certain new/learning states).
    pub predicted_interval: Option<HashMap<i32, i64>>,
    /// The note type's shared styling CSS; injected into the card so it renders
    /// self-contained (empty string when the note type has no styling).
    pub styling: String,
    /// Anki-style card flag (0-7; 0 = no flag).
    pub flag: i64,
    /// True when the card is currently suspended.
    pub suspended: bool,
    /// True when the card is currently buried (`buried_at` set).
    pub buried: bool,
}

/// The shell-facing per-state counts for a study session (a Facet-friendly
/// mirror of the wire `StudyCounts`).
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Eq, Debug)]
pub struct StudyCountsView {
    pub new_count: i64,
    pub learning_count: i64,
    pub review_count: i64,
    pub relearning_count: i64,
}

impl From<StudyCounts> for StudyCountsView {
    fn from(c: StudyCounts) -> Self {
        StudyCountsView {
            new_count: c.new_count,
            learning_count: c.learning_count,
            review_count: c.review_count,
            relearning_count: c.relearning_count,
        }
    }
}

/// A shell-facing sandboxed card document (a Facet mirror of the wire
/// `CardFrame`). `srcdoc` is a complete HTML document; `sandbox` is the iframe
/// `sandbox` attribute value (no `allow-same-origin`).
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Eq, Debug)]
pub struct StudyFrameView {
    pub srcdoc: String,
    pub sandbox: String,
    /// The card this frame is for (echoed from the request).
    pub card_id: i64,
    /// The side rendered: `"front"` or `"back"`.
    pub side: String,
    /// Whether night-mode styling was applied.
    pub night: bool,
    /// The normalized card dark style the server used (`"anki"`,
    /// `"ankidroid"`, `"ankidroid-dark"`).
    pub card_dark_style: String,
}

impl From<&CardFrame> for StudyFrameView {
    fn from(f: &CardFrame) -> Self {
        StudyFrameView {
            srcdoc: f.srcdoc.clone(),
            sandbox: f.sandbox.clone(),
            card_id: f.card_id,
            side: f.side.clone(),
            night: f.night,
            card_dark_style: f.card_dark_style.clone(),
        }
    }
}

impl From<&StudyCard> for StudyCardView {
    fn from(c: &StudyCard) -> Self {
        StudyCardView {
            card_id: c.card_id,
            note_id: c.note_id,
            front: c.front.clone(),
            back: c.back.clone(),
            state: c.state.clone(),
            step_index: c.step_index,
            predicted_interval: c.predicted_interval.as_ref().map(|m| {
                m.iter()
                    .filter_map(|(k, v)| k.parse::<i32>().ok().map(|rating| (rating, *v)))
                    .collect()
            }),
            styling: c.styling.clone(),
            flag: c.flag,
            suspended: c.suspended,
            buried: c.buried_at.is_some(),
        }
    }
}

/// A deck as shown in the list view (title + due counts), with subdecks nested
/// under their parent. The **core** builds this tree (the shell only renders
/// `children` recursively); orphans (`parent_id` pointing at a missing/absent
/// deck) are surfaced at the root in input order.
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Eq, Debug)]
pub struct DeckSummary {
    pub id: i64,
    pub title: String,
    pub new_count: i64,
    pub learning_count: i64,
    pub review_count: i64,
    pub total_count: i64,
    /// Whether the user may study this deck (US-2.19: a context-only ancestor
    /// is `false`). The shell disables the study affordance for `false` decks.
    pub studyable: bool,
    /// Subdecks of this deck, in input order.
    pub children: Vec<DeckSummary>,
}

/// A collaborator on a deck (Facet mirror of `CollaboratorResponse`), for the
/// manage-collaborators dialog. `shared_at` is pre-formatted to a string.
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Eq, Debug)]
pub struct CollaboratorView {
    pub user_id: i64,
    pub email: String,
    pub first_name: String,
    pub last_name: String,
    /// `shared_at` as a pre-formatted `%Y-%m-%d %H:%M` (UTC) string.
    pub shared_at: String,
}

impl From<&CollaboratorResponse> for CollaboratorView {
    fn from(c: &CollaboratorResponse) -> Self {
        CollaboratorView {
            user_id: c.user_id,
            email: c.email.clone(),
            first_name: c.first_name.clone(),
            last_name: c.last_name.clone(),
            shared_at: c.shared_at.format("%Y-%m-%d %H:%M").to_string(),
        }
    }
}

/// A class a deck is assigned to (Facet mirror of `ClassInfo`).
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Eq, Debug)]
pub struct ClassInfoView {
    pub id: i64,
    pub name: String,
}

impl From<&ClassInfo> for ClassInfoView {
    fn from(c: &ClassInfo) -> Self {
        ClassInfoView {
            id: c.id,
            name: c.name.clone(),
        }
    }
}

/// The deck governance detail shown in the manage-collaborators dialog: the
/// owner (name/email/id), its collaborators, and its linked classes.
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Eq, Debug)]
pub struct DeckDetailView {
    pub deck_id: i64,
    pub owner_user_id: i64,
    pub owner_email: String,
    pub owner_first_name: String,
    pub owner_last_name: String,
    pub collaborators: Vec<CollaboratorView>,
    pub classes: Vec<ClassInfoView>,
}

impl From<&DeckDetailResponse> for DeckDetailView {
    fn from(d: &DeckDetailResponse) -> Self {
        DeckDetailView {
            deck_id: d.deck.id,
            owner_user_id: d.deck.created_by,
            owner_email: d.deck.owner_email.clone(),
            owner_first_name: d.deck.owner_first_name.clone(),
            owner_last_name: d.deck.owner_last_name.clone(),
            collaborators: d.collaborators.iter().map(CollaboratorView::from).collect(),
            classes: d.classes.iter().map(ClassInfoView::from).collect(),
        }
    }
}

/// A school user returned by `GET /users/search` (Facet mirror of `SearchResult`,
/// omitting `role` — the shell only needs id/name/email for the share/transfer
/// picker).
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Eq, Debug)]
pub struct UserSearchView {
    pub id: i64,
    pub email: String,
    pub first_name: String,
    pub last_name: String,
}

impl From<&SearchResult> for UserSearchView {
    fn from(u: &SearchResult) -> Self {
        UserSearchView {
            id: u.id,
            email: u.email.clone(),
            first_name: u.first_name.clone(),
            last_name: u.last_name.clone(),
        }
    }
}

/// A class shown in the classes screen (Facet mirror of `ClassResponse`).
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Eq, Debug)]
pub struct ClassView {
    pub id: i64,
    pub name: String,
    pub description: Option<String>,
    pub archived: bool,
    pub created_by: i64,
}

impl From<&ClassResponse> for ClassView {
    fn from(c: &ClassResponse) -> Self {
        ClassView {
            id: c.id,
            name: c.name.clone(),
            description: c.description.clone(),
            archived: c.archived,
            created_by: c.created_by,
        }
    }
}

/// A member of a class (Facet mirror of `MemberResponse`); `role` is the
/// lowercase global role string (`admin`/`teacher`/`student`).
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Eq, Debug)]
pub struct MemberView {
    pub user_id: i64,
    pub email: String,
    pub first_name: String,
    pub last_name: String,
    pub role: String,
}

impl From<&MemberResponse> for MemberView {
    fn from(m: &MemberResponse) -> Self {
        MemberView {
            user_id: m.user_id,
            email: m.email.clone(),
            first_name: m.first_name.clone(),
            last_name: m.last_name.clone(),
            role: m.role.to_string(),
        }
    }
}

/// A class roster (class + members), Facet mirror of `RosterResponse`.
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Eq, Debug)]
pub struct RosterView {
    pub info: ClassView,
    pub members: Vec<MemberView>,
    /// The caller may delete this class (they are its creator). The server only
    /// permits the creator to delete a class (no admin trump); the shell gates
    /// its "Delete" affordance on this flag.
    pub can_delete: bool,
}

impl From<&RosterResponse> for RosterView {
    fn from(r: &RosterResponse) -> Self {
        RosterView::with_can_delete(r, None)
    }
}

impl RosterView {
    /// Build a `RosterView`, resolving `can_delete` from whether the given
    /// caller id is the class's creator. When `current_user_id` is `None` (no
    /// authenticated user), `can_delete` is `false`.
    pub fn with_can_delete(r: &RosterResponse, current_user_id: Option<i64>) -> Self {
        RosterView {
            info: ClassView::from(&r.detail),
            members: r.members.iter().map(MemberView::from).collect(),
            can_delete: current_user_id.is_some_and(|id| id == r.detail.created_by),
        }
    }
}

/// A student flagged on the dashboard (Facet mirror of `AttentionStudent`);
/// `last_active` is a pre-formatted `%Y-%m-%d %H:%M` string (or `None`).
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Debug)]
pub struct AttentionStudentView {
    pub student_id: i64,
    pub email: String,
    pub reason: String,
    pub last_active: Option<String>,
    pub retention: f64,
    pub class_name: String,
}

impl From<&AttentionStudent> for AttentionStudentView {
    fn from(a: &AttentionStudent) -> Self {
        AttentionStudentView {
            student_id: a.student_id,
            email: a.email.clone(),
            reason: a.reason.clone(),
            last_active: a.last_active.map(|dt| dt.format("%Y-%m-%d %H:%M").to_string()),
            retention: a.retention,
            class_name: a.class_name.clone(),
        }
    }
}

/// A class summarized on the dashboard (Facet mirror of `ClassCard`);
/// `last_activity` is a pre-formatted string.
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Debug)]
pub struct ClassCardView {
    pub class_id: i64,
    pub name: String,
    pub student_count: i64,
    pub avg_retention: f64,
    pub last_activity: Option<String>,
}

impl From<&ClassCard> for ClassCardView {
    fn from(c: &ClassCard) -> Self {
        ClassCardView {
            class_id: c.class_id,
            name: c.name.clone(),
            student_count: c.student_count,
            avg_retention: c.avg_retention,
            last_activity: c.last_activity.map(|dt| dt.format("%Y-%m-%d %H:%M").to_string()),
        }
    }
}

/// The teacher dashboard (Facet mirror of `DashboardResponse`).
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Debug)]
pub struct DashboardView {
    pub total_students: i64,
    pub active_classes: i64,
    pub reviews_today: i64,
    pub average_retention: f64,
    pub classes: Vec<ClassCardView>,
    pub attention_needed: Vec<AttentionStudentView>,
}

impl From<&DashboardResponse> for DashboardView {
    fn from(d: &DashboardResponse) -> Self {
        DashboardView {
            total_students: d.total_students,
            active_classes: d.active_classes,
            reviews_today: d.reviews_today,
            average_retention: d.average_retention,
            classes: d.classes.iter().map(ClassCardView::from).collect(),
            attention_needed: d.attention_needed.iter().map(AttentionStudentView::from).collect(),
        }
    }
}

/// The caller's own aggregate stats (Facet mirror of `StudentStats`).
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Debug)]
pub struct StudentStatsView {
    pub student_id: i64,
    pub total_reviews: i64,
    pub reviews_today: i64,
    pub retention_rate: f64,
    pub average_rating: f64,
    pub cards_total: i64,
    pub cards_mastered: i64,
    pub cards_learning: i64,
    pub cards_struggling: i64,
    pub study_streak_days: i64,
    pub time_spent_today_seconds: i64,
    pub sessions_this_week: i64,
}

impl From<&StudentStats> for StudentStatsView {
    fn from(s: &StudentStats) -> Self {
        StudentStatsView {
            student_id: s.student_id,
            total_reviews: s.total_reviews,
            reviews_today: s.reviews_today,
            retention_rate: s.retention_rate,
            average_rating: s.average_rating,
            cards_total: s.cards_total,
            cards_mastered: s.cards_mastered,
            cards_learning: s.cards_learning,
            cards_struggling: s.cards_struggling,
            study_streak_days: s.study_streak_days,
            time_spent_today_seconds: s.time_spent_today_seconds,
            sessions_this_week: s.sessions_this_week,
        }
    }
}

/// A single day's activity (Facet mirror of `DailyPoint`).
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Debug)]
pub struct DailyPointView {
    pub date: String,
    pub reviews: i64,
    pub avg_rating: f64,
    pub avg_time_ms: f64,
}

impl From<&DailyPoint> for DailyPointView {
    fn from(d: &DailyPoint) -> Self {
        DailyPointView {
            date: d.date.clone(),
            reviews: d.reviews,
            avg_rating: d.avg_rating,
            avg_time_ms: d.avg_time_ms,
        }
    }
}

/// A card flagged as difficult (Facet mirror of `DifficultCard`).
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Debug)]
pub struct DifficultCardView {
    pub card_id: i64,
    pub front: String,
    pub avg_rating: f64,
    pub total_reviews: i64,
}

impl From<&DifficultCard> for DifficultCardView {
    fn from(d: &DifficultCard) -> Self {
        DifficultCardView {
            card_id: d.card_id,
            front: d.front.clone(),
            avg_rating: d.avg_rating,
            total_reviews: d.total_reviews,
        }
    }
}

/// A student rollup in class analytics (Facet mirror of `StudentStatsWithEmail`);
/// `last_active` is a pre-formatted string.
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Debug)]
pub struct StudentStatsWithEmailView {
    pub student_id: i64,
    pub email: String,
    pub total_reviews: i64,
    pub retention_rate: f64,
    pub cards_mastered: i64,
    pub last_active: Option<String>,
}

impl From<&StudentStatsWithEmail> for StudentStatsWithEmailView {
    fn from(s: &StudentStatsWithEmail) -> Self {
        StudentStatsWithEmailView {
            student_id: s.student_id,
            email: s.email.clone(),
            total_reviews: s.total_reviews,
            retention_rate: s.retention_rate,
            cards_mastered: s.cards_mastered,
            last_active: s.last_active.map(|dt| dt.format("%Y-%m-%d %H:%M").to_string()),
        }
    }
}

/// Aggregate analytics for a class (Facet mirror of `ClassAnalytics`).
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Debug)]
pub struct ClassAnalyticsView {
    pub class_name: String,
    pub students_enrolled: i64,
    pub average_retention: f64,
    pub most_difficult_cards: Vec<DifficultCardView>,
    pub students: Vec<StudentStatsWithEmailView>,
    pub retention_series: Vec<RetentionPointView>,
    pub student_state_distribution: CardStateCountsView,
    pub deck_coverage: Vec<DeckCoverageView>,
    pub anomaly: Option<String>,
}

impl From<&ClassAnalytics> for ClassAnalyticsView {
    fn from(c: &ClassAnalytics) -> Self {
        ClassAnalyticsView {
            class_name: c.class_name.clone(),
            students_enrolled: c.students_enrolled,
            average_retention: c.average_retention,
            most_difficult_cards: c.most_difficult_cards.iter().map(DifficultCardView::from).collect(),
            students: c.students.iter().map(StudentStatsWithEmailView::from).collect(),
            retention_series: c.retention_series.iter().map(RetentionPointView::from).collect(),
            student_state_distribution: CardStateCountsView::from(&c.student_state_distribution),
            deck_coverage: c.deck_coverage.iter().map(DeckCoverageView::from).collect(),
            anomaly: c.anomaly.clone(),
        }
    }
}

/// Per-student detail (Facet mirror of `StudentDetail`).
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Debug)]
pub struct StudentDetailView {
    pub student_id: i64,
    pub email: String,
    pub total_reviews: i64,
    pub reviews_today: i64,
    pub retention_rate: f64,
    pub average_rating: f64,
    pub cards_total: i64,
    pub cards_mastered: i64,
    pub cards_learning: i64,
    pub cards_struggling: i64,
    pub study_streak_days: i64,
    pub time_spent_today_seconds: i64,
    pub sessions_this_week: i64,
    pub daily: Vec<DailyPointView>,
    pub per_deck: Vec<BreakdownView>,
    pub per_note_type: Vec<BreakdownView>,
    pub attention: Vec<String>,
}

impl From<&StudentDetail> for StudentDetailView {
    fn from(s: &StudentDetail) -> Self {
        StudentDetailView {
            student_id: s.student_id,
            email: s.email.clone(),
            total_reviews: s.total_reviews,
            reviews_today: s.reviews_today,
            retention_rate: s.retention_rate,
            average_rating: s.average_rating,
            cards_total: s.cards_total,
            cards_mastered: s.cards_mastered,
            cards_learning: s.cards_learning,
            cards_struggling: s.cards_struggling,
            study_streak_days: s.study_streak_days,
            time_spent_today_seconds: s.time_spent_today_seconds,
            sessions_this_week: s.sessions_this_week,
            daily: s.daily.iter().map(DailyPointView::from).collect(),
            per_deck: s.per_deck.iter().map(BreakdownView::from).collect(),
            per_note_type: s.per_note_type.iter().map(BreakdownView::from).collect(),
            attention: s.attention.clone(),
        }
    }
}

/// Answer-button histogram (Facet mirror of `AnswerButtonCounts`).
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Eq, Debug)]
pub struct AnswerButtonCountsView {
    pub again: i64,
    pub hard: i64,
    pub good: i64,
    pub easy: i64,
}

impl From<&AnswerButtonCounts> for AnswerButtonCountsView {
    fn from(a: &AnswerButtonCounts) -> Self {
        AnswerButtonCountsView {
            again: a.again,
            hard: a.hard,
            good: a.good,
            easy: a.easy,
        }
    }
}

/// Reviews-by-prior-state histogram (Facet mirror of `StateReviewCounts`).
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Eq, Debug)]
pub struct StateReviewCountsView {
    pub new_count: i64,
    pub learning: i64,
    pub review: i64,
    pub relearning: i64,
}

impl From<&StateReviewCounts> for StateReviewCountsView {
    fn from(s: &StateReviewCounts) -> Self {
        StateReviewCountsView {
            new_count: s.new_count,
            learning: s.learning,
            review: s.review,
            relearning: s.relearning,
        }
    }
}

/// Current card-state counts (Facet mirror of `CardStateCounts`).
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Eq, Debug)]
pub struct CardStateCountsView {
    pub new_count: i64,
    pub learning: i64,
    pub review: i64,
    pub relearning: i64,
    pub young: i64,
    pub mature: i64,
    pub suspended: i64,
    pub buried: i64,
    pub total: i64,
}

impl From<&CardStateCounts> for CardStateCountsView {
    fn from(c: &CardStateCounts) -> Self {
        CardStateCountsView {
            new_count: c.new_count,
            learning: c.learning,
            review: c.review,
            relearning: c.relearning,
            young: c.young,
            mature: c.mature,
            suspended: c.suspended,
            buried: c.buried,
            total: c.total,
        }
    }
}

/// A single-user stats summary (Facet mirror of `StatsSummary`). The `period` is
/// carried as its lowercase string form.
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Debug)]
pub struct StatsSummaryView {
    pub period: String,
    pub reviews: i64,
    pub time_spent_seconds: i64,
    pub average_rating: f64,
    pub answer_buttons: AnswerButtonCountsView,
    pub state_reviews: StateReviewCountsView,
    pub card_counts: CardStateCountsView,
}

impl From<&StatsSummary> for StatsSummaryView {
    fn from(s: &StatsSummary) -> Self {
        StatsSummaryView {
            period: s.period.as_str().to_string(),
            reviews: s.reviews,
            time_spent_seconds: s.time_spent_seconds,
            average_rating: s.average_rating,
            answer_buttons: AnswerButtonCountsView::from(&s.answer_buttons),
            state_reviews: StateReviewCountsView::from(&s.state_reviews),
            card_counts: CardStateCountsView::from(&s.card_counts),
        }
    }
}

/// One period's aggregates without `card_counts` (Facet mirror of
/// `StatsPeriodSummary`, used inside `StatsBundleView`).
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Debug)]
pub struct StatsPeriodSummaryView {
    pub period: String,
    pub reviews: i64,
    pub time_spent_seconds: i64,
    pub average_rating: f64,
    pub answer_buttons: AnswerButtonCountsView,
    pub state_reviews: StateReviewCountsView,
}

impl From<&StatsPeriodSummary> for StatsPeriodSummaryView {
    fn from(s: &StatsPeriodSummary) -> Self {
        StatsPeriodSummaryView {
            period: s.period.as_str().to_string(),
            reviews: s.reviews,
            time_spent_seconds: s.time_spent_seconds,
            average_rating: s.average_rating,
            answer_buttons: AnswerButtonCountsView::from(&s.answer_buttons),
            state_reviews: StateReviewCountsView::from(&s.state_reviews),
        }
    }
}

/// All three stats periods for one filter + the shared card counts (Facet mirror
/// of `StatsBundle`).
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Debug)]
pub struct StatsBundleView {
    pub card_counts: CardStateCountsView,
    pub today: StatsPeriodSummaryView,
    pub month: StatsPeriodSummaryView,
    pub all: StatsPeriodSummaryView,
}

impl From<&StatsBundle> for StatsBundleView {
    fn from(b: &StatsBundle) -> Self {
        StatsBundleView {
            card_counts: CardStateCountsView::from(&b.card_counts),
            today: StatsPeriodSummaryView::from(&b.today),
            month: StatsPeriodSummaryView::from(&b.month),
            all: StatsPeriodSummaryView::from(&b.all),
        }
    }
}

/// One section of the grouped answer-buttons chart (Facet mirror of
/// `AnswerButtonBucket`).
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Eq, Debug)]
pub struct AnswerButtonBucketView {
    pub bucket: String,
    pub again: i64,
    pub hard: i64,
    pub good: i64,
    pub easy: i64,
}

impl From<&AnswerButtonBucket> for AnswerButtonBucketView {
    fn from(b: &AnswerButtonBucket) -> Self {
        AnswerButtonBucketView {
            bucket: b.bucket.clone(),
            again: b.again,
            hard: b.hard,
            good: b.good,
            easy: b.easy,
        }
    }
}

/// Grouped answer-buttons chart data (Facet mirror of `AnswerButtonsStats`).
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Eq, Debug)]
pub struct AnswerButtonsStatsView {
    pub period: String,
    pub buckets: Vec<AnswerButtonBucketView>,
}

impl From<&AnswerButtonsStats> for AnswerButtonsStatsView {
    fn from(s: &AnswerButtonsStats) -> Self {
        AnswerButtonsStatsView {
            period: s.period.as_str().to_string(),
            buckets: s.buckets.iter().map(AnswerButtonBucketView::from).collect(),
        }
    }
}

/// One day of Anki's "Reviews" graph (Facet mirror of `ReviewCountDay`).
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Eq, Debug)]
pub struct ReviewCountDayView {
    pub day_offset: i64,
    pub learn: i64,
    pub learn_ms: i64,
    pub relearn: i64,
    pub relearn_ms: i64,
    pub young: i64,
    pub young_ms: i64,
    pub mature: i64,
    pub mature_ms: i64,
}

impl From<&ReviewCountDay> for ReviewCountDayView {
    fn from(d: &ReviewCountDay) -> Self {
        ReviewCountDayView {
            day_offset: d.day_offset,
            learn: d.learn,
            learn_ms: d.learn_ms,
            relearn: d.relearn,
            relearn_ms: d.relearn_ms,
            young: d.young,
            young_ms: d.young_ms,
            mature: d.mature,
            mature_ms: d.mature_ms,
        }
    }
}

/// Anki's "Reviews" graph data (Facet mirror of `ReviewCounts`).
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Eq, Debug)]
pub struct ReviewCountsView {
    pub period: String,
    pub period_days: i64,
    pub days_studied: i64,
    pub total_reviews: i64,
    pub total_time_ms: i64,
    pub days: Vec<ReviewCountDayView>,
}

impl From<&ReviewCounts> for ReviewCountsView {
    fn from(s: &ReviewCounts) -> Self {
        ReviewCountsView {
            period: s.period.as_str().to_string(),
            period_days: s.period_days,
            days_studied: s.days_studied,
            total_reviews: s.total_reviews,
            total_time_ms: s.total_time_ms,
            days: s.days.iter().map(ReviewCountDayView::from).collect(),
        }
    }
}

/// One local clock hour of Anki's "Hours" graph (Facet mirror of `HourBucket`).
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Eq, Debug)]
pub struct HourBucketView {
    pub hour: i64,
    pub total: i64,
    pub correct: i64,
}

impl From<&HourBucket> for HourBucketView {
    fn from(b: &HourBucket) -> Self {
        HourBucketView {
            hour: b.hour,
            total: b.total,
            correct: b.correct,
        }
    }
}

/// Anki's "Hours" graph data (Facet mirror of `HourlyStats`).
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Eq, Debug)]
pub struct HourlyStatsView {
    pub period: String,
    pub hours: Vec<HourBucketView>,
}

impl From<&HourlyStats> for HourlyStatsView {
    fn from(s: &HourlyStats) -> Self {
        HourlyStatsView {
            period: s.period.as_str().to_string(),
            hours: s.hours.iter().map(HourBucketView::from).collect(),
        }
    }
}

/// A histogram bucket (Facet mirror of `StatBucket`).
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Eq, Debug)]
pub struct StatBucketView {
    pub value: i64,
    pub count: i64,
}

impl From<&StatBucket> for StatBucketView {
    fn from(b: &StatBucket) -> Self {
        StatBucketView {
            value: b.value,
            count: b.count,
        }
    }
}

/// A time-series point (Facet mirror of `TrendPoint`).
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Debug)]
pub struct TrendPointView {
    pub date: String,
    pub average: f64,
}

impl From<&TrendPoint> for TrendPointView {
    fn from(t: &TrendPoint) -> Self {
        TrendPointView {
            date: t.date.clone(),
            average: t.average,
        }
    }
}

/// Interval/stability/difficulty stats (Facet mirror of `IntervalStats`).
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Debug)]
pub struct IntervalStatsView {
    pub interval_distribution: Vec<StatBucketView>,
    pub stability_distribution: Vec<StatBucketView>,
    pub difficulty_distribution: Vec<StatBucketView>,
    pub difficulty_percent_distribution: Vec<StatBucketView>,
    pub difficulty_median_percent: f64,
    pub interval_trend: Vec<TrendPointView>,
    pub stability_trend: Vec<TrendPointView>,
}

impl From<&IntervalStats> for IntervalStatsView {
    fn from(s: &IntervalStats) -> Self {
        IntervalStatsView {
            interval_distribution: s
                .interval_distribution
                .iter()
                .map(StatBucketView::from)
                .collect(),
            stability_distribution: s
                .stability_distribution
                .iter()
                .map(StatBucketView::from)
                .collect(),
            difficulty_distribution: s
                .difficulty_distribution
                .iter()
                .map(StatBucketView::from)
                .collect(),
            difficulty_percent_distribution: s
                .difficulty_percent_distribution
                .iter()
                .map(StatBucketView::from)
                .collect(),
            difficulty_median_percent: s.difficulty_median_percent,
            interval_trend: s.interval_trend.iter().map(TrendPointView::from).collect(),
            stability_trend: s.stability_trend.iter().map(TrendPointView::from).collect(),
        }
    }
}

/// A per-deck/per-note-type breakdown (Facet mirror of `Breakdown`, US-10.7).
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Debug)]
pub struct BreakdownView {
    pub id: i64,
    pub label: String,
    pub reviews: i64,
    pub retention: f64,
}

impl From<&Breakdown> for BreakdownView {
    fn from(b: &Breakdown) -> Self {
        BreakdownView {
            id: b.id,
            label: b.label.clone(),
            reviews: b.reviews,
            retention: b.retention,
        }
    }
}

/// A deck's coverage within a class (Facet mirror of `DeckCoverage`, US-10.8).
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Eq, Debug)]
pub struct DeckCoverageView {
    pub deck_id: i64,
    pub deck_title: String,
    pub card_count: i64,
}

impl From<&DeckCoverage> for DeckCoverageView {
    fn from(d: &DeckCoverage) -> Self {
        DeckCoverageView {
            deck_id: d.deck_id,
            deck_title: d.deck_title.clone(),
            card_count: d.card_count,
        }
    }
}

/// A retention series point (Facet mirror of `RetentionPoint`, US-10.3).
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Debug)]
pub struct RetentionPointView {
    pub date: String,
    pub reviews: i64,
    pub retention: f64,
}

impl From<&RetentionPoint> for RetentionPointView {
    fn from(p: &RetentionPoint) -> Self {
        RetentionPointView {
            date: p.date.clone(),
            reviews: p.reviews,
            retention: p.retention,
        }
    }
}

/// Retention stats (Facet mirror of `RetentionStats`, US-10.3).
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Debug)]
pub struct RetentionStatsView {
    pub overall_retention: f64,
    pub total_reviews: i64,
    pub series: Vec<RetentionPointView>,
}

impl From<&RetentionStats> for RetentionStatsView {
    fn from(r: &RetentionStats) -> Self {
        RetentionStatsView {
            overall_retention: r.overall_retention,
            total_reviews: r.total_reviews,
            series: r.series.iter().map(RetentionPointView::from).collect(),
        }
    }
}

/// One row of Anki's true-retention table (Facet mirror of `RetentionRow`).
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Eq, Debug)]
pub struct RetentionRowView {
    pub period: String,
    pub pass: i64,
    pub fail: i64,
}

impl From<&RetentionRow> for RetentionRowView {
    fn from(r: &RetentionRow) -> Self {
        RetentionRowView {
            period: r.period.clone(),
            pass: r.pass,
            fail: r.fail,
        }
    }
}

/// Anki's true-retention table (Facet mirror of `RetentionTable`).
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Eq, Debug)]
pub struct RetentionTableView {
    pub young: Vec<RetentionRowView>,
    pub mature: Vec<RetentionRowView>,
    pub all: Vec<RetentionRowView>,
}

impl From<&RetentionTable> for RetentionTableView {
    fn from(t: &RetentionTable) -> Self {
        RetentionTableView {
            young: t.young.iter().map(RetentionRowView::from).collect(),
            mature: t.mature.iter().map(RetentionRowView::from).collect(),
            all: t.all.iter().map(RetentionRowView::from).collect(),
        }
    }
}

/// One day bucket of Anki's "Future due" graph (Facet mirror of `FutureDueDay`).
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Eq, Debug)]
pub struct FutureDueDayView {
    pub day: i64,
    pub count: i64,
}

impl From<&FutureDueDay> for FutureDueDayView {
    fn from(d: &FutureDueDay) -> Self {
        FutureDueDayView {
            day: d.day,
            count: d.count,
        }
    }
}

/// Anki's "Future due" graph data (Facet mirror of `FutureDueStats`).
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Eq, Debug)]
pub struct FutureDueStatsView {
    pub due: Vec<FutureDueDayView>,
    pub have_backlog: bool,
    pub daily_load: i64,
}

impl From<&FutureDueStats> for FutureDueStatsView {
    fn from(s: &FutureDueStats) -> Self {
        FutureDueStatsView {
            due: s.due.iter().map(FutureDueDayView::from).collect(),
            have_backlog: s.have_backlog,
            daily_load: s.daily_load,
        }
    }
}

/// One day bucket of Anki's "Added" graph (Facet mirror of `AddedDay`).
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Eq, Debug)]
pub struct AddedDayView {
    pub day_offset: i64,
    pub count: i64,
}

impl From<&AddedDay> for AddedDayView {
    fn from(d: &AddedDay) -> Self {
        AddedDayView {
            day_offset: d.day_offset,
            count: d.count,
        }
    }
}

/// Anki's "Added" graph data (Facet mirror of `AddedStats`).
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Eq, Debug)]
pub struct AddedStatsView {
    pub days: Vec<AddedDayView>,
}

impl From<&AddedStats> for AddedStatsView {
    fn from(s: &AddedStats) -> Self {
        AddedStatsView {
            days: s.days.iter().map(AddedDayView::from).collect(),
        }
    }
}

/// One 1%-retrievability bin (Facet mirror of `RetrievabilityBin`).
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Eq, Debug)]
pub struct RetrievabilityBinView {
    pub percent: i64,
    pub count: i64,
}

impl From<&RetrievabilityBin> for RetrievabilityBinView {
    fn from(b: &RetrievabilityBin) -> Self {
        RetrievabilityBinView {
            percent: b.percent,
            count: b.count,
        }
    }
}

/// Anki's "Card retrievability" histogram (Facet mirror of `RetrievabilityStats`).
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Debug)]
pub struct RetrievabilityStatsView {
    pub retrievability: Vec<RetrievabilityBinView>,
    pub average: f64,
    pub sum_by_card: f64,
    pub sum_by_note: f64,
}

impl From<&RetrievabilityStats> for RetrievabilityStatsView {
    fn from(s: &RetrievabilityStats) -> Self {
        RetrievabilityStatsView {
            retrievability: s
                .retrievability
                .iter()
                .map(RetrievabilityBinView::from)
                .collect(),
            average: s.average,
            sum_by_card: s.sum_by_card,
            sum_by_note: s.sum_by_note,
        }
    }
}

/// Reviews in a local hour (Facet mirror of `HourCount`, US-10.5).
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Eq, Debug)]
pub struct HourCountView {
    pub hour: i64,
    pub count: i64,
}

impl From<&HourCount> for HourCountView {
    fn from(h: &HourCount) -> Self {
        HourCountView {
            hour: h.hour,
            count: h.count,
        }
    }
}

/// Reviews on a local day (Facet mirror of `DayCount`, US-10.5).
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Eq, Debug)]
pub struct DayCountView {
    pub date: String,
    pub reviews: i64,
}

impl From<&DayCount> for DayCountView {
    fn from(d: &DayCount) -> Self {
        DayCountView {
            date: d.date.clone(),
            reviews: d.reviews,
        }
    }
}

/// Activity stats (Facet mirror of `ActivityStats`, US-10.5).
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Eq, Debug)]
pub struct ActivityStatsView {
    pub hourly: Vec<HourCountView>,
    pub daily: Vec<DayCountView>,
    pub current_streak: i64,
    pub longest_streak: i64,
}

impl From<&ActivityStats> for ActivityStatsView {
    fn from(a: &ActivityStats) -> Self {
        ActivityStatsView {
            hourly: a.hourly.iter().map(HourCountView::from).collect(),
            daily: a.daily.iter().map(DayCountView::from).collect(),
            current_streak: a.current_streak,
            longest_streak: a.longest_streak,
        }
    }
}

/// A difficult card (Facet mirror of `CardDifficultyRow`, US-10.9).
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Debug)]
pub struct CardDifficultyRowView {
    pub card_id: i64,
    pub front: String,
    pub again_count: i64,
    pub lapses: i64,
    pub reviews: i64,
    pub retention: f64,
    pub stuck: bool,
}

impl From<&CardDifficultyRow> for CardDifficultyRowView {
    fn from(r: &CardDifficultyRow) -> Self {
        CardDifficultyRowView {
            card_id: r.card_id,
            front: r.front.clone(),
            again_count: r.again_count,
            lapses: r.lapses,
            reviews: r.reviews,
            retention: r.retention,
            stuck: r.stuck,
        }
    }
}

/// A card-difficulty report (Facet mirror of `CardDifficultyReport`, US-10.9).
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Debug)]
pub struct CardDifficultyReportView {
    pub deck_id: i64,
    pub cards: Vec<CardDifficultyRowView>,
}

impl From<&CardDifficultyReport> for CardDifficultyReportView {
    fn from(r: &CardDifficultyReport) -> Self {
        CardDifficultyReportView {
            deck_id: r.deck_id,
            cards: r.cards.iter().map(CardDifficultyRowView::from).collect(),
        }
    }
}

/// A CSV export payload (Facet mirror of `ExportResponse`, US-10.10).
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Eq, Debug)]
pub struct ExportView {
    pub filename: String,
    pub csv: String,
}

impl From<&ExportResponse> for ExportView {
    fn from(e: &ExportResponse) -> Self {
        ExportView {
            filename: e.filename.clone(),
            csv: e.csv.clone(),
        }
    }
}

/// The caller's server-side preferences (Facet mirror of `UserPreferences`,
/// US-4.19). All fields are plain scalars/strings.
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Eq, Debug)]
pub struct PreferencesView {
    pub learn_ahead_minutes: i64,
    pub day_start_hour: i64,
    pub timezone: String,
    pub timebox_time_limit: i64,
}

impl From<&UserPreferences> for PreferencesView {
    fn from(p: &UserPreferences) -> Self {
        PreferencesView {
            learn_ahead_minutes: p.learn_ahead_minutes,
            day_start_hour: p.day_start_hour,
            timezone: p.timezone.clone(),
            timebox_time_limit: p.timebox_time_limit,
        }
    }
}

/// Build the nested deck tree from the flat `GET /decks` response.
///
/// Children are attached to their parent by `parent_id` (decks whose
/// `parent_id` is `None` or points at a deck not in the list become roots), and
/// both roots and siblings keep the order of the input list.
fn build_deck_tree(decks: &[DeckResponse]) -> Vec<DeckSummary> {
    // Phase 1: one `DeckSummary` per deck (children empty initially), keyed by
    // id. Keep them in a map so we can attach children without moving parents
    // out from under their own children.
    let mut by_id: std::collections::HashMap<i64, DeckSummary> = decks
        .iter()
        .map(|d| {
            (
                d.id,
                DeckSummary {
                    id: d.id,
                    title: d.title.clone(),
                    new_count: d.new_count.unwrap_or(0),
                    learning_count: d.learning_count.unwrap_or(0),
                    review_count: d.review_count.unwrap_or(0),
                    total_count: d.total_count.unwrap_or(0),
                    studyable: d.studyable,
                    children: Vec::new(),
                },
            )
        })
        .collect();

    // Phase 2: for each input deck (in order), move it into its parent's
    // `children` (or keep it as a root). We take-and-reinsert so a deck can be
    // both a child and a parent of deeper decks.
    let mut roots: Vec<i64> = Vec::new();
    for d in decks {
        match d.parent_id {
            Some(pid) if by_id.contains_key(&pid) => {
                if let Some(node) = by_id.remove(&d.id) {
                    by_id.get_mut(&pid).unwrap().children.push(node);
                }
            }
            _ => roots.push(d.id),
        }
    }

    roots
        .into_iter()
        .filter_map(|id| by_id.remove(&id))
        .collect()
}

/// Find a deck (by id) in the flat `GET /decks` list, returning a `DeckSummary`
/// clone for selection. Returns `None` for an unknown id.
fn find_deck(decks: &[DeckResponse], deck_id: i64) -> Option<DeckSummary> {
    let d = decks.iter().find(|d| d.id == deck_id)?;
    Some(DeckSummary {
        id: d.id,
        title: d.title.clone(),
        new_count: d.new_count.unwrap_or(0),
        learning_count: d.learning_count.unwrap_or(0),
        review_count: d.review_count.unwrap_or(0),
        total_count: d.total_count.unwrap_or(0),
        studyable: d.studyable,
        children: Vec::new(),
    })
}


/// Re-fetch the card browser using the last stored filter (returns a `Render` for
/// the current state, chained with a `CardsRequested` command). For browser action
/// completions, which refresh the list rather than the study loop.
fn refresh_browser(model: &Model) -> Command<Effect, Event> {
    let Some(filter) = model.browser_filter.clone() else {
        return render::render();
    };
    render::render().and(Command::event(Event::CardsRequested { filter }))
}

/// Request authoritative per-deck due counts (`GET /decks/counts`). Chained after
/// browser/card actions that change a card's scheduling state so the deck-list
/// badges stay in sync (the server is the single source of truth for counts).
fn refresh_deck_counts() -> Command<Effect, Event> {
    Command::event(Event::DecksCountsRequested)
}

/// Re-fetch the deck-detail for the deck whose manage-collaborators dialog is
/// open (no-op if none is selected).
fn refresh_deck_detail(model: &Model) -> Command<Effect, Event> {
    let Some(detail) = &model.deck_detail else {
        return render::render();
    };
    render::render().and(Command::event(Event::DeckDetailRequested {
        deck_id: detail.deck.id,
    }))
}

/// Refresh the note-type list, and re-select the currently-open note type so its
/// detail stays in sync after a mutation (no-op if none is selected).
fn refresh_note_types_and_detail(model: &Model) -> Command<Effect, Event> {
    let list = Command::event(Event::NoteTypesRequested);
    match model.selected_note_type.as_ref() {
        Some(nt) => render::render()
            .and(Command::event(Event::NoteTypeSelect {
                note_type_id: nt.id,
            }))
            .and(list),
        None => render::render().and(list),
    }
}

/// Refresh the class list after a class mutation.
fn refresh_classes() -> Command<Effect, Event> {
    render::render().and(Command::event(Event::ClassesRequested))
}

/// Re-fetch the open class's roster after a member mutation (no-op if none).
fn refresh_class_roster(model: &Model) -> Command<Effect, Event> {
    match model.selected_class.as_ref() {
        Some(roster) => render::render().and(Command::event(Event::ClassRosterRequested {
            class_id: roster.detail.id,
        })),
        None => render::render(),
    }
}

/// Re-fetch the distinct tag namespace (`GET /tags`) and its `::`-tree shape
/// (`GET /tags/tree`) so the sidebar's filter tree reflects newly-created tags
/// after a note save/tag mutation, plus the unused-tag count (`GET /tags/stats`).
fn refresh_tags() -> Command<Effect, Event> {
    Command::event(Event::TagsRequested)
        .and(Command::event(Event::TagTreeRequested))
        .and(Command::event(Event::TagsStatsRequested))
}

/// Re-sync `browser_selected` to the matching card in `browser_cards` (the single
/// source of truth), so the shell's inspector reflects the freshest data after a
/// list refresh or an in-place flag update. Clears to `None` when the selected
/// card is no longer in the list.
fn resync_browser_selected(model: &mut Model) {
    let Some(sel_id) = model.browser_selected.as_ref().map(|c| c.card_id) else {
        return;
    };
    model.browser_selected = model.browser_cards.iter().find(|c| c.card_id == sel_id).cloned();
}

/// Re-sync `notes_selected` to the matching note in `model.notes` (the single
/// source of truth) after a list refresh or edit. Clears to `None` when the
/// selected note is no longer present.
fn resync_notes_selected(model: &mut Model) {
    let Some(sel_id) = model.notes_selected.as_ref().map(|n| n.id) else {
        return;
    };
    model.notes_selected = model.notes.iter().find(|n| n.id == sel_id).cloned();
}

/// Re-fetch the notes list using the last stored filter.
fn refresh_notes(model: &Model) -> Command<Effect, Event> {
    let Some(filter) = model.notes_filter.clone() else {
        // No filter recorded yet — fall back to a default first page.
        return render::render().and(Command::event(Event::NotesRequested {
            filter: NoteBrowserFilter::default(),
        }));
    };
    render::render().and(Command::event(Event::NotesRequested { filter }))
}

/// Convert the editor's `String`-valued fields into the wire `Map<String, Value>`.
fn fields_to_map(fields: HashMap<String, String>) -> serde_json::Map<String, serde_json::Value> {
    fields
        .into_iter()
        .map(|(k, v)| (k, serde_json::Value::String(v)))
        .collect()
}

/// The shell-facing view of a deck-options preset (a `Facet`/`PartialEq`-friendly
/// mirror of the contracts `DeckOptions`, following the same pattern as
/// `DeckSummary`/`StudyCardView`). Enums are exposed as their serde `snake_case`
/// string names so the shell can render human labels without depending on the
/// contracts enum types (which don't implement `Facet`).
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Debug)]
pub struct DeckOptionsView {
    pub id: i64,
    pub school_id: i64,
    pub name: String,
    pub learning_steps: Vec<i64>,
    pub relearning_steps: Vec<i64>,
    pub desired_retention: f64,
    pub bury_new: bool,
    pub bury_review: bool,
    pub bury_interday: bool,
    pub new_per_day: i64,
    pub review_per_day: i64,
    pub leech_threshold: i64,
    pub maximum_answer_seconds: i64,
    pub maximum_interval: i64,
    pub new_gather_order: String,
    pub new_sort_order: String,
    pub new_review_order: String,
    pub interday_order: String,
    pub review_sort_order: String,
    pub insertion_order: String,
    pub leech_action: String,
    pub show_on_screen_timer: bool,
    pub stop_timer_on_answer: bool,
    pub dont_play_audio_automatically: bool,
    pub skip_question_when_replaying_answer: bool,
    pub auto_advance_seconds_show_question: f64,
    pub auto_advance_seconds_show_answer: f64,
    pub auto_advance_wait_for_audio: bool,
    pub auto_advance_question_action: String,
    pub auto_advance_answer_action: String,
    pub easy_days: Vec<String>,
    pub fsrs_parameters: Vec<f32>,
}

impl From<&DeckOptions> for DeckOptionsView {
    fn from(o: &DeckOptions) -> Self {
        DeckOptionsView {
            id: o.id,
            school_id: o.school_id,
            name: o.name.clone(),
            learning_steps: o.learning_steps.clone(),
            relearning_steps: o.relearning_steps.clone(),
            desired_retention: o.desired_retention,
            bury_new: o.bury_new,
            bury_review: o.bury_review,
            bury_interday: o.bury_interday,
            new_per_day: o.new_per_day,
            review_per_day: o.review_per_day,
            leech_threshold: o.leech_threshold,
            maximum_answer_seconds: o.maximum_answer_seconds,
            maximum_interval: o.maximum_interval,
            new_gather_order: serde_name(&o.new_gather_order),
            new_sort_order: serde_name(&o.new_sort_order),
            new_review_order: serde_name(&o.new_review_order),
            interday_order: serde_name(&o.interday_order),
            review_sort_order: serde_name(&o.review_sort_order),
            insertion_order: serde_name(&o.insertion_order),
            leech_action: serde_name(&o.leech_action),
            show_on_screen_timer: o.show_on_screen_timer,
            stop_timer_on_answer: o.stop_timer_on_answer,
            dont_play_audio_automatically: o.dont_play_audio_automatically,
            skip_question_when_replaying_answer: o.skip_question_when_replaying_answer,
            auto_advance_seconds_show_question: o.auto_advance_seconds_show_question,
            auto_advance_seconds_show_answer: o.auto_advance_seconds_show_answer,
            auto_advance_wait_for_audio: o.auto_advance_wait_for_audio,
            auto_advance_question_action: serde_name(&o.auto_advance_question_action),
            auto_advance_answer_action: serde_name(&o.auto_advance_answer_action),
            easy_days: o.easy_days.iter().map(serde_name).collect(),
            fsrs_parameters: o.fsrs_parameters.clone(),
        }
    }
}

/// A shell-facing summary of a reusable preset (id + name) for the US-4.11
/// assign-preset affordance. Mirrors `DeckSummary`; `DeckOptions` itself isn't
/// `Facet`-derived, so this carries just the fields the picker needs.
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Eq, Debug)]
pub struct PresetSummary {
    pub id: i64,
    pub name: String,
}

impl From<&DeckOptions> for PresetSummary {
    fn from(o: &DeckOptions) -> Self {
        PresetSummary {
            id: o.id,
            name: o.name.clone(),
        }
    }
}

/// A shell-facing tag (id + full `::`-hierarchical name) for the sidebar.
/// Mirrors `DeckSummary`; the contracts `Tag` isn't `Facet`-derived, so this
/// carries the fields the shell renders.
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Eq, Debug)]
pub struct TagView {
    pub id: i64,
    pub name: String,
}

impl From<&Tag> for TagView {
    fn from(t: &Tag) -> Self {
        TagView {
            id: t.id,
            name: t.name.clone(),
        }
    }
}

/// A shell-facing node in the `::` tag tree. Mirrors the contracts `TagNode`
/// (which isn't `Facet`-derived); `children` are nested recursively.
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Eq, Debug)]
pub struct TagNodeView {
    pub name: String,
    pub children: Vec<TagNodeView>,
}

impl From<&TagNode> for TagNodeView {
    fn from(n: &TagNode) -> Self {
        TagNodeView {
            name: n.name.clone(),
            children: n.children.iter().map(TagNodeView::from).collect(),
        }
    }
}

/// Serialize a `Serialize` value to its snake_case wire name (e.g. an enum
/// variant) and return it sans quotes.
fn serde_name<T: Serialize>(v: &T) -> String {
    serde_json::to_string(v)
        .expect("serialize enum")
        .trim_matches('"')
        .to_string()
}

/// The client-side form of a deck-options edit (the shell forwards this; every
/// field is `Option` so only the *changed* fields are present). Enum fields are
/// `String` in their serde `snake_case` wire form (parsed back to contracts
/// enums in `to_update`). This mirrors `DeckOptionsView` and exists because the
/// contracts `UpdateDeckOptions`/enums don't implement `Facet`.
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Debug)]
pub struct DeckOptionsEdit {
    pub name: Option<String>,
    pub learning_steps: Option<String>,
    pub relearning_steps: Option<String>,
    pub desired_retention: Option<f64>,
    pub bury_new: Option<bool>,
    pub bury_review: Option<bool>,
    pub bury_interday: Option<bool>,
    pub new_per_day: Option<i64>,
    pub review_per_day: Option<i64>,
    pub leech_threshold: Option<i64>,
    pub maximum_answer_seconds: Option<i64>,
    pub maximum_interval: Option<i64>,
    pub leech_action: Option<String>,
    pub new_gather_order: Option<String>,
    pub new_sort_order: Option<String>,
    pub new_review_order: Option<String>,
    pub interday_order: Option<String>,
    pub review_sort_order: Option<String>,
    pub insertion_order: Option<String>,
    pub show_on_screen_timer: Option<bool>,
    pub stop_timer_on_answer: Option<bool>,
    pub dont_play_audio_automatically: Option<bool>,
    pub skip_question_when_replaying_answer: Option<bool>,
    pub auto_advance_seconds_show_question: Option<f64>,
    pub auto_advance_seconds_show_answer: Option<f64>,
    pub auto_advance_wait_for_audio: Option<bool>,
    pub auto_advance_question_action: Option<String>,
    pub auto_advance_answer_action: Option<String>,
    pub easy_days: Option<Vec<String>>,
    pub fsrs_parameters: Option<Vec<f32>>,
}

impl DeckOptionsEdit {
    /// Validate the edit against the matrix's min/max (the server rejects these;
    /// the client pre-checks so the user sees a local message instead of a failed
    /// save). Returns `Err(description)` on the first out-of-range value.
    pub fn validate(&self) -> Result<(), String> {
        checks(self.new_per_day, 0, 9999, "new cards/day")?;
        checks(self.review_per_day, 0, 9999, "max reviews/day")?;
        checks(self.leech_threshold, 1, 9999, "leech threshold")?;
        checks(self.maximum_answer_seconds, 1, 7200, "maximum answer seconds")?;
        checks(self.maximum_interval, 1, 36500, "maximum interval")?;
        if let Some(r) = self.desired_retention {
            if !(0.70..=0.99).contains(&r) {
                return Err("desired retention must be 70%–99%".into());
            }
        }
        checks_f64(self.auto_advance_seconds_show_question, 0.0, 9999.0, "auto-advance seconds (question)")?;
        checks_f64(self.auto_advance_seconds_show_answer, 0.0, 9999.0, "auto-advance seconds (answer)")?;
        if let Some(days) = &self.easy_days {
            if days.len() != 7 {
                return Err("easy days must have exactly 7 entries".into());
            }
        }
        Ok(())
    }

    /// Convert this edit into a `UpdateDeckOptions` (only the `Some` fields are
    /// set). Enum strings are parsed back to contracts enums; an unrecognised
    /// string yields `Err` (call `validate`/the caller handles it).
    pub fn to_update(&self) -> Result<UpdateDeckOptions, String> {
        Ok(UpdateDeckOptions {
            name: self.name.clone(),
            learning_steps: self.learning_steps.clone(),
            relearning_steps: self.relearning_steps.clone(),
            desired_retention: self.desired_retention,
            bury_new: self.bury_new,
            bury_review: self.bury_review,
            bury_interday: self.bury_interday,
            new_per_day: self.new_per_day,
            review_per_day: self.review_per_day,
            leech_threshold: self.leech_threshold,
            leech_action: parse_enum(self.leech_action.as_deref())?,
            new_gather_order: parse_enum(self.new_gather_order.as_deref())?,
            new_sort_order: parse_enum(self.new_sort_order.as_deref())?,
            new_review_order: parse_enum(self.new_review_order.as_deref())?,
            interday_order: parse_enum(self.interday_order.as_deref())?,
            review_sort_order: parse_enum(self.review_sort_order.as_deref())?,
            show_on_screen_timer: self.show_on_screen_timer,
            stop_timer_on_answer: self.stop_timer_on_answer,
            dont_play_audio_automatically: self.dont_play_audio_automatically,
            skip_question_when_replaying_answer: self.skip_question_when_replaying_answer,
            auto_advance_seconds_show_question: self.auto_advance_seconds_show_question,
            auto_advance_seconds_show_answer: self.auto_advance_seconds_show_answer,
            auto_advance_wait_for_audio: self.auto_advance_wait_for_audio,
            auto_advance_question_action: parse_enum(self.auto_advance_question_action.as_deref())?,
            auto_advance_answer_action: parse_enum(self.auto_advance_answer_action.as_deref())?,
            maximum_answer_seconds: self.maximum_answer_seconds,
            maximum_interval: self.maximum_interval,
            easy_days: match &self.easy_days {
                Some(days) => Some(
                    days.iter()
                        .map(|d| {
                            parse_enum(Some(d.as_str()))?
                                .ok_or_else(|| format!("unknown easy-day value: {d}"))
                        })
                        .collect::<Result<Vec<_>, _>>()?,
                ),
                None => None,
            },
            insertion_order: parse_enum(self.insertion_order.as_deref())?,
            fsrs_parameters: self.fsrs_parameters.clone(),
        })
    }
}

/// Per-option range check helper (integers).
fn checks(v: Option<i64>, min: i64, max: i64, what: &str) -> Result<(), String> {
    if let Some(n) = v {
        if !(min..=max).contains(&n) {
            return Err(format!("{what} must be {min}..={max}"));
        }
    }
    Ok(())
}

/// Per-option range check helper (floats).
fn checks_f64(v: Option<f64>, min: f64, max: f64, what: &str) -> Result<(), String> {
    if let Some(n) = v {
        if !(min..=max).contains(&n) {
            return Err(format!("{what} must be {min}..={max}"));
        }
    }
    Ok(())
}

/// Parse a `None` → `None`, or a `Some(serde snake_case name)` → the matching
/// contracts enum variant (via its `Deserialize`).
fn parse_enum<T: for<'de> serde::Deserialize<'de>>(name: Option<&str>) -> Result<Option<T>, String> {
    match name {
        None => Ok(None),
        Some(s) => {
            let v = serde_json::from_str(&format!("\"{s}\""))
                .map_err(|_| format!("unknown enum value: {s}"))?;
            Ok(Some(v))
        }
    }
}

#[derive(Default)]
pub struct Anjuman;

impl crux_core::App for Anjuman {
    type Event = Event;
    type Model = Model;
    type ViewModel = ViewModel;
    type Effect = Effect;

    fn update(&self, event: Event, model: &mut Model) -> Command<Effect, Event> {
        match event {
            Event::LoginSubmit { email, password } => {
                model.busy = true;
                model.error = None;

                let body = LoginRequest { email, password };
                let call_api = Http::post(format!("{API_URL}/auth/login"))
                    .body_json(&body)
                    .expect("serialize login request")
                    .expect_json()
                    .build()
                    .then_send(Event::LoginResult);

                render::render().and(call_api)
            }

            Event::LoginResult(Ok(mut response)) => {
                let login = response.take_body().expect("login response has a body");
                model.auth = Auth::Authenticated {
                    token: login.token.clone(),
                    user: login.user.clone(),
                };
                model.busy = false;
                model.error = None;

                // Persist the token so the session survives a reload, then fetch
                // the decks for the freshly-authenticated user.
                let store = crux_kv::KeyValue::set(TOKEN_KEY, login.token.into_bytes())
                    .then_send(Event::TokenStored);

                render::render().and(store).and(Command::event(Event::DecksRequested))
            }

            Event::LoginResult(Err(e)) => {
                model.busy = false;
                model.error = Some(e.to_string());
                render::render()
            }

            Event::RestoreSession => {
                // Read the persisted token; `TokenRead` decides whether to call
                // `/me` with it.
                crux_kv::KeyValue::get(TOKEN_KEY).then_send(Event::TokenRead)
            }

            Event::TokenRead(result) => {
                let token = match result {
                    Ok(Some(bytes)) => String::from_utf8(bytes).ok(),
                    _ => None,
                };

                match token {
                    Some(token) => {
                        // Carry the token across the `/me` round-trip, then
                        // validate it against /me.
                        model.pending_token = Some(token.clone());
                        model.busy = true;
                        Http::get(format!("{API_URL}/me"))
                            .header("authorization", format!("Bearer {token}"))
                            .expect_json()
                            .build()
                            .then_send(Event::MeResult)
                    }
                    None => render::render(), // not signed in; nothing to do
                }
            }

            Event::MeResult(Ok(mut response)) => {
                let user = response.take_body().expect("me response has a body");
                let token = model.pending_token.take().unwrap_or_default();
                model.auth = Auth::Authenticated { token, user };
                model.busy = false;
                render::render().and(Command::event(Event::DecksRequested))
            }

            Event::MeResult(Err(_)) => {
                // Token invalid/expired: clear it and return to signed-out.
                model.pending_token = None;
                model.auth = Auth::Unauthenticated;
                model.busy = false;
                let clear = crux_kv::KeyValue::delete(TOKEN_KEY).then_send(Event::TokenDeleted);
                render::render().and(clear)
            }

            Event::Logout => {
                model.auth = Auth::Unauthenticated;
                model.busy = false;
                model.error = None;
                model.decks.clear();
                model.decks_error = None;
                model.decks_loaded = false;
                model.deck_detail = None;
                model.deck_detail_error = None;
                model.user_search.clear();
                model.user_search_error = None;
                model.selected_deck = None;
                model.selected_deck_view = DeckView::Study;
                model.current_card = None;
                model.counts = StudyCounts::default();
                model.study_error = None;
                model.deck_options = None;
                model.deck_options_error = None;
                model.tags.clear();
                model.tag_tree.clear();
                model.tags_error = None;
                model.card_action_error = None;
                model.browser_cards.clear();
                model.browser_selected = None;
                model.browser_filter = None;
                model.browser_error = None;
                model.note_types.clear();
                model.note_types_error = None;
                model.selected_note_type = None;
                model.notes.clear();
                model.notes_filter = None;
                model.notes_error = None;
                model.notes_selected = None;
                model.study_note = None;
                model.pending_note_delete = None;
                model.import_result = None;
                model.import_error = None;
                model.study_frame = None;
                model.study_frame_error = None;
                model.pending_frame = None;
                model.classes.clear();
                model.selected_class = None;
                model.class_error = None;
                model.dashboard = None;
                model.my_stats = None;
                model.my_daily.clear();
                model.class_analytics = None;
                model.student_detail = None;
                model.analytics_error = None;
                model.stats = None;
                model.stats_bundle = None;
                model.answer_buttons_stats = None;
                model.review_counts = None;
                model.hours_stats = None;
                model.stats_error = None;
                model.interval_stats = None;
                model.interval_stats_error = None;
                model.retention_stats = None;
                model.retention_table = None;
                model.future_due_stats = None;
                model.added_stats = None;
                model.retrievability_stats = None;
                model.activity = None;
                model.export_data = None;
                model.card_difficulty = None;
                model.stats_extra_error = None;
                model.preferences = None;
                model.preferences_error = None;
                model.route = CurrentRoute::DeckList;
                let clear = crux_kv::KeyValue::delete(TOKEN_KEY).then_send(Event::TokenDeleted);
                render::render().and(clear)
            }

            Event::OpenDeck { deck_id } => {
                // Only decks already in the list are openable; an unknown id is
                // a no-op (no crash, no bogus selection). Opening lands on the
                // Study sub-view and begins the study fetch directly.
                if let Some(summary) = find_deck(&model.decks, deck_id) {
                    model.selected_deck = Some(summary);
                    model.selected_deck_view = DeckView::Study;
                    model.route = CurrentRoute::Study;
                    return render::render().and(Command::event(Event::StartStudy));
                }
                render::render()
            }

            Event::OpenDeckOptions { deck_id } => {
                // Open a deck directly into its Options sub-view: select it and
                // fetch its preset.
                if let Some(summary) = find_deck(&model.decks, deck_id) {
                    model.selected_deck = Some(summary);
                    model.selected_deck_view = DeckView::Options;
                    model.route = CurrentRoute::DeckOptions;
                    return render::render().and(Command::event(Event::DeckOptionsRequested {
                        deck_id,
                    }));
                }
                render::render()
            }

            Event::CloseDeck => {
                // Back-navigation: drop the selection and any in-flight study
                // state, but keep auth + decks (unlike `Logout`). Re-opening a
                // deck always starts on the Study sub-view.
                clear_deck_selection(model);
                model.route = CurrentRoute::DeckList;
                render::render()
            }

            Event::ShowDeckList => {
                // Top-level nav: wins over an open deck (clears it) and lands on
                // the list.
                clear_deck_selection(model);
                model.route = CurrentRoute::DeckList;
                render::render()
            }

            Event::ShowCards => {
                // Top-level nav: leave any open deck and open the card browser.
                clear_deck_selection(model);
                model.route = CurrentRoute::Cards;
                model.browser_error = None;
                render::render()
            }

            Event::ShowNotes => {
                // Top-level nav: leave any open deck and open the notes browser.
                clear_deck_selection(model);
                model.route = CurrentRoute::Notes;
                model.notes_error = None;
                render::render()
            }

            Event::ShowNoteTypes => {
                // Top-level nav: leave any open deck and open the note-type editor.
                clear_deck_selection(model);
                model.route = CurrentRoute::NoteTypes;
                model.note_types_error = None;
                model.selected_note_type = None;
                render::render().and(Command::event(Event::NoteTypesRequested))
            }

            Event::ShowClasses => {
                // Top-level nav: leave any open deck and open the classes screen.
                clear_deck_selection(model);
                model.route = CurrentRoute::Classes;
                model.class_error = None;
                model.selected_class = None;
                render::render().and(Command::event(Event::ClassesRequested))
            }

            Event::ShowDashboard => {
                // Top-level nav: leave any open deck and open the dashboard screen.
                clear_deck_selection(model);
                model.route = CurrentRoute::Dashboard;
                model.analytics_error = None;
                render::render().and(Command::event(Event::DashboardRequested))
            }

            Event::DeckOptionsRequested { deck_id } => {
                // Resolve the selected deck's effective `options_id` and fetch its
                // preset. Requires an authenticated token; otherwise a no-op.
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                let Some(options_id) = model
                    .decks
                    .iter()
                    .find(|d| d.id == deck_id)
                    .map(|d| d.options_id)
                else {
                    // Unknown deck — no bogus request.
                    return render::render();
                };
                model.deck_options = None;
                model.deck_options_error = None;
                Http::get(format!("{API_URL}/deck-options/{options_id}"))
                    .header("authorization", format!("Bearer {token}"))
                    .expect_json()
                    .build()
                    .then_send(Event::DeckOptionsResult)
            }

            Event::DeckOptionsResult(Ok(mut response)) => {
                model.deck_options =
                    Some(response.take_body().expect("deck-options response has a body"));
                model.deck_options_error = None;
                render::render()
            }

            Event::DeckOptionsResult(Err(e)) => {
                model.deck_options = None;
                model.deck_options_error = Some(e.to_string());
                render::render()
            }

            Event::DeckOptionsSave(edit) => {
                // Requires a loaded preset (the PATCH id) + an authenticated
                // token; otherwise a no-op.
                let Some(preset) = &model.deck_options else {
                    return render::render();
                };
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                // Local validation: reject out-of-range values before any
                // request is emitted, so the user sees a local error.
                if let Err(msg) = edit.validate() {
                    model.deck_options_error = Some(msg);
                    return render::render();
                }
                let update = match edit.to_update() {
                    Ok(u) => u,
                    Err(msg) => {
                        model.deck_options_error = Some(msg);
                        return render::render();
                    }
                };
                model.deck_options_error = None;
                Http::patch(format!("{API_URL}/deck-options/{}", preset.id))
                    .header("authorization", format!("Bearer {token}"))
                    .body_json(&update)
                    .expect("serialize deck options update")
                    .expect_json()
                    .build()
                    .then_send(Event::DeckOptionsSaved)
            }

            Event::DeckOptionsSaved(Ok(mut response)) => {
                model.deck_options =
                    Some(response.take_body().expect("deck-options response has a body"));
                model.deck_options_error = None;
                render::render()
            }

            Event::DeckOptionsSaved(Err(e)) => {
                // Keep the currently-loaded preset (so the shell's edited values
                // are not lost) and surface the save error.
                model.deck_options_error = Some(e.to_string());
                render::render()
            }

            Event::DeckOptionsAssign { deck_id, options_id } => {
                // Requires an authenticated token; otherwise a no-op.
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                let body = SetDeckOptions { options_id };
                Http::patch(format!("{API_URL}/decks/{deck_id}/options"))
                    .header("authorization", format!("Bearer {token}"))
                    .body_json(&body)
                    .expect("serialize set deck options")
                    .expect_json()
                    .build()
                    .then_send(Event::DeckOptionsAssigned)
            }

            Event::DeckOptionsAssigned(Ok(mut response)) => {
                let deck = response.take_body().expect("set options response has a body");
                // Reflect the new effective `options_id` back into the deck list
                // (so subsequent fetches target the right preset).
                if let Some(existing) = model.decks.iter_mut().find(|d| d.id == deck.id) {
                    existing.options_id = deck.options_id;
                }
                model.deck_options_error = None;
                // Re-fetch the (possibly changed) preset for the updated deck so
                // the shell re-renders the newly-assigned options.
                render::render().and(Command::event(Event::DeckOptionsRequested {
                    deck_id: deck.id,
                }))
            }

            Event::DeckOptionsAssigned(Err(e)) => {
                model.deck_options_error = Some(e.to_string());
                render::render()
            }

            Event::DeckOptionsListRequested => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.presets_error = None;
                Http::get(format!("{API_URL}/deck-options"))
                    .header("authorization", format!("Bearer {token}"))
                    .expect_json()
                    .build()
                    .then_send(Event::DeckOptionsListResult)
            }

            Event::DeckOptionsListResult(Ok(mut response)) => {
                model.presets =
                    response.take_body().expect("deck-options list response has a body");
                model.presets_error = None;
                render::render()
            }

            Event::DeckOptionsListResult(Err(e)) => {
                model.presets_error = Some(e.to_string());
                render::render()
            }

            Event::TagsRequested => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.tags_error = None;
                Http::get(format!("{API_URL}/tags"))
                    .header("authorization", format!("Bearer {token}"))
                    .expect_json()
                    .build()
                    .then_send(Event::TagsResult)
            }

            Event::TagsResult(Ok(mut response)) => {
                model.tags = response.take_body().expect("tags response has a body");
                model.tags_error = None;
                render::render()
            }

            Event::TagsResult(Err(e)) => {
                model.tags_error = Some(e.to_string());
                render::render()
            }

            Event::TagsStatsRequested => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                Http::get(format!("{API_URL}/tags/stats"))
                    .header("authorization", format!("Bearer {token}"))
                    .expect_json()
                    .build()
                    .then_send(Event::TagsStatsResult)
            }

            Event::TagsStatsResult(Ok(mut response)) => {
                let stats = response.take_body().expect("tags stats response has a body");
                model.unused_tags = stats.unused;
                render::render()
            }

            Event::TagsStatsResult(Err(e)) => {
                model.tags_error = Some(e.to_string());
                render::render()
            }

            Event::TagTreeRequested => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.tags_error = None;
                Http::get(format!("{API_URL}/tags/tree"))
                    .header("authorization", format!("Bearer {token}"))
                    .expect_json()
                    .build()
                    .then_send(Event::TagTreeResult)
            }

            Event::ClearUnusedTags => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.tags_error = None;
                Http::delete(format!("{API_URL}/tags"))
                    .header("authorization", format!("Bearer {token}"))
                    .expect_json()
                    .build()
                    .then_send(Event::ClearUnusedTagsDone)
            }

            Event::ClearUnusedTagsDone(Ok(_)) => {
                model.tags_error = None;
                refresh_tags()
            }

            Event::ClearUnusedTagsDone(Err(e)) => {
                model.tags_error = Some(e.to_string());
                render::render()
            }

            Event::RenameTag { tag_id, name } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.tags_error = None;
                let body = RenameTag { name };
                Http::patch(format!("{API_URL}/tags/{tag_id}"))
                    .header("authorization", format!("Bearer {token}"))
                    .body_json(&body)
                    .expect("serialize rename tag")
                    .expect_json()
                    .build()
                    .then_send(Event::RenameTagDone)
            }

            Event::RenameTagDone(Ok(_)) => {
                model.tags_error = None;
                refresh_tags()
            }

            Event::RenameTagDone(Err(e)) => {
                model.tags_error = Some(e.to_string());
                render::render()
            }

            Event::FindReplaceTags { find, replace } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.tags_error = None;
                let body = FindReplaceTags { find, replace };
                Http::post(format!("{API_URL}/tags/find-replace"))
                    .header("authorization", format!("Bearer {token}"))
                    .body_json(&body)
                    .expect("serialize find-replace")
                    .expect_json()
                    .build()
                    .then_send(Event::FindReplaceTagsDone)
            }

            Event::FindReplaceTagsDone(Ok(_)) => {
                model.tags_error = None;
                refresh_tags()
            }

            Event::FindReplaceTagsDone(Err(e)) => {
                model.tags_error = Some(e.to_string());
                render::render()
            }

            Event::TagTreeResult(Ok(mut response)) => {
                model.tag_tree = response.take_body().expect("tag tree response has a body");
                model.tags_error = None;
                render::render()
            }

            Event::TagTreeResult(Err(e)) => {
                model.tags_error = Some(e.to_string());
                render::render()
            }

            Event::NoteTypesRequested => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.note_types_error = None;
                Http::get(format!("{API_URL}/note-types"))
                    .header("authorization", format!("Bearer {token}"))
                    .expect_json()
                    .build()
                    .then_send(Event::NoteTypesResult)
            }

            Event::NoteTypesResult(Ok(mut response)) => {
                model.note_types = response.take_body().expect("note-types response has a body");
                model.note_types_error = None;
                render::render()
            }

            Event::NoteTypesResult(Err(e)) => {
                model.note_types_error = Some(e.to_string());
                render::render()
            }

            Event::NoteTypeSelect { note_type_id } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.note_types_error = None;
                Http::get(format!("{API_URL}/note-types/{note_type_id}"))
                    .header("authorization", format!("Bearer {token}"))
                    .expect_json()
                    .build()
                    .then_send(Event::NoteTypeResult)
            }

            Event::NoteTypeResult(Ok(mut response)) => {
                model.selected_note_type =
                    Some(response.take_body().expect("note type has a body"));
                model.note_types_error = None;
                render::render()
            }

            Event::NoteTypeResult(Err(e)) => {
                model.note_types_error = Some(e.to_string());
                render::render()
            }

            Event::NoteTypeClone { note_type_id } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.note_types_error = None;
                Http::post(format!("{API_URL}/note-types/{note_type_id}/clone"))
                    .header("authorization", format!("Bearer {token}"))
                    .expect_json()
                    .build()
                    .then_send(Event::NoteTypeCloned)
            }

            Event::NoteTypeCloned(Ok(mut response)) => {
                model.note_types_error = None;
                let nt = response.take_body().expect("note type has a body");
                let id = nt.id;
                model.selected_note_type = Some(nt);
                render::render()
                    .and(Command::event(Event::NoteTypeSelect { note_type_id: id }))
                    .and(Command::event(Event::NoteTypesRequested))
            }

            Event::NoteTypeCloned(Err(e)) => {
                model.note_types_error = Some(e.to_string());
                render::render()
            }

            Event::NoteTypeUpdate {
                note_type_id,
                name,
                field_names,
                sort_field,
                styling,
            } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.note_types_error = None;
                let body = UpdateNoteType {
                    name,
                    field_names,
                    sort_field,
                    styling,
                };
                Http::patch(format!("{API_URL}/note-types/{note_type_id}"))
                    .header("authorization", format!("Bearer {token}"))
                    .body_json(&body)
                    .expect("serialize update note type")
                    .expect_json()
                    .build()
                    .then_send(Event::NoteTypeUpdated)
            }

            Event::NoteTypeUpdated(Ok(mut response)) => {
                model.selected_note_type =
                    Some(response.take_body().expect("note type has a body"));
                model.note_types_error = None;
                refresh_note_types_and_detail(model)
            }

            Event::NoteTypeUpdated(Err(e)) => {
                model.note_types_error = Some(e.to_string());
                render::render()
            }

            Event::NoteTypeDelete { note_type_id } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.note_types_error = None;
                Http::delete(format!("{API_URL}/note-types/{note_type_id}"))
                    .header("authorization", format!("Bearer {token}"))
                    .expect_json()
                    .build()
                    .then_send(Event::NoteTypeDeleted)
            }

            Event::NoteTypeDeleted(Ok(_)) => {
                model.selected_note_type = None;
                model.note_types_error = None;
                render::render().and(Command::event(Event::NoteTypesRequested))
            }

            Event::NoteTypeDeleted(Err(e)) => {
                model.note_types_error = Some(e.to_string());
                render::render()
            }

            Event::NoteTypeTemplateCreate {
                note_type_id,
                name,
                front_pattern,
                back_pattern,
            } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.note_types_error = None;
                let body = CreateTemplate {
                    name,
                    front_pattern,
                    back_pattern,
                };
                Http::post(format!("{API_URL}/note-types/{note_type_id}/templates"))
                    .header("authorization", format!("Bearer {token}"))
                    .body_json(&body)
                    .expect("serialize create template")
                    .expect_json()
                    .build()
                    .then_send(Event::NoteTypeTemplateChanged)
            }

            Event::NoteTypeTemplateUpdate {
                note_type_id,
                template_id,
                name,
                front_pattern,
                back_pattern,
            } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.note_types_error = None;
                let body = UpdateTemplate {
                    name,
                    front_pattern,
                    back_pattern,
                };
                Http::patch(format!(
                    "{API_URL}/note-types/{note_type_id}/templates/{template_id}"
                ))
                .header("authorization", format!("Bearer {token}"))
                .body_json(&body)
                .expect("serialize update template")
                .expect_json()
                .build()
                .then_send(Event::NoteTypeTemplateChanged)
            }

            Event::NoteTypeTemplateDelete {
                note_type_id,
                template_id,
            } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.note_types_error = None;
                Http::delete(format!(
                    "{API_URL}/note-types/{note_type_id}/templates/{template_id}"
                ))
                .header("authorization", format!("Bearer {token}"))
                .expect_json()
                .build()
                .then_send(Event::NoteTypeTemplateChanged)
            }

            Event::NoteTypeTemplatesReorder {
                note_type_id,
                template_ids,
            } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.note_types_error = None;
                let body = ReorderTemplates { template_ids };
                Http::patch(format!("{API_URL}/note-types/{note_type_id}/templates/order"))
                    .header("authorization", format!("Bearer {token}"))
                    .body_json(&body)
                    .expect("serialize reorder templates")
                    .expect_json()
                    .build()
                    .then_send(Event::NoteTypeTemplateChanged)
            }

            Event::NoteTypeTemplateChanged(Ok(mut response)) => {
                model.selected_note_type =
                    Some(response.take_body().expect("note type has a body"));
                model.note_types_error = None;
                refresh_note_types_and_detail(model)
            }

            Event::NoteTypeTemplateChanged(Err(e)) => {
                model.note_types_error = Some(e.to_string());
                render::render()
            }

            Event::ClassesRequested => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.class_error = None;
                Http::get(format!("{API_URL}/classes"))
                    .header("authorization", format!("Bearer {token}"))
                    .expect_json()
                    .build()
                    .then_send(Event::ClassesResult)
            }

            Event::ClassesResult(Ok(mut response)) => {
                model.classes = response.take_body().expect("classes response has a body");
                model.class_error = None;
                render::render()
            }

            Event::ClassesResult(Err(e)) => {
                model.class_error = Some(e.to_string());
                render::render()
            }

            Event::ClassRosterRequested { class_id } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.class_error = None;
                Http::get(format!("{API_URL}/classes/{class_id}/roster"))
                    .header("authorization", format!("Bearer {token}"))
                    .expect_json()
                    .build()
                    .then_send(Event::ClassRosterResult)
            }

            Event::ClassRosterResult(Ok(mut response)) => {
                model.selected_class =
                    Some(response.take_body().expect("roster response has a body"));
                model.class_error = None;
                render::render()
            }

            Event::ClassRosterResult(Err(e)) => {
                model.class_error = Some(e.to_string());
                render::render()
            }

            Event::ClassCreate { name, description } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.class_error = None;
                let body = CreateClass { name, description };
                Http::post(format!("{API_URL}/classes"))
                    .header("authorization", format!("Bearer {token}"))
                    .body_json(&body)
                    .expect("serialize create class")
                    .expect_json()
                    .build()
                    .then_send(Event::ClassCreated)
            }

            Event::ClassCreated(Ok(_)) => {
                model.class_error = None;
                refresh_classes()
            }

            Event::ClassCreated(Err(e)) => {
                model.class_error = Some(e.to_string());
                render::render()
            }

            Event::ClassRename { class_id, name } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.class_error = None;
                let body = RenameClass { name };
                Http::patch(format!("{API_URL}/classes/{class_id}/rename"))
                    .header("authorization", format!("Bearer {token}"))
                    .body_json(&body)
                    .expect("serialize rename class")
                    .expect_json()
                    .build()
                    .then_send(Event::ClassRenamed)
            }

            Event::ClassRenamed(Ok(_)) => {
                model.class_error = None;
                refresh_classes()
            }

            Event::ClassRenamed(Err(e)) => {
                model.class_error = Some(e.to_string());
                render::render()
            }

            Event::ClassArchive { class_id } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.class_error = None;
                Http::post(format!("{API_URL}/classes/{class_id}/archive"))
                    .header("authorization", format!("Bearer {token}"))
                    .expect_json()
                    .build()
                    .then_send(Event::ClassArchived)
            }

            Event::ClassArchived(Ok(_)) => {
                model.class_error = None;
                refresh_classes()
            }

            Event::ClassArchived(Err(e)) => {
                model.class_error = Some(e.to_string());
                render::render()
            }

            Event::ClassDelete { class_id } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.class_error = None;
                Http::delete(format!("{API_URL}/classes/{class_id}"))
                    .header("authorization", format!("Bearer {token}"))
                    .expect_json()
                    .build()
                    .then_send(Event::ClassDeleted)
            }

            Event::ClassDeleted(Ok(_)) => {
                model.class_error = None;
                model.selected_class = None;
                render::render().and(Command::event(Event::ClassesRequested))
            }

            Event::ClassDeleted(Err(e)) => {
                model.class_error = Some(e.to_string());
                render::render()
            }

            Event::ClassAddMember { class_id, user_id } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.class_error = None;
                let body = AddMember { user_id };
                Http::post(format!("{API_URL}/classes/{class_id}/members"))
                    .header("authorization", format!("Bearer {token}"))
                    .body_json(&body)
                    .expect("serialize add member")
                    .expect_json()
                    .build()
                    .then_send(Event::ClassMemberAdded)
            }

            Event::ClassMemberAdded(Ok(_)) => {
                model.class_error = None;
                refresh_class_roster(model)
            }

            Event::ClassMemberAdded(Err(e)) => {
                model.class_error = Some(e.to_string());
                render::render()
            }

            Event::ClassRemoveMember { class_id, user_id } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.class_error = None;
                Http::delete(format!("{API_URL}/classes/{class_id}/members/{user_id}"))
                    .header("authorization", format!("Bearer {token}"))
                    .expect_json()
                    .build()
                    .then_send(Event::ClassMemberRemoved)
            }

            Event::ClassMemberRemoved(Ok(_)) => {
                model.class_error = None;
                refresh_class_roster(model)
            }

            Event::ClassMemberRemoved(Err(e)) => {
                model.class_error = Some(e.to_string());
                render::render()
            }

            Event::DashboardRequested => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.analytics_error = None;
                Http::get(format!("{API_URL}/dashboard"))
                    .header("authorization", format!("Bearer {token}"))
                    .expect_json()
                    .build()
                    .then_send(Event::DashboardResult)
            }

            Event::DashboardResult(Ok(mut response)) => {
                model.dashboard = Some(response.take_body().expect("dashboard has a body"));
                model.analytics_error = None;
                render::render()
            }

            Event::DashboardResult(Err(e)) => {
                model.analytics_error = Some(e.to_string());
                render::render()
            }

            Event::MyStatsRequested => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.analytics_error = None;
                Http::get(format!("{API_URL}/analytics/me"))
                    .header("authorization", format!("Bearer {token}"))
                    .expect_json()
                    .build()
                    .then_send(Event::MyStatsResult)
            }

            Event::MyStatsResult(Ok(mut response)) => {
                model.my_stats = Some(response.take_body().expect("stats has a body"));
                model.analytics_error = None;
                render::render()
            }

            Event::MyStatsResult(Err(e)) => {
                model.analytics_error = Some(e.to_string());
                render::render()
            }

            Event::MyDailyRequested => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.analytics_error = None;
                Http::get(format!("{API_URL}/analytics/me/daily"))
                    .header("authorization", format!("Bearer {token}"))
                    .expect_json()
                    .build()
                    .then_send(Event::MyDailyResult)
            }

            Event::MyDailyResult(Ok(mut response)) => {
                model.my_daily = response.take_body().expect("daily has a body");
                model.analytics_error = None;
                render::render()
            }

            Event::MyDailyResult(Err(e)) => {
                model.analytics_error = Some(e.to_string());
                render::render()
            }

            Event::ClassAnalyticsRequested { class_id } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.analytics_error = None;
                Http::get(format!("{API_URL}/analytics/classes/{class_id}"))
                    .header("authorization", format!("Bearer {token}"))
                    .expect_json()
                    .build()
                    .then_send(Event::ClassAnalyticsResult)
            }

            Event::ClassAnalyticsResult(Ok(mut response)) => {
                model.class_analytics =
                    Some(response.take_body().expect("class analytics has a body"));
                model.analytics_error = None;
                render::render()
            }

            Event::ClassAnalyticsResult(Err(e)) => {
                model.analytics_error = Some(e.to_string());
                render::render()
            }

            Event::StudentDetailRequested {
                class_id,
                student_id,
            } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.analytics_error = None;
                Http::get(format!(
                    "{API_URL}/analytics/classes/{class_id}/students/{student_id}"
                ))
                .header("authorization", format!("Bearer {token}"))
                .expect_json()
                .build()
                .then_send(Event::StudentDetailResult)
            }

            Event::StudentDetailResult(Ok(mut response)) => {
                model.student_detail =
                    Some(response.take_body().expect("student detail has a body"));
                model.analytics_error = None;
                render::render()
            }

            Event::StudentDetailResult(Err(e)) => {
                model.analytics_error = Some(e.to_string());
                render::render()
            }

            Event::StatsRequested { period, filter } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.stats_error = None;
                let mut url = format!("{API_URL}/stats?period={}", period.as_str());
                if let Some(deck_id) = filter.deck_id {
                    url.push_str(&format!("&deck_id={deck_id}"));
                }
                if let Some(nt) = filter.note_type_id {
                    url.push_str(&format!("&note_type_id={nt}"));
                }
                if let Some(tag) = &filter.tag {
                    if !tag.is_empty() {
                        url.push_str(&format!("&tag={}", urlencoding(tag)));
                    }
                }
                Http::get(url)
                    .header("authorization", format!("Bearer {token}"))
                    .expect_json()
                    .build()
                    .then_send(Event::StatsResult)
            }

            Event::StatsResult(Ok(mut response)) => {
                model.stats = Some(response.take_body().expect("stats has a body"));
                model.stats_error = None;
                render::render()
            }

            Event::StatsResult(Err(e)) => {
                model.stats_error = Some(e.to_string());
                render::render()
            }

            Event::StatsBundleRequested { filter } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.stats_error = None;
                let mut url = format!("{API_URL}/stats/bundle");
                let mut sep = '?';
                if let Some(deck_id) = filter.deck_id {
                    url.push_str(&format!("{sep}deck_id={deck_id}"));
                    sep = '&';
                }
                if let Some(nt) = filter.note_type_id {
                    url.push_str(&format!("{sep}note_type_id={nt}"));
                    sep = '&';
                }
                if let Some(tag) = &filter.tag {
                    if !tag.is_empty() {
                        url.push_str(&format!("{sep}tag={}", urlencoding(tag)));
                    }
                }
                Http::get(url)
                    .header("authorization", format!("Bearer {token}"))
                    .expect_json()
                    .build()
                    .then_send(Event::StatsBundleResult)
            }

            Event::StatsBundleResult(Ok(mut response)) => {
                model.stats_bundle =
                    Some(response.take_body().expect("stats bundle has a body"));
                model.stats_error = None;
                render::render()
            }

            Event::StatsBundleResult(Err(e)) => {
                model.stats_error = Some(e.to_string());
                render::render()
            }

            Event::AnswerButtonsRequested { period, filter } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.stats_extra_error = None;
                let mut url = format!(
                    "{API_URL}/stats/answer-buttons?period={}",
                    period.as_str()
                );
                if let Some(deck_id) = filter.deck_id {
                    url.push_str(&format!("&deck_id={deck_id}"));
                }
                if let Some(nt) = filter.note_type_id {
                    url.push_str(&format!("&note_type_id={nt}"));
                }
                if let Some(tag) = &filter.tag {
                    if !tag.is_empty() {
                        url.push_str(&format!("&tag={}", urlencoding(tag)));
                    }
                }
                Http::get(url)
                    .header("authorization", format!("Bearer {token}"))
                    .expect_json()
                    .build()
                    .then_send(Event::AnswerButtonsResult)
            }

            Event::AnswerButtonsResult(Ok(mut response)) => {
                model.answer_buttons_stats =
                    Some(response.take_body().expect("answer buttons has a body"));
                model.stats_extra_error = None;
                render::render()
            }

            Event::AnswerButtonsResult(Err(e)) => {
                model.stats_extra_error = Some(e.to_string());
                render::render()
            }

            Event::ReviewCountsRequested { period } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.stats_extra_error = None;
                Http::get(format!(
                    "{API_URL}/stats/review-counts?period={}",
                    period.as_str()
                ))
                .header("authorization", format!("Bearer {token}"))
                .expect_json()
                .build()
                .then_send(Event::ReviewCountsResult)
            }

            Event::ReviewCountsResult(Ok(mut response)) => {
                model.review_counts =
                    Some(response.take_body().expect("review counts has a body"));
                model.stats_extra_error = None;
                render::render()
            }

            Event::ReviewCountsResult(Err(e)) => {
                model.stats_extra_error = Some(e.to_string());
                render::render()
            }

            Event::HoursRequested { period } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.stats_extra_error = None;
                Http::get(format!(
                    "{API_URL}/stats/hours?period={}",
                    period.as_str()
                ))
                .header("authorization", format!("Bearer {token}"))
                .expect_json()
                .build()
                .then_send(Event::HoursResult)
            }

            Event::HoursResult(Ok(mut response)) => {
                model.hours_stats = Some(response.take_body().expect("hours stats has a body"));
                model.stats_extra_error = None;
                render::render()
            }

            Event::HoursResult(Err(e)) => {
                model.stats_extra_error = Some(e.to_string());
                render::render()
            }

            Event::IntervalsRequested => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.interval_stats_error = None;
                Http::get(format!("{API_URL}/stats/intervals"))
                    .header("authorization", format!("Bearer {token}"))
                    .expect_json()
                    .build()
                    .then_send(Event::IntervalsResult)
            }

            Event::IntervalsResult(Ok(mut response)) => {
                model.interval_stats =
                    Some(response.take_body().expect("interval stats has a body"));
                model.interval_stats_error = None;
                render::render()
            }

            Event::IntervalsResult(Err(e)) => {
                model.interval_stats_error = Some(e.to_string());
                render::render()
            }

            Event::RetentionRequested => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.stats_extra_error = None;
                Http::get(format!("{API_URL}/stats/retention"))
                    .header("authorization", format!("Bearer {token}"))
                    .expect_json()
                    .build()
                    .then_send(Event::RetentionResult)
            }

            Event::RetentionResult(Ok(mut response)) => {
                model.retention_stats =
                    Some(response.take_body().expect("retention has a body"));
                model.stats_extra_error = None;
                render::render()
            }

            Event::RetentionResult(Err(e)) => {
                model.stats_extra_error = Some(e.to_string());
                render::render()
            }

            Event::RetentionTableRequested => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.stats_extra_error = None;
                Http::get(format!("{API_URL}/stats/retention-table"))
                    .header("authorization", format!("Bearer {token}"))
                    .expect_json()
                    .build()
                    .then_send(Event::RetentionTableResult)
            }

            Event::RetentionTableResult(Ok(mut response)) => {
                model.retention_table =
                    Some(response.take_body().expect("retention table has a body"));
                model.stats_extra_error = None;
                render::render()
            }

            Event::RetentionTableResult(Err(e)) => {
                model.stats_extra_error = Some(e.to_string());
                render::render()
            }

            Event::FutureDueRequested => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.stats_extra_error = None;
                Http::get(format!("{API_URL}/stats/future-due"))
                    .header("authorization", format!("Bearer {token}"))
                    .expect_json()
                    .build()
                    .then_send(Event::FutureDueResult)
            }

            Event::FutureDueResult(Ok(mut response)) => {
                model.future_due_stats =
                    Some(response.take_body().expect("future due has a body"));
                model.stats_extra_error = None;
                render::render()
            }

            Event::FutureDueResult(Err(e)) => {
                model.stats_extra_error = Some(e.to_string());
                render::render()
            }

            Event::AddedRequested => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.stats_extra_error = None;
                Http::get(format!("{API_URL}/stats/added"))
                    .header("authorization", format!("Bearer {token}"))
                    .expect_json()
                    .build()
                    .then_send(Event::AddedResult)
            }

            Event::AddedResult(Ok(mut response)) => {
                model.added_stats = Some(response.take_body().expect("added has a body"));
                model.stats_extra_error = None;
                render::render()
            }

            Event::AddedResult(Err(e)) => {
                model.stats_extra_error = Some(e.to_string());
                render::render()
            }

            Event::RetrievabilityRequested => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.stats_extra_error = None;
                Http::get(format!("{API_URL}/stats/retrievability"))
                    .header("authorization", format!("Bearer {token}"))
                    .expect_json()
                    .build()
                    .then_send(Event::RetrievabilityResult)
            }

            Event::RetrievabilityResult(Ok(mut response)) => {
                model.retrievability_stats =
                    Some(response.take_body().expect("retrievability has a body"));
                model.stats_extra_error = None;
                render::render()
            }

            Event::RetrievabilityResult(Err(e)) => {
                model.stats_extra_error = Some(e.to_string());
                render::render()
            }

            Event::ActivityRequested => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.stats_extra_error = None;
                Http::get(format!("{API_URL}/stats/activity"))
                    .header("authorization", format!("Bearer {token}"))
                    .expect_json()
                    .build()
                    .then_send(Event::ActivityResult)
            }

            Event::ActivityResult(Ok(mut response)) => {
                model.activity = Some(response.take_body().expect("activity has a body"));
                model.stats_extra_error = None;
                render::render()
            }

            Event::ActivityResult(Err(e)) => {
                model.stats_extra_error = Some(e.to_string());
                render::render()
            }

            Event::ExportRequested { period } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.stats_extra_error = None;
                Http::get(format!(
                    "{API_URL}/stats/export?period={}",
                    period.as_str()
                ))
                .header("authorization", format!("Bearer {token}"))
                .expect_json()
                .build()
                .then_send(Event::ExportResult)
            }

            Event::ExportResult(Ok(mut response)) => {
                model.export_data = Some(response.take_body().expect("export has a body"));
                model.stats_extra_error = None;
                render::render()
            }

            Event::ExportResult(Err(e)) => {
                model.stats_extra_error = Some(e.to_string());
                render::render()
            }

            Event::CardDifficultyRequested { deck_id } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.stats_extra_error = None;
                Http::get(format!("{API_URL}/analytics/cards?deck_id={deck_id}"))
                    .header("authorization", format!("Bearer {token}"))
                    .expect_json()
                    .build()
                    .then_send(Event::CardDifficultyResult)
            }

            Event::CardDifficultyResult(Ok(mut response)) => {
                model.card_difficulty =
                    Some(response.take_body().expect("card difficulty has a body"));
                model.stats_extra_error = None;
                render::render()
            }

            Event::CardDifficultyResult(Err(e)) => {
                model.stats_extra_error = Some(e.to_string());
                render::render()
            }

            Event::PreferencesRequested => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.preferences_error = None;
                Http::get(format!("{API_URL}/preferences"))
                    .header("authorization", format!("Bearer {token}"))
                    .expect_json()
                    .build()
                    .then_send(Event::PreferencesResult)
            }

            Event::PreferencesResult(Ok(mut response)) => {
                model.preferences = Some(response.take_body().expect("preferences has a body"));
                model.preferences_error = None;
                render::render()
            }

            Event::PreferencesResult(Err(e)) => {
                model.preferences_error = Some(e.to_string());
                render::render()
            }

            Event::PreferencesSave {
                learn_ahead_minutes,
                day_start_hour,
                timezone,
                timebox_time_limit,
            } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.preferences_error = None;
                let body = UpdatePreferences {
                    learn_ahead_minutes,
                    day_start_hour,
                    timezone,
                    timebox_time_limit,
                };
                Http::patch(format!("{API_URL}/preferences"))
                    .header("authorization", format!("Bearer {token}"))
                    .body_json(&body)
                    .expect("serialize preferences")
                    .expect_json()
                    .build()
                    .then_send(Event::PreferencesSaved)
            }

            Event::PreferencesSaved(Ok(mut response)) => {
                // Echo the saved state back so the form reflects the server truth.
                model.preferences = Some(response.take_body().expect("preferences has a body"));
                model.preferences_error = None;
                render::render()
            }

            Event::PreferencesSaved(Err(e)) => {
                model.preferences_error = Some(e.to_string());
                render::render()
            }

            Event::NotesRequested { filter } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                // Reset to page 1 when the non-page filter changes (core-owned).
                let filter = match model.notes_filter.as_ref() {
                    Some(prev) if prev.same_filter(&filter) => filter,
                    _ => NoteBrowserFilter { page: 1, ..filter },
                };
                model.notes_filter = Some(filter.clone());
                model.notes_error = None;
                let query = filter.to_wire_query();
                Http::get(format!("{API_URL}/notes"))
                    .header("authorization", format!("Bearer {token}"))
                    .query(&query)
                    .expect("serialize notes query")
                    .expect_json()
                    .build()
                    .then_send(Event::NotesResult)
            }

            Event::NotesResult(Ok(mut response)) => {
                let page = response.take_body().expect("notes response has a body");
                model.notes = page.notes;
                model.notes_page = page.page;
                model.notes_per_page = page.per_page;
                model.notes_total = page.total;
                model.notes_error = None;
                resync_notes_selected(model);
                render::render()
            }

            Event::NotesResult(Err(e)) => {
                model.notes_error = Some(e.to_string());
                render::render()
            }

            Event::NoteCreate {
                note_type_id,
                deck_id,
                fields,
                tags,
            } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.notes_error = None;
                let body = CreateNote {
                    note_type_id,
                    deck_id,
                    fields: fields_to_map(fields),
                    tags,
                };
                Http::post(format!("{API_URL}/notes"))
                    .header("authorization", format!("Bearer {token}"))
                    .body_json(&body)
                    .expect("serialize create note")
                    .expect_json()
                    .build()
                    .then_send(Event::NoteCreated)
            }

            Event::NoteCreated(Ok(_)) => {
                model.notes_error = None;
                refresh_notes(model).and(refresh_browser(model))
            }

            Event::NoteCreated(Err(e)) => {
                model.notes_error = Some(e.to_string());
                render::render()
            }

            Event::NoteSave {
                note_id,
                note_type_id,
                fields,
            } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.notes_error = None;
                let body = UpdateNote {
                    note_type_id,
                    fields: fields.map(fields_to_map),
                };
                Http::patch(format!("{API_URL}/notes/{note_id}"))
                    .header("authorization", format!("Bearer {token}"))
                    .body_json(&body)
                    .expect("serialize update note")
                    .expect_json()
                    .build()
                    .then_send(Event::NoteSaved)
            }

            Event::NoteSaved(Ok(_)) => {
                model.notes_error = None;
                // NoteSave may change the note's tags, which can introduce a new
                // tag name → refresh the distinct tag namespace too.
                refresh_notes(model).and(refresh_browser(model)).and(refresh_tags())
            }

            Event::NoteSaved(Err(e)) => {
                model.notes_error = Some(e.to_string());
                render::render()
            }

            Event::NoteDelete { note_id } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.notes_error = None;
                model.pending_note_delete = Some(note_id);
                Http::delete(format!("{API_URL}/notes/{note_id}"))
                    .header("authorization", format!("Bearer {token}"))
                    .expect_json()
                    .build()
                    .then_send(Event::NoteDeleted)
            }

            Event::NoteDeleted(Ok(_)) => {
                model.notes_error = None;
                // If the deleted note was the one being studied, the current card
                // is gone — advance/close the study loop rather than leave it
                // dangling. Re-fetch the study endpoint (which clears the card if
                // nothing is now due).
                let deleted_note = model.pending_note_delete.take();
                let studying_deleted = deleted_note
                    .zip(model.current_card.as_ref().map(|c| c.note_id))
                    .map(|(d, cur)| d == cur)
                    .unwrap_or(false);
                if studying_deleted {
                    model.current_card = None;
                    model.study_note = None;
                    render::render()
                        .and(Command::event(Event::StartStudy))
                        .and(refresh_notes(model))
                        .and(refresh_browser(model))
                } else {
                    refresh_notes(model).and(refresh_browser(model))
                }
            }

            Event::NoteDeleted(Err(e)) => {
                model.notes_error = Some(e.to_string());
                render::render()
            }

            Event::NoteAddTags { note_id, tags } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.notes_error = None;
                let body = AddTags { tags };
                Http::post(format!("{API_URL}/notes/{note_id}/tags"))
                    .header("authorization", format!("Bearer {token}"))
                    .body_json(&body)
                    .expect("serialize add tags")
                    .expect_json()
                    .build()
                    .then_send(Event::NoteTagsChanged)
            }

            Event::NoteRemoveTags { note_id, tags } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.notes_error = None;
                let body = RemoveTags { tags };
                Http::delete(format!("{API_URL}/notes/{note_id}/tags"))
                    .header("authorization", format!("Bearer {token}"))
                    .body_json(&body)
                    .expect("serialize remove tags")
                    .expect_json()
                    .build()
                    .then_send(Event::NoteTagsChanged)
            }

            // Tag changes are note-level and re-sync both browser lists (card +
            // note), because the shared note-details panel may be in either mode;
            // each refresh re-runs the existing resync_* selection hooks.
            Event::NoteTagsChanged(Ok(_)) => {
                model.notes_error = None;
                refresh_notes(model).and(refresh_browser(model)).and(refresh_tags())
            }

            Event::NoteTagsChanged(Err(e)) => {
                model.notes_error = Some(e.to_string());
                render::render()
            }

            Event::NoteDetailRequested { note_id } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.notes_error = None;
                Http::get(format!("{API_URL}/notes/{note_id}"))
                    .header("authorization", format!("Bearer {token}"))
                    .expect_json()
                    .build()
                    .then_send(Event::NoteDetailResult)
            }

            Event::NoteDetailResult(Ok(mut response)) => {
                model.study_note = Some(response.take_body().expect("note detail has a body"));
                model.notes_error = None;
                render::render()
            }

            Event::NoteDetailResult(Err(e)) => {
                model.notes_error = Some(e.to_string());
                render::render()
            }

            Event::StartStudy => {
                // Requires a selected deck (and a token); otherwise a no-op.
                let Some(deck) = &model.selected_deck else {
                    return render::render();
                };
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.busy = true;
                model.study_error = None;
                Http::get(format!("{API_URL}/decks/{}/study", deck.id))
                    .header("authorization", format!("Bearer {token}"))
                    .expect_json()
                    .build()
                    .then_send(Event::StudyStarted)
            }

            Event::Answer { rating } => {
                // Only answered while a card is shown, and only a valid 1..=4
                // rating does anything; otherwise ignore (no request emitted).
                let Some(card) = &model.current_card else {
                    return render::render();
                };
                let Some(deck) = &model.selected_deck else {
                    return render::render();
                };
                if !(1..=4).contains(&rating) {
                    return render::render();
                }
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                let body = StudyAdvanceBody {
                    card_id: card.card_id,
                    rating,
                    response_time_ms: None,
                };
                Http::post(format!("{API_URL}/decks/{}/study", deck.id))
                    .header("authorization", format!("Bearer {token}"))
                    .body_json(&body)
                    .expect("serialize study advance body")
                    .expect_json()
                    .build()
                    .then_send(Event::StudyAdvanced)
            }

            Event::StudyStarted(Ok(mut response)) => {
                let advance = response.take_body().expect("study response has a body");
                model.current_card = advance.next_card;
                model.counts = advance.counts;
                // The shown card changed: drop any previously loaded frame.
                model.study_frame = None;
                model.study_frame_error = None;
                model.pending_frame = None;
                // Re-fetch authoritative per-deck counts (`GET /decks/counts`) so
                // the *child* decks that contributed cards to this parent-deck
                // session also update, not just the selected parent deck. The
                // `StudyAdvance.counts` aggregate can't tell us which subdeck a
                // card came from.
                model.busy = false;
                model.study_error = None;
                render::render().and(refresh_deck_counts())
            }

            Event::StudyStarted(Err(e)) => {
                model.busy = false;
                model.study_error = Some(e.to_string());
                render::render()
            }

            Event::StudyAdvanced(Ok(mut response)) => {
                let advance = response.take_body().expect("study response has a body");
                model.current_card = advance.next_card;
                model.counts = advance.counts;
                // The shown card changed: drop any previously loaded frame.
                model.study_frame = None;
                model.study_frame_error = None;
                model.pending_frame = None;
                // Same re-fetch as `StudyStarted` (see there): keep all deck
                // badges authoritative, including child subdecks.
                model.busy = false;
                model.study_error = None;
                render::render().and(refresh_deck_counts())
            }

            Event::StudyAdvanced(Err(e)) => {
                model.busy = false;
                model.study_error = Some(e.to_string());
                render::render()
            }

            Event::StudyFrameRequested {
                card_id,
                side,
                night,
                card_dark_style,
            } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.study_frame_error = None;
                // Constrain to the two known sides (no query injection).
                let side = if side == "back" { "back" } else { "front" };
                // Constrain to the known dark styles; unknown/empty → Anki.
                let card_dark_style = match card_dark_style.as_str() {
                    "anjuman" => "anjuman",
                    "ankidroid" => "ankidroid",
                    "ankidroid-dark" => "ankidroid-dark",
                    _ => "anki",
                };
                model.pending_frame = Some((
                    card_id,
                    side.to_string(),
                    night,
                    card_dark_style.to_string(),
                ));
                Http::get(format!(
                    "{API_URL}/cards/{card_id}/frame?side={side}&night={night}&card_dark_style={card_dark_style}"
                ))
                .header("authorization", format!("Bearer {token}"))
                .expect_json()
                .build()
                .then_send(Event::StudyFrameDone)
            }

            Event::StudyFrameDone(Ok(mut response)) => {
                let frame = response.take_body().expect("frame has a body");
                // Drop a late response for a since-superseded request (fast
                // reveal / theme / card-style toggle): only accept the current key.
                let current = model
                    .pending_frame
                    .as_ref()
                    .map(|(c, s, n, st)| {
                        *c == frame.card_id
                            && s == &frame.side
                            && *n == frame.night
                            && st == &frame.card_dark_style
                    })
                    .unwrap_or(false);
                if current {
                    model.study_frame = Some(frame);
                    model.study_frame_error = None;
                }
                render::render()
            }

            Event::StudyFrameDone(Err(e)) => {
                if model.pending_frame.is_some() {
                    model.study_frame_error = Some(e.to_string());
                }
                render::render()
            }

            Event::BuryCard => {
                let Some(card) = &model.current_card else {
                    return render::render();
                };
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                let card_id = card.card_id;
                model.card_action_error = None;
                Http::post(format!("{API_URL}/cards/{card_id}/bury"))
                    .header("authorization", format!("Bearer {token}"))
                    .expect_json()
                    .build()
                    .then_send(Event::CardActionDone)
            }

            Event::BuryNote => {
                let Some(card) = &model.current_card else {
                    return render::render();
                };
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                let note_id = card.note_id;
                model.card_action_error = None;
                Http::post(format!("{API_URL}/notes/{note_id}/bury"))
                    .header("authorization", format!("Bearer {token}"))
                    .expect_json()
                    .build()
                    .then_send(Event::NoteActionDone)
            }

            Event::SuspendCard => {
                let Some(card) = &model.current_card else {
                    return render::render();
                };
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                let card_id = card.card_id;
                model.card_action_error = None;
                Http::post(format!("{API_URL}/cards/{card_id}/suspend"))
                    .header("authorization", format!("Bearer {token}"))
                    .expect_json()
                    .build()
                    .then_send(Event::CardActionDone)
            }

            Event::UnsuspendCard => {
                let Some(card) = &model.current_card else {
                    return render::render();
                };
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                let card_id = card.card_id;
                model.card_action_error = None;
                Http::post(format!("{API_URL}/cards/{card_id}/unsuspend"))
                    .header("authorization", format!("Bearer {token}"))
                    .expect_json()
                    .build()
                    .then_send(Event::CardActionDone)
            }

            Event::UnburyCard => {
                let Some(card) = &model.current_card else {
                    return render::render();
                };
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                let card_id = card.card_id;
                model.card_action_error = None;
                Http::post(format!("{API_URL}/cards/{card_id}/unbury"))
                    .header("authorization", format!("Bearer {token}"))
                    .expect_json()
                    .build()
                    .then_send(Event::CardActionDone)
            }

            Event::SuspendNote => {
                let Some(card) = &model.current_card else {
                    return render::render();
                };
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                let note_id = card.note_id;
                model.card_action_error = None;
                Http::post(format!("{API_URL}/notes/{note_id}/suspend"))
                    .header("authorization", format!("Bearer {token}"))
                    .expect_json()
                    .build()
                    .then_send(Event::NoteActionDone)
            }

            Event::RescheduleCard { days } => {
                let Some(card) = &model.current_card else {
                    return render::render();
                };
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                let card_id = card.card_id;
                model.card_action_error = None;
                let body = RescheduleBody {
                    due_at: None,
                    days: Some(days),
                };
                Http::patch(format!("{API_URL}/cards/{card_id}/reschedule"))
                    .header("authorization", format!("Bearer {token}"))
                    .body_json(&body)
                    .expect("serialize reschedule body")
                    .expect_json()
                    .build()
                    .then_send(Event::RescheduleDone)
            }

            Event::FlagCard { flag } => {
                let Some(card) = &model.current_card else {
                    return render::render();
                };
                if !(0..=7).contains(&flag) {
                    return render::render();
                }
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                let card_id = card.card_id;
                model.card_action_error = None;
                let body = SetFlag { flag };
                Http::patch(format!("{API_URL}/cards/{card_id}/flag"))
                    .header("authorization", format!("Bearer {token}"))
                    .body_json(&body)
                    .expect("serialize set flag")
                    .expect_json()
                    .build()
                    .then_send(Event::FlagDone)
            }

            Event::ResetCard => {
                let Some(card) = &model.current_card else {
                    return render::render();
                };
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                let card_id = card.card_id;
                model.card_action_error = None;
                Http::post(format!("{API_URL}/cards/{card_id}/reset"))
                    .header("authorization", format!("Bearer {token}"))
                    .expect_json()
                    .build()
                    .then_send(Event::ResetCardDone)
            }

            // After a card-level bury/suspend/reschedule, the affected card is no
            // longer due (bury/suspend) or has moved (reschedule) — advance by
            // re-fetching the next due card from the study endpoint.
            Event::CardActionDone(Ok(_)) => {
                model.card_action_error = None;
                render::render().and(Command::event(Event::StartStudy))
            }

            Event::CardActionDone(Err(e)) => {
                model.card_action_error = Some(e.to_string());
                render::render()
            }

            Event::NoteActionDone(Ok(_)) => {
                model.card_action_error = None;
                render::render().and(Command::event(Event::StartStudy))
            }

            Event::NoteActionDone(Err(e)) => {
                model.card_action_error = Some(e.to_string());
                render::render()
            }

            Event::RescheduleDone(Ok(_)) => {
                model.card_action_error = None;
                render::render().and(Command::event(Event::StartStudy))
            }

            Event::RescheduleDone(Err(e)) => {
                model.card_action_error = Some(e.to_string());
                render::render()
            }

            // Reset moves the card back to "new", so it is no longer the due card
            // (the reset card now sits at the end of the new-card queue). Re-fetch
            // the study loop to advance.
            Event::ResetCardDone(Ok(_)) => {
                model.card_action_error = None;
                render::render().and(Command::event(Event::StartStudy))
            }

            Event::ResetCardDone(Err(e)) => {
                model.card_action_error = Some(e.to_string());
                render::render()
            }

            Event::FlagDone(Ok(mut response)) => {
                let flag = response.take_body().expect("flag response has a body");
                // Update the shown card's flag in place (flag does not remove the
                // card from the queue, so no re-fetch).
                if let Some(card) = &mut model.current_card {
                    if card.card_id == flag.card_id {
                        card.flag = flag.flag;
                    }
                }
                model.card_action_error = None;
                render::render()
            }

            Event::FlagDone(Err(e)) => {
                model.card_action_error = Some(e.to_string());
                render::render()
            }

            Event::CardsRequested { filter } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                // The core owns "filter change → page 1": if the non-page filter
                // fields differ from the last fetch, reset to page 1 regardless of
                // what the shell sent. Only pure pagination keeps the requested
                // page. (Mirrors the shell's prior convention, now enforced here.)
                let filter = match model.browser_filter.as_ref() {
                    Some(prev) if prev.same_filter(&filter) => filter,
                    _ => CardBrowserFilter { page: 1, ..filter },
                };
                model.browser_filter = Some(filter.clone());
                model.browser_error = None;
                let query = filter.to_wire_query();
                Http::get(format!("{API_URL}/cards"))
                    .header("authorization", format!("Bearer {token}"))
                    .query(&query)
                    .expect("serialize card browser query")
                    .expect_json()
                    .build()
                    .then_send(Event::CardsResult)
            }

            Event::CardsResult(Ok(mut response)) => {
                let page = response.take_body().expect("cards response has a body");
                model.browser_cards = page.cards;
                model.browser_page = page.page;
                model.browser_per_page = page.per_page;
                model.browser_total = page.total;
                model.browser_error = None;
                resync_browser_selected(model);
                render::render()
            }

            Event::CardsResult(Err(e)) => {
                model.browser_error = Some(e.to_string());
                render::render()
            }

            Event::BrowserSelectCard { card_id } => {
                model.browser_selected =
                    model.browser_cards.iter().find(|c| c.card_id == card_id).cloned();
                render::render()
            }

            Event::NoteBrowserSelectNote { note_id } => {
                model.notes_selected = model.notes.iter().find(|n| n.id == note_id).cloned();
                render::render()
            }

            Event::BrowserSuspendCard { card_id } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.browser_error = None;
                Http::post(format!("{API_URL}/cards/{card_id}/suspend"))
                    .header("authorization", format!("Bearer {token}"))
                    .expect_json()
                    .build()
                    .then_send(Event::BrowserCardActionDone)
            }

            Event::BrowserBuryCard { card_id } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.browser_error = None;
                Http::post(format!("{API_URL}/cards/{card_id}/bury"))
                    .header("authorization", format!("Bearer {token}"))
                    .expect_json()
                    .build()
                    .then_send(Event::BrowserCardActionDone)
            }

            Event::BrowserUnsuspendCard { card_id } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.browser_error = None;
                Http::post(format!("{API_URL}/cards/{card_id}/unsuspend"))
                    .header("authorization", format!("Bearer {token}"))
                    .expect_json()
                    .build()
                    .then_send(Event::BrowserCardActionDone)
            }

            Event::BrowserUnburyCard { card_id } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.browser_error = None;
                Http::post(format!("{API_URL}/cards/{card_id}/unbury"))
                    .header("authorization", format!("Bearer {token}"))
                    .expect_json()
                    .build()
                    .then_send(Event::BrowserCardActionDone)
            }

            Event::BrowserRescheduleCard { card_id, days } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.browser_error = None;
                let body = RescheduleBody {
                    due_at: None,
                    days: Some(days),
                };
                Http::patch(format!("{API_URL}/cards/{card_id}/reschedule"))
                    .header("authorization", format!("Bearer {token}"))
                    .body_json(&body)
                    .expect("serialize reschedule body")
                    .expect_json()
                    .build()
                    .then_send(Event::BrowserRescheduleDone)
            }

            Event::BrowserRepositionCard { card_id, position } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.browser_error = None;
                let body = RepositionBody { position };
                Http::patch(format!("{API_URL}/cards/{card_id}/position"))
                    .header("authorization", format!("Bearer {token}"))
                    .body_json(&body)
                    .expect("serialize reposition body")
                    .expect_json()
                    .build()
                    .then_send(Event::BrowserRepositionDone)
            }

            Event::BrowserGradeCard { card_id, rating } => {
                if !(1..=4).contains(&rating) {
                    return render::render();
                }
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.browser_error = None;
                let body = SubmitReview {
                    card_id,
                    rating,
                    response_time_ms: None,
                };
                Http::post(format!("{API_URL}/reviews"))
                    .header("authorization", format!("Bearer {token}"))
                    .body_json(&body)
                    .expect("serialize grade body")
                    .expect_json()
                    .build()
                    .then_send(Event::BrowserGradeDone)
            }

            Event::BrowserResetCard { card_id } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.browser_error = None;
                Http::post(format!("{API_URL}/cards/{card_id}/reset"))
                    .header("authorization", format!("Bearer {token}"))
                    .expect_json()
                    .build()
                    .then_send(Event::BrowserResetDone)
            }

            Event::BrowserFlagCard { card_id, flag } => {
                if !(0..=7).contains(&flag) {
                    return render::render();
                }
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.browser_error = None;
                let body = SetFlag { flag };
                Http::patch(format!("{API_URL}/cards/{card_id}/flag"))
                    .header("authorization", format!("Bearer {token}"))
                    .body_json(&body)
                    .expect("serialize set flag")
                    .expect_json()
                    .build()
                    .then_send(Event::BrowserFlagDone)
            }

            Event::BrowserMoveCard { card_id, deck_id } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.browser_error = None;
                let body = MoveCardBody { deck_id };
                Http::patch(format!("{API_URL}/cards/{card_id}/deck"))
                    .header("authorization", format!("Bearer {token}"))
                    .body_json(&body)
                    .expect("serialize move card body")
                    .expect_json()
                    .build()
                    .then_send(Event::BrowserMoveCardDone)
            }

            // Browser action completions refresh the list using the last filter
            // (unlike the study actions, which advance to the next due card).
            Event::BrowserCardActionDone(Ok(_)) => {
                model.browser_error = None;
                refresh_browser(model).and(refresh_deck_counts())
            }

            Event::BrowserCardActionDone(Err(e)) => {
                model.browser_error = Some(e.to_string());
                render::render()
            }

            Event::BrowserRescheduleDone(Ok(_)) => {
                model.browser_error = None;
                refresh_browser(model).and(refresh_deck_counts())
            }

            Event::BrowserRescheduleDone(Err(e)) => {
                model.browser_error = Some(e.to_string());
                render::render()
            }

            Event::BrowserRepositionDone(Ok(_)) => {
                model.browser_error = None;
                refresh_browser(model).and(refresh_deck_counts())
            }

            Event::BrowserRepositionDone(Err(e)) => {
                model.browser_error = Some(e.to_string());
                render::render()
            }

            Event::BrowserGradeDone(Ok(_)) => {
                model.browser_error = None;
                refresh_browser(model).and(refresh_deck_counts())
            }

            Event::BrowserGradeDone(Err(e)) => {
                model.browser_error = Some(e.to_string());
                render::render()
            }

            Event::BrowserResetDone(Ok(_)) => {
                model.browser_error = None;
                refresh_browser(model).and(refresh_deck_counts())
            }

            Event::BrowserResetDone(Err(e)) => {
                model.browser_error = Some(e.to_string());
                render::render()
            }

            Event::BrowserFlagDone(Ok(mut response)) => {
                let flag = response.take_body().expect("flag response has a body");
                if let Some(card) = model.browser_cards.iter_mut().find(|c| c.card_id == flag.card_id) {
                    card.flag = Some(flag.flag);
                }
                model.browser_error = None;
                resync_browser_selected(model);
                render::render()
            }

            Event::BrowserFlagDone(Err(e)) => {
                model.browser_error = Some(e.to_string());
                render::render()
            }

            Event::BrowserMoveCardDone(Ok(_)) => {
                // Moving a card changes its deck, so re-fetch using the last
                // filter; `refresh_browser` also re-syncs `browser_selected` so the
                // selected card's deck_id/deck_title/deck_path update. Move also
                // changes both decks' due counts, so refresh deck counts too.
                model.browser_error = None;
                refresh_browser(model).and(refresh_deck_counts())
            }

            Event::BrowserMoveCardDone(Err(e)) => {
                model.browser_error = Some(e.to_string());
                render::render()
            }

            Event::BrowserSuspendNote { note_id } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.browser_error = None;
                Http::post(format!("{API_URL}/notes/{note_id}/suspend"))
                    .header("authorization", format!("Bearer {token}"))
                    .expect_json()
                    .build()
                    .then_send(Event::BrowserNoteActionDone)
            }

            Event::BrowserUnsuspendNote { note_id } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.browser_error = None;
                Http::post(format!("{API_URL}/notes/{note_id}/unsuspend"))
                    .header("authorization", format!("Bearer {token}"))
                    .expect_json()
                    .build()
                    .then_send(Event::BrowserNoteActionDone)
            }

            Event::BrowserBuryNote { note_id } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.browser_error = None;
                Http::post(format!("{API_URL}/notes/{note_id}/bury"))
                    .header("authorization", format!("Bearer {token}"))
                    .expect_json()
                    .build()
                    .then_send(Event::BrowserNoteActionDone)
            }

            Event::BrowserUnburyNote { note_id } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.browser_error = None;
                Http::post(format!("{API_URL}/notes/{note_id}/unbury"))
                    .header("authorization", format!("Bearer {token}"))
                    .expect_json()
                    .build()
                    .then_send(Event::BrowserNoteActionDone)
            }

            // Note-scoped browser actions (suspend/bury) re-sync both lists so the
            // affected cards' suspended/buried columns and the selected note update.
            Event::BrowserNoteActionDone(Ok(_)) => {
                model.browser_error = None;
                refresh_notes(model).and(refresh_browser(model)).and(refresh_deck_counts())
            }

            Event::BrowserNoteActionDone(Err(e)) => {
                model.browser_error = Some(e.to_string());
                render::render()
            }

            Event::DecksRequested => {
                model.decks_error = None;
                model.decks_loaded = false;
                // Needs the current token; only reachable when authenticated.
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                Http::get(format!("{API_URL}/decks"))
                    .header("authorization", format!("Bearer {token}"))
                    .expect_json()
                    .build()
                    .then_send(Event::DecksResult)
            }

            Event::DeckCreate {
                title,
                description,
                parent_id,
            } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.decks_error = None;
                let body = CreateDeck {
                    title,
                    description,
                    parent_id,
                    new_per_day_mode: LimitMode::default(),
                    review_per_day_mode: LimitMode::default(),
                    new_per_day_override: None,
                    review_per_day_override: None,
                };
                Http::post(format!("{API_URL}/decks"))
                    .header("authorization", format!("Bearer {token}"))
                    .body_json(&body)
                    .expect("serialize create deck")
                    .expect_json()
                    .build()
                    .then_send(Event::DeckCreated)
            }

            Event::DeckCreated(Ok(_)) => {
                model.decks_error = None;
                // Refresh the deck list so the new deck (and its nesting) appears.
                render::render().and(Command::event(Event::DecksRequested))
            }

            Event::DeckCreated(Err(e)) => {
                model.decks_error = Some(e.to_string());
                render::render()
            }

            Event::ImportDeck { filename, bytes } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.import_error = None;
                // Percent-encode the filename for the query string so spaces /
                // reserved characters survive the round-trip.
                let encoded: String =
                    url::form_urlencoded::byte_serialize(filename.as_bytes()).collect();
                Http::post(format!("{API_URL}/import?filename={encoded}"))
                    .header("authorization", format!("Bearer {token}"))
                    .header("content-type", "application/octet-stream")
                    .body_bytes(bytes)
                    .expect_json()
                    .build()
                    .then_send(Event::ImportDeckDone)
            }

            Event::ImportDeckDone(Ok(mut response)) => {
                model.import_error = None;
                model.import_result =
                    Some(response.take_body().expect("import has a body"));
                // New decks/notes/cards now exist: refresh the deck list and the
                // per-deck due counts so the imported decks appear (and badges
                // are correct) immediately.
                render::render()
                    .and(Command::event(Event::DecksRequested))
                    .and(Command::event(Event::DecksCountsRequested))
            }

            Event::ImportDeckDone(Err(e)) => {
                model.import_error = Some(e.to_string());
                render::render()
            }

            Event::DeckDelete { deck_id, cascade } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.decks_error = None;
                // Only send the `cascade` query param when it is true (the server
                // defaults to false, i.e. re-parent children to the root).
                let query = DeleteDeckQuery {
                    cascade: cascade.then_some(true),
                };
                Http::delete(format!("{API_URL}/decks/{deck_id}"))
                    .header("authorization", format!("Bearer {token}"))
                    .query(&query)
                    .expect("serialize delete deck query")
                    .expect_json()
                    .build()
                    .then_send(Event::DeckDeleted)
            }

            Event::DeckDeleted(Ok(_)) => {
                model.decks_error = None;
                // Refresh the deck list so the deletion (and any re-parenting of
                // children) is reflected.
                render::render().and(Command::event(Event::DecksRequested))
            }

            Event::DeckDeleted(Err(e)) => {
                model.decks_error = Some(e.to_string());
                render::render()
            }

            Event::DeckUpdate {
                deck_id,
                title,
                description,
            } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.decks_error = None;
                // `description: None` or an empty string both mean "clear" (the
                // server stores `NULL`), preserving the partial-update "leave
                // unchanged vs clear" distinction via the nested option.
                let body = UpdateDeck {
                    title: Some(title),
                    description: description.map(|d| if d.is_empty() { None } else { Some(d) }),
                    parent_id: None,
                    new_per_day_mode: None,
                    review_per_day_mode: None,
                    new_per_day_override: None,
                    review_per_day_override: None,
                };
                Http::patch(format!("{API_URL}/decks/{deck_id}/rename"))
                    .header("authorization", format!("Bearer {token}"))
                    .body_json(&body)
                    .expect("serialize update deck")
                    .expect_json()
                    .build()
                    .then_send(Event::DeckUpdated)
            }

            Event::DeckUpdated(Ok(_)) => {
                model.decks_error = None;
                // Refresh the deck list so the rename/description is reflected.
                render::render().and(Command::event(Event::DecksRequested))
            }

            Event::DeckUpdated(Err(e)) => {
                model.decks_error = Some(e.to_string());
                render::render()
            }

            Event::DeckMove { deck_id, parent_id } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.decks_error = None;
                // `DeckMove` always reparents: `None` → root (`parent_id = null`),
                // `Some(id)` → that deck. Only the parent field is touched.
                let body = UpdateDeck {
                    title: None,
                    description: None,
                    parent_id: Some(parent_id),
                    new_per_day_mode: None,
                    review_per_day_mode: None,
                    new_per_day_override: None,
                    review_per_day_override: None,
                };
                Http::patch(format!("{API_URL}/decks/{deck_id}/rename"))
                    .header("authorization", format!("Bearer {token}"))
                    .body_json(&body)
                    .expect("serialize move deck")
                    .expect_json()
                    .build()
                    .then_send(Event::DeckMoved)
            }

            Event::DeckMoved(Ok(_)) => {
                model.decks_error = None;
                // Refresh the deck list so the re-parenting is reflected.
                render::render().and(Command::event(Event::DecksRequested))
            }

            Event::DeckMoved(Err(e)) => {
                model.decks_error = Some(e.to_string());
                render::render()
            }

            Event::DeckDetailRequested { deck_id } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.deck_detail_error = None;
                Http::get(format!("{API_URL}/decks/{deck_id}"))
                    .header("authorization", format!("Bearer {token}"))
                    .expect_json()
                    .build()
                    .then_send(Event::DeckDetailResult)
            }

            Event::DeckDetailResult(Ok(mut response)) => {
                model.deck_detail = Some(response.take_body().expect("deck detail has a body"));
                model.deck_detail_error = None;
                render::render()
            }

            Event::DeckDetailResult(Err(e)) => {
                model.deck_detail_error = Some(e.to_string());
                render::render()
            }

            Event::DeckShare { deck_id, user_id } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.deck_detail_error = None;
                let body = ShareDeck { user_id };
                Http::post(format!("{API_URL}/decks/{deck_id}/share"))
                    .header("authorization", format!("Bearer {token}"))
                    .body_json(&body)
                    .expect("serialize share deck")
                    .expect_json()
                    .build()
                    .then_send(Event::DeckShared)
            }

            Event::DeckShared(Ok(_)) => {
                model.deck_detail_error = None;
                // Refresh the detail so the new collaborator appears.
                refresh_deck_detail(model)
            }

            Event::DeckShared(Err(e)) => {
                model.deck_detail_error = Some(e.to_string());
                render::render()
            }

            Event::DeckUnshare { deck_id, user_id } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.deck_detail_error = None;
                Http::delete(format!("{API_URL}/decks/{deck_id}/share/{user_id}"))
                    .header("authorization", format!("Bearer {token}"))
                    .expect_json()
                    .build()
                    .then_send(Event::DeckUnshared)
            }

            Event::DeckUnshared(Ok(_)) => {
                model.deck_detail_error = None;
                refresh_deck_detail(model)
            }

            Event::DeckUnshared(Err(e)) => {
                model.deck_detail_error = Some(e.to_string());
                render::render()
            }

            Event::DeckTransferOwner { deck_id, user_id } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.deck_detail_error = None;
                let body = TransferOwner { user_id };
                Http::patch(format!("{API_URL}/decks/{deck_id}/owner"))
                    .header("authorization", format!("Bearer {token}"))
                    .body_json(&body)
                    .expect("serialize transfer owner")
                    .expect_json()
                    .build()
                    .then_send(Event::DeckOwnerTransferred)
            }

            Event::DeckOwnerTransferred(Ok(_)) => {
                model.deck_detail_error = None;
                // Ownership changed → refresh both the detail and the deck list
                // (owner identity is shown in the list).
                refresh_deck_detail(model).and(Command::event(Event::DecksRequested))
            }

            Event::DeckOwnerTransferred(Err(e)) => {
                model.deck_detail_error = Some(e.to_string());
                render::render()
            }

            Event::AddDeckToClass { deck_id, class_id } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.deck_detail_error = None;
                let body = AddDeckToClass { class_id };
                Http::post(format!("{API_URL}/decks/{deck_id}/classes"))
                    .header("authorization", format!("Bearer {token}"))
                    .body_json(&body)
                    .expect("serialize add deck to class")
                    .expect_json()
                    .build()
                    .then_send(Event::DeckClassAdded)
            }

            Event::DeckClassAdded(Ok(_)) => {
                model.deck_detail_error = None;
                // Refresh the detail so the new class appears.
                refresh_deck_detail(model)
            }

            Event::DeckClassAdded(Err(e)) => {
                model.deck_detail_error = Some(e.to_string());
                render::render()
            }

            Event::RemoveDeckFromClass { deck_id, class_id } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.deck_detail_error = None;
                Http::delete(format!("{API_URL}/decks/{deck_id}/classes/{class_id}"))
                    .header("authorization", format!("Bearer {token}"))
                    .expect_json()
                    .build()
                    .then_send(Event::DeckClassRemoved)
            }

            Event::DeckClassRemoved(Ok(_)) => {
                model.deck_detail_error = None;
                refresh_deck_detail(model)
            }

            Event::DeckClassRemoved(Err(e)) => {
                model.deck_detail_error = Some(e.to_string());
                render::render()
            }

            Event::UsersSearchRequested { q } => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                model.user_search_error = None;
                let query = SearchQuery { q };
                Http::get(format!("{API_URL}/users/search"))
                    .header("authorization", format!("Bearer {token}"))
                    .query(&query)
                    .expect("serialize user search")
                    .expect_json()
                    .build()
                    .then_send(Event::UsersSearchResult)
            }

            Event::UsersSearchResult(Ok(mut response)) => {
                model.user_search = response.take_body().expect("user search has a body");
                model.user_search_error = None;
                render::render()
            }

            Event::UsersSearchResult(Err(e)) => {
                model.user_search_error = Some(e.to_string());
                render::render()
            }

            Event::DecksCountsRequested => {
                let token = match &model.auth {
                    Auth::Authenticated { token, .. } => token.clone(),
                    Auth::Unauthenticated => return render::render(),
                };
                Http::get(format!("{API_URL}/decks/counts"))
                    .header("authorization", format!("Bearer {token}"))
                    .expect_json()
                    .build()
                    .then_send(Event::DecksCountsResult)
            }

            Event::DecksResult(Ok(mut response)) => {
                model.decks = response.take_body().expect("decks response has a body");
                model.decks_error = None;
                model.decks_loaded = true;
                render::render()
            }

            Event::DecksResult(Err(e)) => {
                model.decks_error = Some(e.to_string());
                model.decks_loaded = true;
                render::render()
            }

            Event::DecksCountsResult(Ok(mut response)) => {
                let counts = response.take_body().expect("counts response has a body");
                // Merge per-deck counts into the already-loaded deck list.
                for c in counts.decks {
                    if let Some(deck) = model.decks.iter_mut().find(|d| d.id == c.deck_id) {
                        deck.new_count = Some(c.new_count);
                        deck.learning_count = Some(c.learning_count);
                        deck.review_count = Some(c.review_count);
                        deck.relearning_count = Some(c.relearning_count);
                        deck.total_count = Some(c.total_count);
                    }
                }
                render::render()
            }

            Event::DecksCountsResult(Err(e)) => {
                model.decks_error = Some(e.to_string());
                render::render()
            }

            // Completion events whose only purpose was to run after the KV write
            // (no further state change needed — the render already happened).
            Event::TokenStored(_) | Event::TokenDeleted(_) => Command::done(),
        }
    }

    fn view(&self, model: &Model) -> ViewModel {
        let decks = build_deck_tree(&model.decks);
        let current_card = model.current_card.as_ref().map(StudyCardView::from);
        let counts = StudyCountsView::from(model.counts);

        match &model.auth {
            Auth::Authenticated { user, .. } => ViewModel {
                email: user.email.clone(),
                authenticated: true,
                display_name: format!("{} {}", user.first_name, user.last_name),
                permissions: PermissionsView::from(&user.permissions),
                busy: model.busy,
                error: model.error.clone(),
                decks,
                selected_deck: model.selected_deck.clone(),
                selected_deck_view: model.selected_deck_view,
                route: model.route,
                decks_error: model.decks_error.clone(),
                decks_loaded: model.decks_loaded,
                deck_detail: model.deck_detail.as_ref().map(DeckDetailView::from),
                deck_detail_error: model.deck_detail_error.clone(),
                user_search: model.user_search.iter().map(UserSearchView::from).collect(),
                user_search_error: model.user_search_error.clone(),
                current_card,
                counts,
                study_error: model.study_error.clone(),
                study_frame: model.study_frame.as_ref().map(StudyFrameView::from),
                study_frame_error: model.study_frame_error.clone(),
                deck_options: model.deck_options.as_ref().map(DeckOptionsView::from),
                deck_options_error: model.deck_options_error.clone(),
                presets: model.presets.iter().map(PresetSummary::from).collect(),
                presets_error: model.presets_error.clone(),
                tags: model.tags.iter().map(TagView::from).collect(),
                tag_tree: model.tag_tree.iter().map(TagNodeView::from).collect(),
                tags_error: model.tags_error.clone(),
                has_unused_tags: model.unused_tags > 0,
                card_action_error: model.card_action_error.clone(),
                browser_cards: model.browser_cards.iter().map(CardBrowserView::from).collect(),
                browser_page: model.browser_page,
                browser_per_page: model.browser_per_page,
                browser_total: model.browser_total,
                browser_selected: model.browser_selected.as_ref().map(CardBrowserView::from),
                browser_error: model.browser_error.clone(),
                note_types: model.note_types.iter().map(NoteTypeView::from).collect(),
                note_types_error: model.note_types_error.clone(),
                selected_note_type: model.selected_note_type.as_ref().map(NoteTypeView::from),
                classes: model.classes.iter().map(ClassView::from).collect(),
                selected_class: model
                    .selected_class
                    .as_ref()
                    .map(|r| RosterView::with_can_delete(r, Some(user.id))),
                class_error: model.class_error.clone(),
                dashboard: model.dashboard.as_ref().map(DashboardView::from),
                my_stats: model.my_stats.as_ref().map(StudentStatsView::from),
                my_daily: model.my_daily.iter().map(DailyPointView::from).collect(),
                class_analytics: model.class_analytics.as_ref().map(ClassAnalyticsView::from),
                student_detail: model.student_detail.as_ref().map(StudentDetailView::from),
                analytics_error: model.analytics_error.clone(),
                stats: model.stats.as_ref().map(StatsSummaryView::from),
                stats_bundle: model.stats_bundle.as_ref().map(StatsBundleView::from),
                answer_buttons_stats: model
                    .answer_buttons_stats
                    .as_ref()
                    .map(AnswerButtonsStatsView::from),
                review_counts: model.review_counts.as_ref().map(ReviewCountsView::from),
                hours_stats: model.hours_stats.as_ref().map(HourlyStatsView::from),
                stats_error: model.stats_error.clone(),
                interval_stats: model.interval_stats.as_ref().map(IntervalStatsView::from),
                interval_stats_error: model.interval_stats_error.clone(),
                retention_stats: model.retention_stats.as_ref().map(RetentionStatsView::from),
                retention_table: model.retention_table.as_ref().map(RetentionTableView::from),
                future_due_stats: model.future_due_stats.as_ref().map(FutureDueStatsView::from),
                added_stats: model.added_stats.as_ref().map(AddedStatsView::from),
                retrievability_stats: model
                    .retrievability_stats
                    .as_ref()
                    .map(RetrievabilityStatsView::from),
                activity: model.activity.as_ref().map(ActivityStatsView::from),
                export_data: model.export_data.as_ref().map(ExportView::from),
                card_difficulty: model.card_difficulty.as_ref().map(CardDifficultyReportView::from),
                stats_extra_error: model.stats_extra_error.clone(),
                preferences: model.preferences.as_ref().map(PreferencesView::from),
                preferences_error: model.preferences_error.clone(),
                notes: model.notes.iter().map(NoteView::from).collect(),
                notes_page: model.notes_page,
                notes_per_page: model.notes_per_page,
                notes_total: model.notes_total,
                notes_selected: model.notes_selected.as_ref().map(NoteView::from),
                study_note: model.study_note.as_ref().map(NoteView::from),
                notes_error: model.notes_error.clone(),
                import_result: model.import_result.as_ref().map(ImportDeckView::from),
                import_error: model.import_error.clone(),
            },
            Auth::Unauthenticated => ViewModel {
                email: String::new(),
                authenticated: false,
                display_name: String::new(),
                permissions: PermissionsView::default(),
                busy: model.busy,
                error: model.error.clone(),
                decks,
                selected_deck: None,
                selected_deck_view: DeckView::Study,
                route: model.route,
                decks_error: model.decks_error.clone(),
                decks_loaded: model.decks_loaded,
                deck_detail: None,
                deck_detail_error: None,
                user_search: Vec::new(),
                user_search_error: None,
                current_card: None,
                counts: StudyCountsView::default(),
                study_error: None,
                study_frame: None,
                study_frame_error: None,
                deck_options: None,
                deck_options_error: None,
                presets: Vec::new(),
                presets_error: None,
                tags: Vec::new(),
                tag_tree: Vec::new(),
                tags_error: None,
                has_unused_tags: false,
                card_action_error: None,
                browser_cards: Vec::new(),
                browser_page: 1,
                browser_per_page: 50,
                browser_total: 0,
                browser_selected: None,
                browser_error: None,
                note_types: Vec::new(),
                note_types_error: None,
                selected_note_type: None,
                classes: Vec::new(),
                selected_class: None,
                class_error: None,
                dashboard: None,
                my_stats: None,
                my_daily: Vec::new(),
                class_analytics: None,
                student_detail: None,
                analytics_error: None,
                stats: None,
                stats_bundle: None,
                answer_buttons_stats: None,
                review_counts: None,
                hours_stats: None,
                stats_error: None,
                interval_stats: None,
                interval_stats_error: None,
                retention_stats: None,
                retention_table: None,
                future_due_stats: None,
                added_stats: None,
                retrievability_stats: None,
                activity: None,
                export_data: None,
                card_difficulty: None,
                stats_extra_error: None,
                preferences: None,
                preferences_error: None,
                notes: Vec::new(),
                notes_page: 1,
                notes_per_page: 50,
                notes_total: 0,
                notes_selected: None,
                study_note: None,
                notes_error: None,
                import_result: None,
                import_error: None,
            },
        }
    }
}

/// The shell-facing result of an Anki `.apkg` import (a Facet mirror of the
/// wire `ImportDeckResponse`): the row counts written plus the package feature
/// report, for the rich "what was imported" dialog.
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Eq, Debug)]
pub struct ImportDeckView {
    pub summary: ImportSummaryView,
    pub report: ImportReportView,
}

/// Row counts written by an import run.
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Eq, Debug)]
pub struct ImportSummaryView {
    pub note_types: i64,
    pub decks: i64,
    pub notes: i64,
    pub cards: i64,
    pub media: i64,
    pub tags: i64,
}

/// One note type in the imported package.
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Eq, Debug)]
pub struct ImportNoteTypeView {
    pub name: String,
    pub kind: String,
    pub field_count: i64,
    pub template_count: i64,
}

/// Template tokens discovered across the package.
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Eq, Debug)]
pub struct ImportTokensView {
    pub fields: Vec<String>,
    pub special_fields: Vec<String>,
    pub filters: Vec<String>,
    pub conditionals: i64,
    pub replacements: i64,
}

/// Inline media references found in note fields.
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Eq, Debug)]
pub struct ImportMediaRefsView {
    pub images: i64,
    pub sounds: i64,
    pub latex: i64,
    pub notes_with_images: i64,
}

/// The package's parsed feature report (what the `.apkg` contains).
#[derive(Serialize, Deserialize, Facet, Default, Clone, PartialEq, Eq, Debug)]
pub struct ImportReportView {
    pub container: String,
    pub notes: i64,
    pub cards: i64,
    pub revlog: i64,
    pub decks: i64,
    pub media_files: i64,
    pub media_bytes: i64,
    pub note_types: Vec<ImportNoteTypeView>,
    pub tokens: ImportTokensView,
    pub media_refs: ImportMediaRefsView,
}

impl From<&ImportDeckResponse> for ImportDeckView {
    fn from(r: &ImportDeckResponse) -> Self {
        ImportDeckView {
            summary: ImportSummaryView {
                note_types: r.summary.note_types,
                decks: r.summary.decks,
                notes: r.summary.notes,
                cards: r.summary.cards,
                media: r.summary.media,
                tags: r.summary.tags,
            },
            report: ImportReportView {
                container: r.report.container.clone(),
                notes: r.report.notes,
                cards: r.report.cards,
                revlog: r.report.revlog,
                decks: r.report.decks,
                media_files: r.report.media_files,
                media_bytes: r.report.media_bytes,
                note_types: r
                    .report
                    .note_types
                    .iter()
                    .map(ImportNoteTypeView::from)
                    .collect(),
                tokens: ImportTokensView {
                    fields: r.report.tokens.fields.clone(),
                    special_fields: r.report.tokens.special_fields.clone(),
                    filters: r.report.tokens.filters.clone(),
                    conditionals: r.report.tokens.conditionals,
                    replacements: r.report.tokens.replacements,
                },
                media_refs: ImportMediaRefsView {
                    images: r.report.media_refs.images,
                    sounds: r.report.media_refs.sounds,
                    latex: r.report.media_refs.latex,
                    notes_with_images: r.report.media_refs.notes_with_images,
                },
            },
        }
    }
}

impl From<&ImportNoteTypeResponse> for ImportNoteTypeView {
    fn from(n: &ImportNoteTypeResponse) -> Self {
        ImportNoteTypeView {
            name: n.name.clone(),
            kind: n.kind.clone(),
            field_count: n.field_count,
            template_count: n.template_count,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anjuman_contracts::UserRole;
    use anjuman_contracts::notes::CardSummary;
    use crux_core::App as _;
    use crux_http::testing::ResponseBuilder;

    fn update(event: Event, model: &mut Model) -> Vec<Effect> {
        let app = Anjuman::default();
        let mut command = app.update(event, model);
        command.effects().collect()
    }

    // --------------------------------------------------------------------
    // US-4.2 — auth flow
    // --------------------------------------------------------------------

    /// `LoginSubmit` emits a POST to `/auth/login` with a JSON `LoginRequest`
    /// body (plus a render).
    #[test]
    fn login_submit_emits_post_with_json_body() {
        let mut model = Model::default();
        let effects = update(
            Event::LoginSubmit {
                email: "a@b.c".to_string(),
                password: "pw".to_string(),
            },
            &mut model,
        );

        assert!(model.busy);
        let http = effects
            .iter()
            .find_map(|e| match e {
                Effect::Http(req) => Some(&req.operation),
                _ => None,
            })
            .expect("expected an Http effect");

        assert_eq!(http.method.as_str(), "POST");
        assert_eq!(http.url.as_str(), "http://127.0.0.1:3000/auth/login");
        // The JSON body carries the credentials.
        let body: LoginRequest =
            serde_json::from_slice(&http.body).expect("login body is JSON");
        assert_eq!(body.email, "a@b.c");
        assert_eq!(body.password, "pw");
    }

    /// A successful login stores `token` + `user` and emits a KV `set` for the
    /// token.
    #[test]
    fn login_success_stores_token_and_emits_kv_set() {
        let mut model = Model::default();
        let response = ResponseBuilder::ok()
            .body(LoginResponse {
                token: "jwt-token".to_string(),
                user: UserResponse {
                    id: 1,
                    email: "a@b.c".to_string(),
                    first_name: "Ada".to_string(),
                    last_name: "Lovelace".to_string(),
                    role: UserRole::Student,
                    school_id: 1,
                    permissions: test_permissions(UserRole::Student),
                },
            })
            .build();
        let effects = update(Event::LoginResult(Ok(response)), &mut model);

        match &model.auth {
            Auth::Authenticated { token, user } => {
                assert_eq!(token, "jwt-token");
                assert_eq!(user.email, "a@b.c");
            }
            other => panic!("expected authenticated, got {other:?}"),
        }
        // KV set effect for the token (alongside a render).
        assert!(
            effects.iter().any(|e| matches!(e,
                Effect::KeyValue(op)
                    if matches!(op.operation, crux_kv::protocol::KeyValueOperation::Set { ref key, .. } if key == TOKEN_KEY))),
            "expected a KeyValue Set effect for the token"
        );
    }

    /// A login rejection leaves the model unauthenticated and surfaces an error.
    #[test]
    fn login_rejection_leaves_unauthenticated() {
        let mut model = Model::default();
        let err = crux_http::testing::rejection::<LoginResponse>(401, "invalid")
            .unwrap_err();
        let effects = update(Event::LoginResult(Err(err)), &mut model);

        assert!(matches!(model.auth, Auth::Unauthenticated));
        assert!(!model.busy);
        assert!(model.error.is_some());
        assert!(matches!(effects.as_slice(), [Effect::Render(_)]));
    }

    /// `RestoreSession` reads the token from KV.
    #[test]
    fn restore_session_reads_token_from_kv() {
        let mut model = Model::default();
        let effects = update(Event::RestoreSession, &mut model);

        assert!(matches!(
            effects.as_slice(),
            [Effect::KeyValue(op)]
                if matches!(op.operation, crux_kv::protocol::KeyValueOperation::Get { ref key } if key == TOKEN_KEY)
        ));
    }

    /// A stored token triggers a `GET /me` with the `Authorization: Bearer`
    /// header.
    #[test]
    fn stored_token_triggers_me_with_bearer_header() {
        let mut model = Model::default();
        // KV `get` resolves to `DataResult` = `Result<Option<Vec<u8>>, _>`.
        let effects = update(Event::TokenRead(Ok(Some(b"jwt-token".to_vec()))), &mut model);

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "GET");
                assert_eq!(req.operation.url.as_str(), "http://127.0.0.1:3000/me");
                let auth = req
                    .operation
                    .headers
                    .iter()
                    .find(|h| h.name.eq_ignore_ascii_case("authorization"))
                    .expect("authorization header present");
                assert_eq!(auth.value, "Bearer jwt-token");
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// The server-resolved `permissions` map into `ViewModel.permissions` (so the
    /// shell can gate management affordances), and a student's differ from a
    /// teacher's.
    #[test]
    fn permissions_map_into_view() {
        // Student (the default `authenticated_model`) has no management caps.
        let student = authenticated_model();
        let svm = Anjuman.view(&student);
        assert!(!svm.permissions.can_manage_decks);
        assert!(!svm.permissions.can_administer_school);

        // A teacher has management caps but not administration.
        let mut teacher = authenticated_model();
        if let Auth::Authenticated { user, .. } = &mut teacher.auth {
            user.role = UserRole::Teacher;
            user.permissions = test_permissions(UserRole::Teacher);
        }
        let tvm = Anjuman.view(&teacher);
        assert!(tvm.permissions.can_manage_decks);
        assert!(tvm.permissions.can_manage_notes);
        assert!(!tvm.permissions.can_administer_school);
    }

    /// `/me` success stores the `UserResponse` (with the pending token); `/me`
    /// 401 clears the token and returns to signed-out.
    #[test]
    fn me_success_and_401() {
        // Success path: restore set `pending_token`; `/me` succeeds and combines
        // it with the returned user.
        let mut model = Model {
            pending_token: Some("jwt-token".to_string()),
            ..Model::default()
        };
        let ok = ResponseBuilder::ok()
            .body(UserResponse {
                id: 7,
                email: "me@b.c".to_string(),
                first_name: "Grace".to_string(),
                last_name: "Hopper".to_string(),
                role: UserRole::Teacher,
                school_id: 1,
                permissions: test_permissions(UserRole::Teacher),
            })
            .build();
        let _ = update(Event::MeResult(Ok(ok)), &mut model);
        match &model.auth {
            Auth::Authenticated { token, user } => {
                assert_eq!(token, "jwt-token");
                assert_eq!(user.email, "me@b.c");
            }
            other => panic!("expected authenticated, got {other:?}"),
        }

        // 401 path: clears token + emits KV delete.
        let err = crux_http::testing::rejection::<UserResponse>(401, "expired").unwrap_err();
        let effects = update(Event::MeResult(Err(err)), &mut model);
        assert!(matches!(model.auth, Auth::Unauthenticated));
        assert!(
            effects.iter().any(|e| matches!(e,
                Effect::KeyValue(op)
                    if matches!(op.operation, crux_kv::protocol::KeyValueOperation::Delete { ref key } if key == TOKEN_KEY))),
            "expected a KeyValue Delete effect for the token"
        );
    }

    /// `Logout` clears the session and emits a KV delete for the token.
    #[test]
    fn logout_clears_session_and_deletes_token() {
        let mut model = Model {
            auth: Auth::Authenticated {
                token: "jwt-token".to_string(),
                user: UserResponse {
                    id: 1,
                    email: "a@b.c".to_string(),
                    first_name: "Ada".to_string(),
                    last_name: "Lovelace".to_string(),
                    role: UserRole::Student,
                    school_id: 1,
                    permissions: test_permissions(UserRole::Student),
                },
            },
            ..Model::default()
        };
        let effects = update(Event::Logout, &mut model);

        assert!(matches!(model.auth, Auth::Unauthenticated));
        assert!(
            effects.iter().any(|e| matches!(e,
                Effect::KeyValue(op)
                    if matches!(op.operation, crux_kv::protocol::KeyValueOperation::Delete { ref key } if key == TOKEN_KEY))),
            "expected a KeyValue Delete effect for the token"
        );
    }

    // --------------------------------------------------------------------
    // US-4.3 — decks list
    // --------------------------------------------------------------------

    use anjuman_contracts::decks::DeckCounts;
    use chrono::Utc;

    fn deck(id: i64, title: &str) -> DeckResponse {
        deck_with_parent(id, title, None)
    }

    fn deck_with_parent(id: i64, title: &str, parent_id: Option<i64>) -> DeckResponse {
        DeckResponse {
            id,
            school_id: 1,
            title: title.to_string(),
            description: None,
            created_by: 1,
            owner_email: "o@b.c".to_string(),
            owner_first_name: "O".to_string(),
            owner_last_name: "O".to_string(),
            parent_id,
            created_at: Utc::now(),
            options_id: 0,
            new_per_day_mode: None,
            review_per_day_mode: None,
            new_per_day_override: None,
            review_per_day_override: None,
            new_per_day_today_date: None,
            review_per_day_today_date: None,
            new_count: Some(3),
            learning_count: Some(1),
            review_count: Some(5),
            relearning_count: Some(0),
            total_count: Some(9),
            studyable: true,
        }
    }

    fn collaborator(user_id: i64, email: &str) -> CollaboratorResponse {
        CollaboratorResponse {
            user_id,
            email: email.to_string(),
            first_name: "First".to_string(),
            last_name: "Last".to_string(),
            shared_at: Utc::now(),
        }
    }

    fn deck_detail(id: i64) -> DeckDetailResponse {
        DeckDetailResponse {
            deck: deck(id, "Biology 101"),
            collaborators: vec![collaborator(2, "c@b.c")],
            classes: vec![ClassInfo {
                id: 5,
                name: "Bio class".to_string(),
            }],
        }
    }

    fn search_result(id: i64, email: &str) -> SearchResult {
        SearchResult {
            id,
            email: email.to_string(),
            first_name: "First".to_string(),
            last_name: "Last".to_string(),
            role: UserRole::Teacher,
        }
    }

    /// A `Permissions` object mirroring the server's `permissions_for` mapping
    /// (used to build test `UserResponse`s).
    fn test_permissions(role: UserRole) -> Permissions {
        let manages = matches!(role, UserRole::Admin | UserRole::Teacher);
        let administers = matches!(role, UserRole::Admin);
        Permissions {
            can_administer_school: administers,
            can_manage_users: administers,
            can_manage_decks: manages,
            can_manage_notes: manages,
            can_manage_presets: manages,
            can_manage_note_types: manages,
            can_manage_tags: manages,
            can_manage_classes: manages,
            can_view_dashboard: manages,
            can_view_analytics: manages,
        }
    }

    fn authenticated_model() -> Model {
        Model {
            auth: Auth::Authenticated {
                token: "jwt-token".to_string(),
                user: UserResponse {
                    id: 1,
                    email: "a@b.c".to_string(),
                    first_name: "Ada".to_string(),
                    last_name: "Lovelace".to_string(),
                    role: UserRole::Student,
                    school_id: 1,
                    permissions: test_permissions(UserRole::Student),
                },
            },
            ..Model::default()
        }
    }

    fn browser_card(card_id: i64) -> CardBrowserResponse {
        CardBrowserResponse {
            card_id,
            note_id: 1,
            deck_id: 1,
            deck_title: "Spanish".to_string(),
            template_id: 1,
            front: "front".to_string(),
            back: "back".to_string(),
            note_type_name: "Basic".to_string(),
            note_type_id: 1,
            template_name: "Card 1".to_string(),
            fields: [
                ("Front".to_string(), serde_json::Value::String("hola".to_string())),
                ("Back".to_string(), serde_json::Value::String("hello".to_string())),
            ]
            .into_iter()
            .collect(),
            tags: vec![Tag { id: 1, name: "spanish".to_string() }],
            sort_field: Some("hola".to_string()),
            deck_path: "Spanish".to_string(),
            state: Some("review".to_string()),
            due_at: None,
            stability: None,
            difficulty: None,
            reps: None,
            lapses: None,
            flag: Some(0),
            suspended: Some(false),
            buried_at: None,
            bury_reason: None,
            note_suspended: false,
            note_buried: false,
            card_count: 1,
            predicted_interval: None,
            created_at: chrono::Utc::now(),
            position: None,
        }
    }

    fn browser_page(cards: Vec<CardBrowserResponse>) -> CardBrowserPage {
        let total = cards.len() as i64;
        CardBrowserPage {
            cards,
            page: 1,
            per_page: 50,
            total,
        }
    }

    fn note_type(id: i64, name: &str) -> NoteTypeResponse {
        NoteTypeResponse {
            id,
            name: name.to_string(),
            field_names: vec!["Front".to_string(), "Back".to_string()],
            sort_field: String::new(),
            styling: String::new(),
            templates: vec![],
            note_count: 0,
        }
    }

    fn note_type_with_template(id: i64, name: &str) -> NoteTypeResponse {
        NoteTypeResponse {
            templates: vec![Template {
                id: 100,
                ord: 0,
                name: "Card 1".to_string(),
                front_pattern: "{{Front}}".to_string(),
                back_pattern: "{{Front}}<hr>{{Back}}".to_string(),
            }],
            ..note_type(id, name)
        }
    }

    fn class_response(id: i64, name: &str) -> ClassResponse {
        ClassResponse {
            id,
            school_id: 1,
            name: name.to_string(),
            description: None,
            archived: false,
            created_by: 1,
            created_at: Utc::now(),
        }
    }

    fn class_response_owned(id: i64, name: &str, created_by: i64) -> ClassResponse {
        ClassResponse {
            created_by,
            ..class_response(id, name)
        }
    }

    fn member(user_id: i64, email: &str) -> MemberResponse {
        MemberResponse {
            user_id,
            email: email.to_string(),
            first_name: "First".to_string(),
            last_name: "Last".to_string(),
            role: UserRole::Student,
            joined_at: Utc::now(),
        }
    }

    fn roster(id: i64, name: &str) -> RosterResponse {
        RosterResponse {
            detail: class_response(id, name),
            members: vec![member(2, "s@b.c")],
        }
    }

    fn dashboard() -> DashboardResponse {
        DashboardResponse {
            total_students: 12,
            active_classes: 2,
            reviews_today: 34,
            average_retention: 0.91,
            classes: vec![ClassCard {
                class_id: 1,
                name: "Bio".to_string(),
                student_count: 8,
                avg_retention: 0.9,
                last_activity: Some(Utc::now()),
            }],
            attention_needed: vec![AttentionStudent {
                student_id: 9,
                email: "s@b.c".to_string(),
                reason: "inactive_7d".to_string(),
                last_active: None,
                retention: 0.4,
                class_name: "Bio".to_string(),
            }],
        }
    }

    fn student_stats() -> StudentStats {
        StudentStats {
            student_id: 1,
            total_reviews: 100,
            reviews_today: 5,
            retention_rate: 0.9,
            average_rating: 3.5,
            cards_total: 50,
            cards_mastered: 10,
            cards_learning: 30,
            cards_struggling: 10,
            study_streak_days: 7,
            time_spent_today_seconds: 900,
            sessions_this_week: 12,
        }
    }

    fn class_analytics() -> ClassAnalytics {
        ClassAnalytics {
            class_name: "Bio".to_string(),
            students_enrolled: 8,
            average_retention: 0.9,
            most_difficult_cards: vec![DifficultCard {
                card_id: 3,
                front: "mitochondria".to_string(),
                avg_rating: 1.5,
                total_reviews: 10,
            }],
            students: vec![StudentStatsWithEmail {
                student_id: 9,
                email: "s@b.c".to_string(),
                total_reviews: 40,
                retention_rate: 0.7,
                cards_mastered: 5,
                last_active: None,
            }],
            retention_series: vec![RetentionPoint {
                date: "2026-12-07".to_string(),
                reviews: 10,
                retention: 0.8,
            }],
            student_state_distribution: CardStateCounts {
                new_count: 4,
                learning: 4,
                review: 12,
                relearning: 0,
                young: 8,
                mature: 4,
                suspended: 1,
                buried: 0,
                total: 20,
            },
            deck_coverage: vec![DeckCoverage {
                deck_id: 1,
                deck_title: "Bio deck".to_string(),
                card_count: 20,
            }],
            anomaly: None,
        }
    }

    fn student_detail() -> StudentDetail {
        StudentDetail {
            student_id: 9,
            email: "s@b.c".to_string(),
            total_reviews: 40,
            reviews_today: 2,
            retention_rate: 0.7,
            average_rating: 3.2,
            cards_total: 20,
            cards_mastered: 5,
            cards_learning: 10,
            cards_struggling: 5,
            study_streak_days: 3,
            time_spent_today_seconds: 300,
            sessions_this_week: 4,
            daily: vec![DailyPoint {
                date: "2026-12-07".to_string(),
                reviews: 10,
                avg_rating: 3.5,
                avg_time_ms: 3000.0,
            }],
            per_deck: vec![Breakdown {
                id: 1,
                label: "Bio deck".to_string(),
                reviews: 20,
                retention: 0.8,
            }],
            per_note_type: vec![Breakdown {
                id: 1,
                label: "Basic".to_string(),
                reviews: 20,
                retention: 0.8,
            }],
            attention: vec!["inactive_7d".to_string()],
        }
    }

    fn note(id: i64) -> NoteResponse {
        NoteResponse {
            id,
            note_type_id: 1,
            note_type_name: "Basic".to_string(),
            fields: [
                ("Front".to_string(), serde_json::Value::String("hola".to_string())),
                ("Back".to_string(), serde_json::Value::String("hello".to_string())),
            ]
            .into_iter()
            .collect(),
            cards: vec![],
            tags: vec![Tag { id: 1, name: "spanish".to_string() }],
            sort_field: Some("hola".to_string()),
            note_suspended: false,
            note_buried: false,
            created_at: chrono::Utc::now(),
        }
    }

    /// `DecksRequested` emits a `GET /decks` with the bearer header.
    #[test]
    fn decks_requested_emits_get_decks_with_bearer() {
        let mut model = authenticated_model();
        let effects = update(Event::DecksRequested, &mut model);

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "GET");
                assert_eq!(req.operation.url.as_str(), "http://127.0.0.1:3000/decks");
                let auth = req
                    .operation
                    .headers
                    .iter()
                    .find(|h| h.name.eq_ignore_ascii_case("authorization"))
                    .expect("authorization header");
                assert_eq!(auth.value, "Bearer jwt-token");
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `DecksRequested` while unauthenticated is a no-op render (no request).
    #[test]
    fn decks_requested_unauthenticated_is_noop() {
        let mut model = Model::default();
        let effects = update(Event::DecksRequested, &mut model);
        assert!(!effects.iter().any(|e| matches!(e, Effect::Http(_))));
    }

    /// `DeckCreate` emits `POST /decks` with a `CreateDeck` body + bearer header.
    #[test]
    fn deck_create_emits_post_with_body() {
        let mut model = authenticated_model();
        let effects = update(
            Event::DeckCreate {
                title: "Biology 101".to_string(),
                description: Some("Intro".to_string()),
                parent_id: Some(7),
            },
            &mut model,
        );

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "POST");
                assert_eq!(req.operation.url.as_str(), "http://127.0.0.1:3000/decks");
                let body: CreateDeck =
                    serde_json::from_slice(&req.operation.body).expect("body is JSON");
                assert_eq!(body.title, "Biology 101");
                assert_eq!(body.description.as_deref(), Some("Intro"));
                assert_eq!(body.parent_id, Some(7));
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `DeckCreated(Ok)` re-fetches the deck list (`DecksRequested`).
    #[test]
    fn deck_created_refreshes_decks() {
        let mut model = authenticated_model();

        let app = Anjuman::default();
        let response = ResponseBuilder::ok().body(deck(1, "Spanish")).build();
        let mut command = app.update(Event::DeckCreated(Ok(response)), &mut model);

        let events: Vec<Event> = command.events().collect();
        assert!(
            events.iter().any(|e| matches!(e, Event::DecksRequested)),
            "should re-fetch decks, got {events:?}"
        );
    }

    /// `DeckCreated(Err)` surfaces the error on `decks_error`.
    #[test]
    fn deck_created_error_surfaces() {
        let mut model = authenticated_model();
        let err = crux_http::testing::rejection::<DeckResponse>(400, "bad parent").unwrap_err();
        let _ = update(Event::DeckCreated(Err(err)), &mut model);
        assert!(model.decks_error.is_some());
        assert!(Anjuman.view(&model).decks_error.is_some());
    }

    /// `DeckDelete` (non-cascade) emits `DELETE /decks/{id}` without a `cascade`
    /// query param.
    #[test]
    fn deck_delete_emits_delete_without_cascade() {
        let mut model = authenticated_model();
        let effects = update(
            Event::DeckDelete {
                deck_id: 7,
                cascade: false,
            },
            &mut model,
        );

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "DELETE");
                let url = req.operation.url.to_string();
                assert!(url.starts_with("http://127.0.0.1:3000/decks/7"), "url = {url}");
                assert!(!url.contains("cascade"), "non-cascade should omit the param: {url}");
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `DeckDelete` with `cascade: true` sends `?cascade=true`.
    #[test]
    fn deck_delete_cascade_emits_query() {
        let mut model = authenticated_model();
        let effects = update(
            Event::DeckDelete {
                deck_id: 7,
                cascade: true,
            },
            &mut model,
        );

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "DELETE");
                let url = req.operation.url.to_string();
                assert!(
                    url.contains("cascade=true"),
                    "cascade delete should include the param: {url}"
                );
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `DeckDeleted(Ok)` re-fetches the deck list (`DecksRequested`).
    #[test]
    fn deck_deleted_refreshes_decks() {
        let mut model = authenticated_model();

        let app = Anjuman::default();
        let response = ResponseBuilder::ok()
            .body(MessageResponse {
                message: "Deck deleted".to_string(),
            })
            .build();
        let mut command = app.update(Event::DeckDeleted(Ok(response)), &mut model);

        let events: Vec<Event> = command.events().collect();
        assert!(
            events.iter().any(|e| matches!(e, Event::DecksRequested)),
            "should re-fetch decks, got {events:?}"
        );
    }

    /// `DeckDeleted(Err)` surfaces the error on `decks_error`.
    #[test]
    fn deck_deleted_error_surfaces() {
        let mut model = authenticated_model();
        let err = crux_http::testing::rejection::<MessageResponse>(403, "not owner").unwrap_err();
        let _ = update(Event::DeckDeleted(Err(err)), &mut model);
        assert!(model.decks_error.is_some());
        assert!(Anjuman.view(&model).decks_error.is_some());
    }

    /// `DeckUpdate` emits `PATCH /decks/{id}/rename` with an `UpdateDeck` body
    /// (title + description).
    #[test]
    fn deck_update_emits_patch_with_body() {
        let mut model = authenticated_model();
        let effects = update(
            Event::DeckUpdate {
                deck_id: 7,
                title: "Biology 101".to_string(),
                description: Some("Intro course".to_string()),
            },
            &mut model,
        );

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "PATCH");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/decks/7/rename"
                );
                let body: UpdateDeck =
                    serde_json::from_slice(&req.operation.body).expect("body is JSON");
                assert_eq!(body.title.as_deref(), Some("Biology 101"));
                assert_eq!(body.description, Some(Some("Intro course".to_string())));
                // parent + daily-limit fields are absent (leave unchanged).
                assert_eq!(body.parent_id, None);
                assert_eq!(body.new_per_day_mode, None);
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// An empty-string `description` serializes as an explicit `null` ("clear").
    #[test]
    fn deck_update_empty_description_clears() {
        let mut model = authenticated_model();
        let effects = update(
            Event::DeckUpdate {
                deck_id: 7,
                title: "Biology 101".to_string(),
                description: Some(String::new()),
            },
            &mut model,
        );

        match effects.as_slice() {
            [Effect::Http(req)] => {
                // Serialized JSON body has `"description":null` (Some(None)).
                let raw = String::from_utf8(req.operation.body.clone()).expect("utf8 body");
                assert!(
                    raw.contains("\"description\":null"),
                    "empty description should clear (null), got: {raw}"
                );
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `DeckUpdated(Ok)` re-fetches the deck list (`DecksRequested`).
    #[test]
    fn deck_updated_refreshes_decks() {
        let mut model = authenticated_model();

        let app = Anjuman::default();
        let response = ResponseBuilder::ok().body(deck(7, "Biology 101")).build();
        let mut command = app.update(Event::DeckUpdated(Ok(response)), &mut model);

        let events: Vec<Event> = command.events().collect();
        assert!(
            events.iter().any(|e| matches!(e, Event::DecksRequested)),
            "should re-fetch decks, got {events:?}"
        );
    }

    /// `DeckUpdated(Err)` surfaces the error on `decks_error`.
    #[test]
    fn deck_updated_error_surfaces() {
        let mut model = authenticated_model();
        let err = crux_http::testing::rejection::<DeckResponse>(400, "empty title").unwrap_err();
        let _ = update(Event::DeckUpdated(Err(err)), &mut model);
        assert!(model.decks_error.is_some());
        assert!(Anjuman.view(&model).decks_error.is_some());
    }

    /// `DeckMove` with a parent emits `PATCH /decks/{id}/rename` carrying only
    /// `parent_id` (some id), leaving title/description unchanged.
    #[test]
    fn deck_move_to_parent_emits_patch() {
        let mut model = authenticated_model();
        let effects = update(
            Event::DeckMove {
                deck_id: 7,
                parent_id: Some(3),
            },
            &mut model,
        );

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "PATCH");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/decks/7/rename"
                );
                let body: UpdateDeck =
                    serde_json::from_slice(&req.operation.body).expect("body is JSON");
                assert_eq!(body.parent_id, Some(Some(3)));
                assert_eq!(body.title, None);
                assert_eq!(body.description, None);
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `DeckMove` with `parent_id: None` serializes `parent_id: null` (move to
    /// root).
    #[test]
    fn deck_move_to_root_serializes_null_parent() {
        let mut model = authenticated_model();
        let effects = update(
            Event::DeckMove {
                deck_id: 7,
                parent_id: None,
            },
            &mut model,
        );

        match effects.as_slice() {
            [Effect::Http(req)] => {
                let raw = String::from_utf8(req.operation.body.clone()).expect("utf8 body");
                assert!(
                    raw.contains("\"parent_id\":null"),
                    "move-to-root should serialize parent_id as null, got: {raw}"
                );
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `DeckMoved(Ok)` re-fetches the deck list (`DecksRequested`).
    #[test]
    fn deck_moved_refreshes_decks() {
        let mut model = authenticated_model();

        let app = Anjuman::default();
        let response = ResponseBuilder::ok().body(deck(7, "Biology 101")).build();
        let mut command = app.update(Event::DeckMoved(Ok(response)), &mut model);

        let events: Vec<Event> = command.events().collect();
        assert!(
            events.iter().any(|e| matches!(e, Event::DecksRequested)),
            "should re-fetch decks, got {events:?}"
        );
    }

    /// `DeckMoved(Err)` surfaces the error on `decks_error`.
    #[test]
    fn deck_moved_error_surfaces() {
        let mut model = authenticated_model();
        let err = crux_http::testing::rejection::<DeckResponse>(400, "cycle").unwrap_err();
        let _ = update(Event::DeckMoved(Err(err)), &mut model);
        assert!(model.decks_error.is_some());
        assert!(Anjuman.view(&model).decks_error.is_some());
    }

    /// `DeckDetailRequested` emits `GET /decks/{id}` with the bearer header.
    #[test]
    fn deck_detail_requested_emits_get() {
        let mut model = authenticated_model();
        let effects = update(Event::DeckDetailRequested { deck_id: 7 }, &mut model);

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "GET");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/decks/7"
                );
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `DeckDetailResult(Ok)` populates the view's owner + collaborators + classes.
    #[test]
    fn deck_detail_result_populates_view() {
        let mut model = authenticated_model();
        let response = ResponseBuilder::ok().body(deck_detail(7)).build();
        let _ = update(Event::DeckDetailResult(Ok(response)), &mut model);

        let vm = Anjuman.view(&model);
        let detail = vm.deck_detail.expect("deck_detail");
        assert_eq!(detail.owner_user_id, 1);
        assert_eq!(detail.collaborators.len(), 1);
        assert_eq!(detail.collaborators[0].email, "c@b.c");
        assert_eq!(detail.classes.len(), 1);
        assert_eq!(detail.classes[0].name, "Bio class");
    }

    /// `DeckShare` emits `POST /decks/{id}/share` with a `ShareDeck` body.
    #[test]
    fn deck_share_emits_post_with_body() {
        let mut model = authenticated_model();
        let effects = update(
            Event::DeckShare {
                deck_id: 7,
                user_id: 2,
            },
            &mut model,
        );

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "POST");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/decks/7/share"
                );
                let body: ShareDeck =
                    serde_json::from_slice(&req.operation.body).expect("body is JSON");
                assert_eq!(body.user_id, 2);
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `DeckShared(Ok)` re-fetches the deck detail.
    #[test]
    fn deck_shared_refreshes_detail() {
        let mut model = authenticated_model();
        model.deck_detail = Some(deck_detail(7));

        let app = Anjuman::default();
        let response = ResponseBuilder::ok().body(collaborator(3, "d@b.c")).build();
        let mut command = app.update(Event::DeckShared(Ok(response)), &mut model);

        let events: Vec<Event> = command.events().collect();
        assert!(
            events.iter().any(|e| matches!(e, Event::DeckDetailRequested { .. })),
            "should re-fetch detail, got {events:?}"
        );
    }

    /// `DeckUnshare` emits `DELETE /decks/{id}/share/{user_id}`.
    #[test]
    fn deck_unshare_emits_delete() {
        let mut model = authenticated_model();
        let effects = update(
            Event::DeckUnshare {
                deck_id: 7,
                user_id: 2,
            },
            &mut model,
        );

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "DELETE");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/decks/7/share/2"
                );
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `DeckTransferOwner` emits `PATCH /decks/{id}/owner` with a `TransferOwner` body.
    #[test]
    fn deck_transfer_owner_emits_patch_with_body() {
        let mut model = authenticated_model();
        let effects = update(
            Event::DeckTransferOwner {
                deck_id: 7,
                user_id: 2,
            },
            &mut model,
        );

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "PATCH");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/decks/7/owner"
                );
                let body: TransferOwner =
                    serde_json::from_slice(&req.operation.body).expect("body is JSON");
                assert_eq!(body.user_id, 2);
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `DeckOwnerTransferred(Ok)` re-fetches detail + deck list.
    #[test]
    fn deck_owner_transferred_refreshes() {
        let mut model = authenticated_model();
        model.deck_detail = Some(deck_detail(7));

        let app = Anjuman::default();
        let response = ResponseBuilder::ok().body(deck(7, "Biology 101")).build();
        let mut command = app.update(Event::DeckOwnerTransferred(Ok(response)), &mut model);

        let events: Vec<Event> = command.events().collect();
        assert!(
            events.iter().any(|e| matches!(e, Event::DeckDetailRequested { .. })),
            "should re-fetch detail, got {events:?}"
        );
        assert!(
            events.iter().any(|e| matches!(e, Event::DecksRequested)),
            "should re-fetch decks, got {events:?}"
        );
    }

    /// `AddDeckToClass` emits `POST /decks/{id}/classes` with a `AddDeckToClass` body.
    #[test]
    fn add_deck_to_class_emits_post_with_body() {
        let mut model = authenticated_model();
        let effects = update(
            Event::AddDeckToClass {
                deck_id: 7,
                class_id: 5,
            },
            &mut model,
        );

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "POST");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/decks/7/classes"
                );
                let body: AddDeckToClass =
                    serde_json::from_slice(&req.operation.body).expect("body is JSON");
                assert_eq!(body.class_id, 5);
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `RemoveDeckFromClass` emits `DELETE /decks/{id}/classes/{class_id}`.
    #[test]
    fn remove_deck_from_class_emits_delete() {
        let mut model = authenticated_model();
        let effects = update(
            Event::RemoveDeckFromClass {
                deck_id: 7,
                class_id: 5,
            },
            &mut model,
        );

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "DELETE");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/decks/7/classes/5"
                );
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `DeckClassAdded(Ok)` re-fetches the deck detail.
    #[test]
    fn deck_class_added_refreshes_deck_detail() {
        let mut model = authenticated_model();
        model.deck_detail = Some(deck_detail(7));

        let app = Anjuman::default();
        let response = ResponseBuilder::ok()
            .body(MessageResponse {
                message: "Deck added to class".to_string(),
            })
            .build();
        let mut command = app.update(Event::DeckClassAdded(Ok(response)), &mut model);

        let events: Vec<Event> = command.events().collect();
        assert!(
            events.iter().any(|e| matches!(e, Event::DeckDetailRequested { .. })),
            "should re-fetch detail, got {events:?}"
        );
    }

    /// `DeckClassRemoved(Ok)` re-fetches the deck detail.
    #[test]
    fn deck_class_removed_refreshes_deck_detail() {
        let mut model = authenticated_model();
        model.deck_detail = Some(deck_detail(7));

        let app = Anjuman::default();
        let response = ResponseBuilder::ok()
            .body(MessageResponse {
                message: "Deck removed from class".to_string(),
            })
            .build();
        let mut command = app.update(Event::DeckClassRemoved(Ok(response)), &mut model);

        let events: Vec<Event> = command.events().collect();
        assert!(
            events.iter().any(|e| matches!(e, Event::DeckDetailRequested { .. })),
            "should re-fetch detail, got {events:?}"
        );
    }

    /// `UsersSearchRequested` emits `GET /users/search?q=…` with the bearer header.
    #[test]
    fn users_search_requested_emits_get() {
        let mut model = authenticated_model();
        let effects = update(
            Event::UsersSearchRequested {
                q: "ada".to_string(),
            },
            &mut model,
        );

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "GET");
                let url = req.operation.url.to_string();
                assert!(url.starts_with("http://127.0.0.1:3000/users/search"), "url = {url}");
                assert!(url.contains("q=ada"), "url = {url}");
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `UsersSearchResult(Ok)` populates the picker list (id + name + email).
    #[test]
    fn users_search_result_populates_view() {
        let mut model = authenticated_model();
        let response = ResponseBuilder::ok()
            .body(vec![search_result(2, "c@b.c")])
            .build();
        let _ = update(Event::UsersSearchResult(Ok(response)), &mut model);

        let vm = Anjuman.view(&model);
        assert_eq!(vm.user_search.len(), 1);
        assert_eq!(vm.user_search[0].id, 2);
        assert_eq!(vm.user_search[0].email, "c@b.c");
    }

    /// A canned deck list populates the model and is exposed in the view.
    #[test]
    fn decks_result_populates_model_and_view() {
        let mut model = authenticated_model();
        let response = ResponseBuilder::ok().body(vec![deck(1, "Spanish"), deck(2, "Maths")]).build();
        let _ = update(Event::DecksResult(Ok(response)), &mut model);

        assert_eq!(model.decks.len(), 2);
        assert_eq!(model.decks[0].title, "Spanish");

        let vm = Anjuman.view(&model);
        assert_eq!(vm.decks.len(), 2);
        let spanish = &vm.decks[0];
        assert_eq!(spanish.title, "Spanish");
        assert_eq!(spanish.new_count, 3);
        assert_eq!(spanish.review_count, 5);
        assert_eq!(spanish.total_count, 9);
    }

    /// `decks_loaded` flips from `false` (in flight) to `true` once a
    /// `DecksResult` settles — success **or** error — and is reset on `Logout`,
    /// so the shell can distinguish "still loading" from "loaded, but zero decks".
    #[test]
    fn decks_loaded_flips_on_result_and_resets_on_logout() {
        // Fresh request clears the flag (in flight).
        let mut model = authenticated_model();
        model.decks_loaded = true;
        let _ = update(Event::DecksRequested, &mut model);
        assert!(!model.decks_loaded, "in-flight request should clear decks_loaded");

        // Ok result settles it true.
        let ok = ResponseBuilder::ok().body(vec![deck(1, "Spanish")]).build();
        let _ = update(Event::DecksResult(Ok(ok)), &mut model);
        assert!(model.decks_loaded);
        assert!(Anjuman.view(&model).decks_loaded);

        // An error result *also* settles it true (a settled failure is not "loading").
        let err = crux_http::testing::rejection::<Vec<DeckResponse>>(500, "boom").unwrap_err();
        let _ = update(Event::DecksResult(Err(err)), &mut model);
        assert!(model.decks_loaded);
        assert!(Anjuman.view(&model).decks_loaded);

        // Logout resets it.
        let _ = update(Event::Logout, &mut model);
        assert!(!model.decks_loaded);
    }

    /// Nested decks are exposed as a tree (children under their parent); an
    /// orphan whose parent is absent surfaces at the root.
    #[test]
    fn decks_result_builds_nested_tree() {
        let mut model = authenticated_model();
        let response = ResponseBuilder::ok()
            .body(vec![
                deck(1, "Spanish"),
                deck_with_parent(2, "Spanish::Verbs", Some(1)),
                deck(3, "Maths"),
                deck_with_parent(9, "Orphan", Some(99)), // parent 99 not in list
            ])
            .build();
        let _ = update(Event::DecksResult(Ok(response)), &mut model);

        let vm = Anjuman.view(&model);

        // Roots are the two parent decks plus the orphan, in input order.
        assert_eq!(vm.decks.len(), 3);
        assert_eq!(vm.decks[0].title, "Spanish");
        assert_eq!(vm.decks[1].title, "Maths");
        assert_eq!(vm.decks[2].title, "Orphan");

        // Spanish has its subdeck nested.
        assert_eq!(vm.decks[0].children.len(), 1);
        assert_eq!(vm.decks[0].children[0].title, "Spanish::Verbs");
    }

    /// A canned counts response merges per-deck counts into the loaded list.
    #[test]
    fn counts_result_merges_into_loaded_decks() {
        let mut model = authenticated_model();
        model.decks = vec![deck(1, "Spanish")];

        let counts = DeckCountsResponse {
            decks: vec![DeckCounts {
                deck_id: 1,
                new_count: 12,
                learning_count: 4,
                review_count: 20,
                relearning_count: 2,
                total_count: 38,
            }],
        };
        let response = ResponseBuilder::ok().body(counts).build();
        let _ = update(Event::DecksCountsResult(Ok(response)), &mut model);

        assert_eq!(model.decks[0].new_count, Some(12));
        assert_eq!(model.decks[0].review_count, Some(20));

        // And the view reflects the merged counts.
        let vm = Anjuman.view(&model);
        assert_eq!(vm.decks[0].new_count, 12);
        assert_eq!(vm.decks[0].total_count, 38);
    }

    /// A decks rejection surfaces an error (on the model and in the view)
    /// without crashing.
    #[test]
    fn decks_rejection_sets_error() {
        let mut model = authenticated_model();
        let err = crux_http::testing::rejection::<Vec<DeckResponse>>(500, "boom").unwrap_err();
        let effects = update(Event::DecksResult(Err(err)), &mut model);

        assert!(model.decks_error.is_some());
        assert!(effects.iter().any(|e| matches!(e, Effect::Render(_))));

        let vm = Anjuman.view(&model);
        assert!(vm.decks_error.is_some());
    }

    /// Logout clears the deck list.
    #[test]
    fn logout_clears_decks() {
        let mut model = authenticated_model();
        model.decks = vec![deck(1, "Spanish")];
        let _ = update(Event::Logout, &mut model);
        assert!(model.decks.is_empty());
        assert!(model.selected_deck.is_none(), "logout clears selection");
    }

    // --------------------------------------------------------------------
    // US-9.5 routing — core-owned top-level route
    // --------------------------------------------------------------------

    /// The route defaults to the deck list (fresh model + unauthenticated).
    #[test]
    fn route_defaults_to_deck_list() {
        let model = Model::default();
        assert_eq!(model.route, CurrentRoute::DeckList);
        assert_eq!(Anjuman.view(&model).route, CurrentRoute::DeckList);
    }

    /// `ShowCards` clears an open deck and sets the route to `Cards`.
    #[test]
    fn show_cards_sets_route_and_clears_deck() {
        let mut model = authenticated_model();
        model.decks = vec![deck(1, "Spanish")];
        model.selected_deck = Some(find_deck(&model.decks.clone(), 1).unwrap());
        model.selected_deck_view = DeckView::Study;

        let _ = update(Event::ShowCards, &mut model);
        assert_eq!(model.route, CurrentRoute::Cards);
        assert!(model.selected_deck.is_none(), "top-level nav clears the open deck");
    }

    /// `ShowNotes` sets the routes to `Notes` and clears the open deck.
    #[test]
    fn show_notes_sets_route_and_clears_deck() {
        let mut model = authenticated_model();
        model.decks = vec![deck(1, "Spanish")];
        model.selected_deck = Some(find_deck(&model.decks.clone(), 1).unwrap());

        let _ = update(Event::ShowNotes, &mut model);
        assert_eq!(model.route, CurrentRoute::Notes);
        assert!(model.selected_deck.is_none());
    }

    /// `OpenDeck` sets `route = Study`; `OpenDeckOptions` sets `DeckOptions`;
    /// `CloseDeck`/`ShowDeckList` set `DeckList`.
    #[test]
    fn deck_open_and_close_set_route() {
        let mut model = authenticated_model();
        model.decks = vec![deck(1, "Spanish")];

        let _ = update(Event::OpenDeck { deck_id: 1 }, &mut model);
        assert_eq!(model.route, CurrentRoute::Study);

        let _ = update(Event::OpenDeckOptions { deck_id: 1 }, &mut model);
        assert_eq!(model.route, CurrentRoute::DeckOptions);

        let _ = update(Event::CloseDeck, &mut model);
        assert_eq!(model.route, CurrentRoute::DeckList);
    }


    // --------------------------------------------------------------------
    // US-4.4 — open a deck (study entry)
    // --------------------------------------------------------------------

    /// `OpenDeck` records the selection and exposes it in the view.
    #[test]
    fn open_deck_records_selection() {
        let mut model = authenticated_model();
        model.decks = vec![deck(1, "Spanish"), deck(2, "Maths")];

        let effects = update(Event::OpenDeck { deck_id: 2 }, &mut model);
        assert!(effects.iter().any(|e| matches!(e, Effect::Render(_))));

        let selected = model.selected_deck.clone().expect("selected");
        assert_eq!(selected.id, 2);
        assert_eq!(selected.title, "Maths");

        let vm = Anjuman.view(&model);
        assert_eq!(vm.selected_deck.as_ref().map(|d| d.title.clone()), Some("Maths".to_string()));
    }

    /// Opening an unknown deck is a no-op (no selection, no crash).
    #[test]
    fn open_deck_unknown_id_is_noop() {
        let mut model = authenticated_model();
        model.decks = vec![deck(1, "Spanish")];

        let _ = update(Event::OpenDeck { deck_id: 999 }, &mut model);
        assert!(model.selected_deck.is_none());
    }

    /// The selection carries the `studyable` flag from the wire, so the shell
    /// can gate the study affordance on a context-only ancestor (US-2.19).
    #[test]
    fn open_deck_carries_studyable() {
        let mut model = authenticated_model();
        let mut parent = deck(1, "Biology 101");
        parent.studyable = false;
        model.decks = vec![parent];

        let _ = update(Event::OpenDeck { deck_id: 1 }, &mut model);
        let selected = model.selected_deck.clone().expect("selected");
        assert!(!selected.studyable);
    }

    // --------------------------------------------------------------------
    // US-4.11 (sub-route) — core-owned deck view (Study vs Options)
    // --------------------------------------------------------------------

    /// `selected_deck_view` defaults to `Study` (a fresh model, and unauthenticated).
    #[test]
    fn selected_deck_view_defaults_to_study() {
        let model = Model::default();
        assert_eq!(model.selected_deck_view, DeckView::Study);
        assert_eq!(Anjuman.view(&model).selected_deck_view, DeckView::Study);
    }

    /// `OpenDeck` records the selection and lands on the Study sub-view.
    #[test]
    fn open_deck_with_view_records_selected_deck_view() {
        let mut model = authenticated_model();
        model.decks = vec![deck(1, "Spanish")];

        // Study (OpenDeck) -> Study view.
        let _ = update(Event::OpenDeck { deck_id: 1 }, &mut model);
        assert_eq!(model.selected_deck_view, DeckView::Study);

        // Options (OpenDeckOptions) -> Options view.
        let _ = update(Event::OpenDeckOptions { deck_id: 1 }, &mut model);
        assert_eq!(model.selected_deck_view, DeckView::Options);
        let vm = Anjuman.view(&model);
        assert_eq!(vm.selected_deck_view, DeckView::Options);
    }

    /// Opening into Options fetches the deck-options preset; opening into Study
    /// chains the study-start (both chain their sub-view's request).
    #[test]
    fn open_deck_chains_the_correct_view_request() {
        // Options -> DeckOptionsRequested (chained; the preset fetch is covered
        // by the deck_options_requested_* tests). We assert the view reflects
        // Options and that OpenDeckOptions selects the deck.
        let mut model = authenticated_model();
        model.decks = vec![deck(1, "Spanish")];
        let _ = update(Event::OpenDeckOptions { deck_id: 1 }, &mut model);
        assert!(model.selected_deck.is_some());
        assert_eq!(model.selected_deck_view, DeckView::Options);
    }

    /// `CloseDeck` clears the selection and resets `selected_deck_view` to Study,
    /// so re-opening always starts on Study (unless opened into Options).
    #[test]
    fn close_deck_resets_selected_deck_view() {
        let mut model = authenticated_model();
        model.decks = vec![deck(1, "Spanish")];
        // Open into Options, then close.
        let _ = update(Event::OpenDeckOptions { deck_id: 1 }, &mut model);
        assert_eq!(model.selected_deck_view, DeckView::Options);

        let _ = update(Event::CloseDeck, &mut model);
        assert!(model.selected_deck.is_none());
        assert_eq!(model.selected_deck_view, DeckView::Study);
    }

    // --------------------------------------------------------------------
    // US-4.5 — study session (single-card loop)
    // --------------------------------------------------------------------

    use anjuman_contracts::study::StudyAdvance;

    fn study_card(card_id: i64) -> StudyCard {
        StudyCard {
            card_id,
            note_id: 1,
            front: "front".to_string(),
            back: "back".to_string(),
            styling: "body { color: black; }".to_string(),
            state: "new".to_string(),
            due_at: None,
            stability: 0.0,
            difficulty: 0.0,
            reps: 0,
            lapses: 0,
            leech: false,
            flag: 0,
            suspended: false,
            buried_at: None,
            bury_reason: None,
            step_index: 0,
            predicted_interval: None,
        }
    }

    fn study_advance(next_card: Option<StudyCard>) -> StudyAdvance {
        StudyAdvance {
            next_card,
            reviewed_card: None,
            counts: StudyCounts {
                new_count: 3,
                learning_count: 1,
                review_count: 5,
                relearning_count: 0,
            },
            deck_id: 1,
            deck_title: "Spanish".to_string(),
        }
    }

    /// A model with a selected deck ready to study (US-4.4 already ran).
    fn study_ready_model() -> Model {
        let mut model = authenticated_model();
        model.decks = vec![deck(1, "Spanish")];
        model.selected_deck = Some(find_deck(&model.decks.clone(), 1).expect("deck 1"));
        model
    }

    fn card_mod_response() -> CardModResponse {
        CardModResponse {
            card_id: 42,
            suspended: false,
            buried_at: Some(chrono::Utc::now()),
            bury_reason: Some("user_card".to_string()),
            due_at: None,
            state: "review".to_string(),
        }
    }

    fn note_mod_response() -> NoteModResponse {
        NoteModResponse {
            note_id: 1,
            cards_affected: 1,
            card_ids: vec![42],
            suspended: false,
            buried_at: Some(chrono::Utc::now()),
            bury_reason: Some("user_note".to_string()),
        }
    }

    fn flag_response(flag: i64) -> FlagResponse {
        FlagResponse { card_id: 42, flag }
    }

    /// `StartStudy` emits `GET /decks/{id}/study` with the bearer header.
    #[test]
    fn start_study_emits_get_with_bearer() {
        let mut model = study_ready_model();
        let effects = update(Event::StartStudy, &mut model);

        assert!(model.busy, "study fetch sets busy");
        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "GET");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/decks/1/study"
                );
                let auth = req
                    .operation
                    .headers
                    .iter()
                    .find(|h| h.name.eq_ignore_ascii_case("authorization"))
                    .expect("authorization header");
                assert_eq!(auth.value, "Bearer jwt-token");
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `StartStudy` sets `busy`, and every completion arm clears it — so the
    /// shell can distinguish "fetching" from "nothing due".
    #[test]
    fn study_sets_and_clears_busy() {
        // Start sets busy.
        let mut model = study_ready_model();
        let _ = update(Event::StartStudy, &mut model);
        assert!(model.busy);

        // StudyStarted(Ok) clears it.
        let response = ResponseBuilder::ok().body(study_advance(None)).build();
        let _ = update(Event::StudyStarted(Ok(response)), &mut model);
        assert!(!model.busy);

        // StudyStarted(Err) clears it.
        let mut err_model = study_ready_model();
        let _ = update(Event::StartStudy, &mut err_model);
        assert!(err_model.busy);
        let err = crux_http::testing::rejection::<StudyAdvance>(500, "boom").unwrap_err();
        let _ = update(Event::StudyStarted(Err(err)), &mut err_model);
        assert!(!err_model.busy);

        // StudyAdvanced(Ok/Err) clear it too (they run after an answer, where
        // busy may already be false — the clear is idempotent).
        let mut ans = study_ready_model();
        ans.current_card = Some(study_card(42));
        let adv_ok = ResponseBuilder::ok().body(study_advance(Some(study_card(43)))).build();
        let _ = update(Event::StudyAdvanced(Ok(adv_ok)), &mut ans);
        assert!(!ans.busy);

        let mut ans_err = study_ready_model();
        ans_err.current_card = Some(study_card(42));
        let e = crux_http::testing::rejection::<StudyAdvance>(500, "boom").unwrap_err();
        let _ = update(Event::StudyAdvanced(Err(e)), &mut ans_err);
        assert!(!ans_err.busy);
    }

    /// `Answer` emits `POST /decks/{id}/study` with a `StudyAdvanceBody` carrying
    /// the current card id + rating.
    #[test]
    fn answer_emits_post_with_body() {
        let mut model = study_ready_model();
        model.current_card = Some(study_card(42));

        let effects = update(Event::Answer { rating: 3 }, &mut model);

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "POST");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/decks/1/study"
                );
                let body: StudyAdvanceBody =
                    serde_json::from_slice(&req.operation.body).expect("body is JSON");
                assert_eq!(body.card_id, 42);
                assert_eq!(body.rating, 3);
                assert_eq!(body.response_time_ms, None);
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// A study response populates `current_card` + `counts` (and the view).
    #[test]
    fn study_populates_current_card() {
        let mut model = study_ready_model();
        let response = ResponseBuilder::ok()
            .body(study_advance(Some(study_card(7))))
            .build();
        let _ = update(Event::StudyStarted(Ok(response)), &mut model);

        let card = model.current_card.as_ref().expect("current card");
        assert_eq!(card.card_id, 7);
        assert_eq!(model.counts.new_count, 3);
        assert!(model.study_error.is_none());

        let vm = Anjuman.view(&model);
        assert_eq!(vm.current_card.as_ref().map(|c| c.card_id), Some(7));
        assert_eq!(vm.counts.review_count, 5);
    }

    /// `StudyStarted(Ok)` sets the study-screen counts and re-fetches
    /// authoritative per-deck counts (`DecksCountsRequested`), so the child
    /// subdecks that fed the parent session also update.
    #[test]
    fn study_started_refreshes_deck_counts() {
        let mut model = study_ready_model();

        let mut advance = study_advance(Some(study_card(7)));
        advance.counts = StudyCounts {
            new_count: 2,
            learning_count: 3,
            review_count: 4,
            relearning_count: 1,
        };
        let app = Anjuman::default();
        let response = ResponseBuilder::ok().body(advance).build();
        let mut command = app.update(Event::StudyStarted(Ok(response)), &mut model);

        // Study-screen counts are authoritative for the in-flight session.
        assert_eq!(model.counts.review_count, 4);
        // The deck list is re-fetched (not write-through folded).
        let events: Vec<Event> = command.events().collect();
        assert!(
            events.iter().any(|e| matches!(e, Event::DecksCountsRequested)),
            "should re-fetch deck counts, got {events:?}"
        );
    }

    /// `StudyAdvanced(Ok)` (after answering) also re-fetches deck counts.
    #[test]
    fn study_advanced_refreshes_deck_counts() {
        let mut model = study_ready_model();
        model.current_card = Some(study_card(42));

        let advance = study_advance(Some(study_card(43)));
        let app = Anjuman::default();
        let response = ResponseBuilder::ok().body(advance).build();
        let mut command = app.update(Event::StudyAdvanced(Ok(response)), &mut model);

        let events: Vec<Event> = command.events().collect();
        assert!(
            events.iter().any(|e| matches!(e, Event::DecksCountsRequested)),
            "should re-fetch deck counts, got {events:?}"
        );
    }

    /// `StudyFrameRequested` GETs the server-built frame for the given
    /// side/night/dark-style.
    #[test]
    fn study_frame_requested_emits_get() {
        let mut model = authenticated_model();
        let effects = update(
            Event::StudyFrameRequested {
                card_id: 42,
                side: "back".to_string(),
                night: true,
                card_dark_style: "ankidroid".to_string(),
            },
            &mut model,
        );
        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "GET");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/cards/42/frame?side=back&night=true&card_dark_style=ankidroid"
                );
                let auth = req
                    .operation
                    .headers
                    .iter()
                    .find(|h| h.name.eq_ignore_ascii_case("authorization"))
                    .expect("authorization header present");
                assert_eq!(auth.value, "Bearer jwt-token");
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// An unknown side is coerced to `front` (no query injection), and an empty
    /// dark style defaults to `anki`.
    #[test]
    fn study_frame_requested_coerces_unknown_side() {
        let mut model = authenticated_model();
        let effects = update(
            Event::StudyFrameRequested {
                card_id: 7,
                side: "back&x=y".to_string(),
                night: false,
                card_dark_style: String::new(),
            },
            &mut model,
        );
        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/cards/7/frame?side=front&night=false&card_dark_style=anki"
                );
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// An unrecognized dark style is coerced to `anki` (no query injection).
    #[test]
    fn study_frame_requested_defaults_unknown_style_to_anki() {
        let mut model = authenticated_model();
        let effects = update(
            Event::StudyFrameRequested {
                card_id: 9,
                side: "front".to_string(),
                night: true,
                card_dark_style: "bogus&x=1".to_string(),
            },
            &mut model,
        );
        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/cards/9/frame?side=front&night=true&card_dark_style=anki"
                );
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// The chrome-matching `anjuman` style passes through (not collapsed to anki)
    /// and is kept in the pending key so the echoed frame matches.
    #[test]
    fn study_frame_requested_passes_anjuman_style() {
        let mut model = authenticated_model();
        let effects = update(
            Event::StudyFrameRequested {
                card_id: 11,
                side: "front".to_string(),
                night: true,
                card_dark_style: "anjuman".to_string(),
            },
            &mut model,
        );
        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/cards/11/frame?side=front&night=true&card_dark_style=anjuman"
                );
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
        assert_eq!(
            model.pending_frame,
            Some((11, "front".to_string(), true, "anjuman".to_string()))
        );
    }

    /// `StudyFrameDone(Ok)` stores the frame (when it matches the pending
    /// request) and the view mirrors it, including the identity key.
    #[test]
    fn study_frame_done_populates_view() {
        let mut model = authenticated_model();
        let _ = update(
            Event::StudyFrameRequested {
                card_id: 42,
                side: "back".to_string(),
                night: true,
                card_dark_style: "ankidroid".to_string(),
            },
            &mut model,
        );
        let frame = CardFrame {
            srcdoc: "<!doctype html><html></html>".to_string(),
            sandbox: "allow-scripts".to_string(),
            card_id: 42,
            side: "back".to_string(),
            night: true,
            card_dark_style: "ankidroid".to_string(),
        };
        let app = Anjuman::default();
        let response = ResponseBuilder::ok().body(frame).build();
        let _ = app.update(Event::StudyFrameDone(Ok(response)), &mut model);

        let view = Anjuman.view(&model);
        let vf = view.study_frame.expect("view exposes study frame");
        assert_eq!(vf.sandbox, "allow-scripts");
        assert!(vf.srcdoc.starts_with("<!doctype html>"));
        assert_eq!(vf.card_id, 42);
        assert_eq!(vf.side, "back");
        assert!(vf.night);
        assert_eq!(vf.card_dark_style, "ankidroid");
    }

    /// A late response for a superseded request is dropped (identity key).
    #[test]
    fn study_frame_done_drops_stale_response() {
        let mut model = authenticated_model();
        // Pending request is (42, front, false, anki)…
        let _ = update(
            Event::StudyFrameRequested {
                card_id: 42,
                side: "front".to_string(),
                night: false,
                card_dark_style: "anki".to_string(),
            },
            &mut model,
        );
        // …but a response for (42, back, true, anki) arrives (fast reveal toggle).
        let stale = CardFrame {
            srcdoc: "<html>back</html>".to_string(),
            sandbox: "allow-scripts".to_string(),
            card_id: 42,
            side: "back".to_string(),
            night: true,
            card_dark_style: "anki".to_string(),
        };
        let app = Anjuman::default();
        let response = ResponseBuilder::ok().body(stale).build();
        let _ = app.update(Event::StudyFrameDone(Ok(response)), &mut model);

        assert!(
            model.study_frame.is_none(),
            "a stale frame must not be shown"
        );
    }

    /// A response for the same card/side/night but a *different* card dark style
    /// is stale (the user switched style); it is dropped.
    #[test]
    fn study_frame_done_drops_stale_style() {
        let mut model = authenticated_model();
        let _ = update(
            Event::StudyFrameRequested {
                card_id: 42,
                side: "back".to_string(),
                night: true,
                card_dark_style: "anki".to_string(),
            },
            &mut model,
        );
        let stale = CardFrame {
            srcdoc: "<html>ankidroid back</html>".to_string(),
            sandbox: "allow-scripts".to_string(),
            card_id: 42,
            side: "back".to_string(),
            night: true,
            card_dark_style: "ankidroid".to_string(),
        };
        let app = Anjuman::default();
        let response = ResponseBuilder::ok().body(stale).build();
        let _ = app.update(Event::StudyFrameDone(Ok(response)), &mut model);

        assert!(
            model.study_frame.is_none(),
            "a frame with a superseded style must not be shown"
        );
    }

    /// `StudyFrameDone(Err)` surfaces `study_frame_error` while a request is pending.
    #[test]
    fn study_frame_done_error_surfaces() {
        let mut model = authenticated_model();
        let _ = update(
            Event::StudyFrameRequested {
                card_id: 1,
                side: "front".to_string(),
                night: false,
                card_dark_style: "anki".to_string(),
            },
            &mut model,
        );
        let err = crux_http::testing::rejection::<CardFrame>(403, "forbidden").unwrap_err();
        let _ = update(Event::StudyFrameDone(Err(err)), &mut model);
        assert!(model.study_frame_error.is_some());
        assert!(Anjuman.view(&model).study_frame_error.is_some());
    }

    /// Advancing to the next card clears a previously loaded frame.
    #[test]
    fn study_advanced_clears_study_frame() {
        let mut model = study_ready_model();
        model.current_card = Some(study_card(42));
        model.study_frame = Some(CardFrame {
            srcdoc: "old".to_string(),
            sandbox: "allow-scripts".to_string(),
            card_id: 42,
            side: "front".to_string(),
            night: false,
            card_dark_style: "anki".to_string(),
        });

        let advance = study_advance(Some(study_card(43)));
        let app = Anjuman::default();
        let response = ResponseBuilder::ok().body(advance).build();
        let _ = app.update(Event::StudyAdvanced(Ok(response)), &mut model);

        assert!(model.study_frame.is_none(), "advancing must clear the frame");
    }

    /// A study start/advance with no selected deck still requests fresh deck
    /// counts (defensive — study is normally only reachable with a selection).
    #[test]
    fn study_started_refreshes_counts_even_without_selection() {
        let mut model = authenticated_model(); // no selected_deck
        let advance = study_advance(Some(study_card(7)));
        let app = Anjuman::default();
        let response = ResponseBuilder::ok().body(advance).build();
        let mut command = app.update(Event::StudyStarted(Ok(response)), &mut model);

        assert_eq!(model.counts.new_count, 3);
        let events: Vec<Event> = command.events().collect();
        assert!(
            events.iter().any(|e| matches!(e, Event::DecksCountsRequested)),
            "should re-fetch deck counts, got {events:?}"
        );
    }

    /// `StudyCard.predicted_interval` (rating→seconds, string-keyed on the wire)
    /// is mapped into `StudyCardView` keyed by `i32` rating.
    #[test]
    fn study_maps_predicted_interval() {
        let mut model = study_ready_model();
        let mut card = study_card(7);
        card.predicted_interval = Some(
            [("1".to_string(), 60), ("2".to_string(), 600), ("3".to_string(), 1209600), ("4".to_string(), 2073600)]
                .into_iter()
                .collect(),
        );
        let response = ResponseBuilder::ok().body(study_advance(Some(card))).build();
        let _ = update(Event::StudyStarted(Ok(response)), &mut model);

        let vm = Anjuman.view(&model);
        let intervals = vm
            .current_card
            .as_ref()
            .and_then(|c| c.predicted_interval.as_ref())
            .expect("predicted_interval mapped into view");
        assert_eq!(intervals.get(&1), Some(&60));
        assert_eq!(intervals.get(&2), Some(&600));
        assert_eq!(intervals.get(&3), Some(&1209600));
        assert_eq!(intervals.get(&4), Some(&2073600));
    }

    /// `StudyCard.styling` is mapped into `StudyCardView.styling` so the shell
    /// can inject it into the card.
    #[test]
    fn study_maps_styling() {
        let mut model = study_ready_model();
        let mut card = study_card(7);
        card.styling = "body { color: red; }".to_string();
        let response = ResponseBuilder::ok().body(study_advance(Some(card))).build();
        let _ = update(Event::StudyStarted(Ok(response)), &mut model);

        let vm = Anjuman.view(&model);
        assert_eq!(
            vm.current_card.as_ref().map(|c| c.styling.as_str()),
            Some("body { color: red; }")
        );
    }

    /// A finished study session (`next_card: None`) exposes a "nothing due" state
    /// (empty `current_card` in the view), not a panic.
    #[test]
    fn study_finished_when_next_card_none() {
        let mut model = study_ready_model();
        let response = ResponseBuilder::ok().body(study_advance(None)).build();
        let _ = update(Event::StudyStarted(Ok(response)), &mut model);

        assert!(model.current_card.is_none());

        let vm = Anjuman.view(&model);
        assert!(vm.current_card.is_none(), "finished state has no current card");
    }

    /// Answering with an invalid rating (or with no current card) is ignored —
    /// no request is emitted.
    #[test]
    fn answer_invalid_rating_is_ignored() {
        let mut model = study_ready_model();
        model.current_card = Some(study_card(42));

        // Out-of-range rating.
        let effects = update(Event::Answer { rating: 5 }, &mut model);
        assert!(!effects.iter().any(|e| matches!(e, Effect::Http(_))));

        // No current card to answer.
        let mut empty = study_ready_model();
        let effects2 = update(Event::Answer { rating: 3 }, &mut empty);
        assert!(!effects2.iter().any(|e| matches!(e, Effect::Http(_))));
    }

    /// A study error (start or advance) surfaces in `study_error` and the view.
    #[test]
    fn study_error_surfaces() {
        let mut model = study_ready_model();
        let err = crux_http::testing::rejection::<StudyAdvance>(500, "boom").unwrap_err();
        let _ = update(Event::StudyStarted(Err(err)), &mut model);

        assert!(model.study_error.is_some());
        let vm = Anjuman.view(&model);
        assert!(vm.study_error.is_some());
    }

    /// Logout clears the in-flight study state.
    #[test]
    fn logout_clears_study_state() {
        let mut model = study_ready_model();
        model.current_card = Some(study_card(42));
        model.counts = StudyCounts {
            new_count: 9,
            ..Default::default()
        };
        let _ = update(Event::Logout, &mut model);
        assert!(model.current_card.is_none());
        assert_eq!(model.counts.new_count, 0);
    }

    /// `CloseDeck` clears the selection + study state but keeps auth + decks
    /// (back-navigation, distinct from `Logout`).
    #[test]
    fn close_deck_clears_selection_but_keeps_session() {
        let mut model = study_ready_model();
        model.current_card = Some(study_card(42));
        model.counts = StudyCounts {
            new_count: 9,
            ..Default::default()
        };
        model.study_error = Some("boom".to_string());

        let effects = update(Event::CloseDeck, &mut model);

        assert!(model.selected_deck.is_none(), "selection cleared");
        assert!(model.current_card.is_none(), "card cleared");
        assert_eq!(model.counts.new_count, 0, "counts reset");
        assert!(model.study_error.is_none(), "study error reset");
        // Auth + deck data are preserved (unlike Logout).
        assert!(matches!(model.auth, Auth::Authenticated { .. }));
        assert_eq!(model.decks.len(), 1);
        assert!(effects.iter().any(|e| matches!(e, Effect::Render(_))));
    }

    // --------------------------------------------------------------------
    // US-4.9 — deck-options settings screen (view a preset)
    // --------------------------------------------------------------------

    use anjuman_contracts::deck_options::DeckOptions;

    fn deck_options(id: i64, name: &str) -> DeckOptions {
        DeckOptions {
            id,
            school_id: 1,
            name: name.to_string(),
            learning_steps: vec![60, 600],
            relearning_steps: vec![600],
            desired_retention: 0.9,
            bury_new: false,
            bury_review: false,
            bury_interday: false,
            new_per_day: 20,
            review_per_day: 200,
            leech_threshold: 8,
            leech_action: anjuman_contracts::deck_options::LeechAction::SuspendCard,
            new_gather_order: anjuman_contracts::deck_options::NewGatherOrder::Deck,
            new_sort_order: anjuman_contracts::deck_options::NewSortOrder::CardTypeThenGathered,
            new_review_order: anjuman_contracts::deck_options::NewReviewOrder::Mix,
            interday_order: anjuman_contracts::deck_options::InterdayOrder::Mix,
            review_sort_order: anjuman_contracts::deck_options::ReviewSortOrder::DueThenRandom,
            show_on_screen_timer: false,
            stop_timer_on_answer: false,
            dont_play_audio_automatically: false,
            skip_question_when_replaying_answer: false,
            auto_advance_seconds_show_question: 0.0,
            auto_advance_seconds_show_answer: 0.0,
            auto_advance_wait_for_audio: true,
            auto_advance_question_action:
                anjuman_contracts::deck_options::AutoAdvanceQuestionAction::ShowAnswer,
            auto_advance_answer_action:
                anjuman_contracts::deck_options::AutoAdvanceAnswerAction::BuryCard,
            maximum_answer_seconds: 60,
            maximum_interval: 36500,
            easy_days: vec![anjuman_contracts::deck_options::EasyDayStrength::Normal; 7],
            insertion_order: anjuman_contracts::deck_options::InsertionOrder::Sequential,
            fsrs_parameters: vec![],
        }
    }

    /// `DeckOptionsRequested` resolves the deck's `options_id` and emits
    /// `GET /deck-options/{id}` with the bearer header.
    #[test]
    fn deck_options_requested_emits_get_with_bearer() {
        let mut model = authenticated_model();
        model.decks = vec![deck(1, "Spanish")]; // fixture has options_id: 0

        let effects = update(Event::DeckOptionsRequested { deck_id: 1 }, &mut model);

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "GET");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/deck-options/0"
                );
                let auth = req
                    .operation
                    .headers
                    .iter()
                    .find(|h| h.name.eq_ignore_ascii_case("authorization"))
                    .expect("authorization header");
                assert_eq!(auth.value, "Bearer jwt-token");
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// A deck with a concrete `options_id` (not the 0 default) targets that id.
    #[test]
    fn deck_options_requested_uses_effective_id() {
        let mut model = authenticated_model();
        let mut d = deck(1, "Spanish");
        d.options_id = 42;
        model.decks = vec![d];

        let effects = update(Event::DeckOptionsRequested { deck_id: 1 }, &mut model);
        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/deck-options/42"
                );
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// Requesting options for an unknown deck is a no-op (no request emitted).
    #[test]
    fn deck_options_requested_unknown_deck_is_noop() {
        let mut model = authenticated_model();
        model.decks = vec![deck(1, "Spanish")];

        let effects = update(Event::DeckOptionsRequested { deck_id: 999 }, &mut model);
        assert!(!effects.iter().any(|e| matches!(e, Effect::Http(_))));
    }

    /// A canned `DeckOptions` response populates the model and exposes its
    /// values in the view (enums mapped to their snake_case wire names).
    #[test]
    fn deck_options_result_populates_model_and_view() {
        let mut model = authenticated_model();
        let response = ResponseBuilder::ok()
            .body(deck_options(0, "Default"))
            .build();
        let _ = update(Event::DeckOptionsResult(Ok(response)), &mut model);

        assert!(model.deck_options_error.is_none());
        let vm = Anjuman.view(&model);
        let opts = vm.deck_options.as_ref().expect("deck options in view");
        assert_eq!(opts.name, "Default");
        assert_eq!(opts.new_per_day, 20);
        assert_eq!(opts.review_per_day, 200);
        assert_eq!(opts.learning_steps, vec![60, 600]);
        // Enums map to their serde snake_case names.
        assert_eq!(opts.new_gather_order, "deck");
        assert_eq!(opts.review_sort_order, "due_then_random");
        assert_eq!(opts.leech_action, "suspend_card");
        assert_eq!(
            opts.auto_advance_question_action,
            "show_answer"
        );
    }

    /// A deck-options rejection surfaces an error (model + view) without
    /// crashing.
    #[test]
    fn deck_options_rejection_sets_error() {
        let mut model = authenticated_model();
        let err = crux_http::testing::rejection::<DeckOptions>(500, "boom").unwrap_err();
        let _ = update(Event::DeckOptionsResult(Err(err)), &mut model);

        assert!(model.deck_options.is_none());
        assert!(model.deck_options_error.is_some());
        let vm = Anjuman.view(&model);
        assert!(vm.deck_options_error.is_some());
    }

    /// `CloseDeck` clears the fetched preset (back-navigation resets state).
    #[test]
    fn close_deck_clears_deck_options() {
        let mut model = authenticated_model();
        let response = ResponseBuilder::ok().body(deck_options(0, "Default")).build();
        let _ = update(Event::DeckOptionsResult(Ok(response)), &mut model);
        assert!(model.deck_options.is_some());

        let _ = update(Event::CloseDeck, &mut model);
        assert!(model.deck_options.is_none());
    }

    // --------------------------------------------------------------------
    // US-4.10 — deck-options settings screen (edit + save a preset)
    // --------------------------------------------------------------------

    /// A model with a preset already loaded (US-4.9 ran), ready to save edits.
    fn loaded_preset_model(id: i64) -> Model {
        let mut model = authenticated_model();
        let response = ResponseBuilder::ok().body(deck_options(id, "Default")).build();
        let _ = update(Event::DeckOptionsResult(Ok(response)), &mut model);
        model
    }

    /// `DeckOptionsSave` emits `PATCH /deck-options/{id}` with an
    /// `UpdateDeckOptions` body carrying only the changed (`Some`) fields.
    #[test]
    fn deck_options_save_emits_patch_with_body() {
        let mut model = loaded_preset_model(7);
        let edit = DeckOptionsEdit {
            new_per_day: Some(30),
            desired_retention: Some(0.85),
            ..DeckOptionsEdit::default()
        };

        let effects = update(Event::DeckOptionsSave(edit), &mut model);

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "PATCH");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/deck-options/7"
                );
                let body: UpdateDeckOptions =
                    serde_json::from_slice(&req.operation.body).expect("body is JSON");
                // Only the changed fields are present; unchanged are None.
                assert_eq!(body.new_per_day, Some(30));
                assert_eq!(body.desired_retention, Some(0.85));
                assert_eq!(body.review_per_day, None);
                assert_eq!(body.name, None);
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `DeckOptionsSave` with no loaded preset (or unauthenticated) is a no-op.
    #[test]
    fn deck_options_save_without_loaded_preset_is_noop() {
        let mut model = authenticated_model(); // no preset loaded
        let edit = DeckOptionsEdit {
            new_per_day: Some(30),
            ..DeckOptionsEdit::default()
        };
        let effects = update(Event::DeckOptionsSave(edit), &mut model);
        assert!(!effects.iter().any(|e| matches!(e, Effect::Http(_))));
    }

    /// A successful save updates the loaded preset; a rejection surfaces an
    /// error and keeps the previously-loaded preset (edited values not lost).
    #[test]
    fn deck_options_save_success_and_rejection() {
        // Success: the PATCH response replaces the loaded preset.
        let mut model = loaded_preset_model(7);
        let updated = ResponseBuilder::ok().body(deck_options(7, "Renamed")).build();
        let _ = update(Event::DeckOptionsSaved(Ok(updated)), &mut model);
        assert_eq!(model.deck_options.as_ref().map(|o| o.name.as_str()), Some("Renamed"));
        assert!(model.deck_options_error.is_none());

        // Rejection: error set, but the loaded preset is kept.
        let mut model2 = loaded_preset_model(7);
        let err = crux_http::testing::rejection::<DeckOptions>(500, "boom").unwrap_err();
        let _ = update(Event::DeckOptionsSaved(Err(err)), &mut model2);
        assert!(model2.deck_options_error.is_some());
        assert_eq!(model2.deck_options.as_ref().map(|o| o.id), Some(7), "preset kept on error");
    }

    /// Local validation rejects out-of-range values before any request is
    /// emitted (the error is surfaced on the model, not a failed save).
    #[test]
    fn deck_options_save_validates_ranges_before_emitting() {
        // new_per_day out of range (must be 0..=9999).
        let mut model = loaded_preset_model(7);
        let bad = DeckOptionsEdit {
            new_per_day: Some(10_000),
            ..DeckOptionsEdit::default()
        };
        let effects = update(Event::DeckOptionsSave(bad), &mut model);
        assert!(!effects.iter().any(|e| matches!(e, Effect::Http(_))));
        assert!(model.deck_options_error.is_some());

        // leech_threshold below min (must be 1..=9999).
        let mut model2 = loaded_preset_model(7);
        let bad2 = DeckOptionsEdit {
            leech_threshold: Some(0),
            ..DeckOptionsEdit::default()
        };
        let effects2 = update(Event::DeckOptionsSave(bad2), &mut model2);
        assert!(!effects2.iter().any(|e| matches!(e, Effect::Http(_))));
        assert!(model2.deck_options_error.is_some());

        // desired_retention out of range (must be 0.70..=0.99).
        let mut model3 = loaded_preset_model(7);
        let bad3 = DeckOptionsEdit {
            desired_retention: Some(0.5),
            ..DeckOptionsEdit::default()
        };
        let effects3 = update(Event::DeckOptionsSave(bad3), &mut model3);
        assert!(!effects3.iter().any(|e| matches!(e, Effect::Http(_))));
        assert!(model3.deck_options_error.is_some());

        // A valid value still emits the PATCH.
        let mut model4 = loaded_preset_model(7);
        let good = DeckOptionsEdit {
            new_per_day: Some(9999),
            ..DeckOptionsEdit::default()
        };
        let ok_effects = update(Event::DeckOptionsSave(good), &mut model4);
        assert!(ok_effects.iter().any(|e| matches!(e, Effect::Http(_))));
    }

    // --------------------------------------------------------------------
    // US-4.11 — assign a deck's preset
    // --------------------------------------------------------------------

    /// `DeckOptionsAssign` emits a `PATCH /decks/{id}/options` with a JSON
    /// `SetDeckOptions { options_id }` body + bearer header.
    #[test]
    fn deck_options_assign_emits_patch_with_body() {
        let mut model = authenticated_model();
        model.decks = vec![deck(1, "Spanish")];

        let effects = update(
            Event::DeckOptionsAssign {
                deck_id: 1,
                options_id: 42,
            },
            &mut model,
        );

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "PATCH");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/decks/1/options"
                );
                let body: SetDeckOptions =
                    serde_json::from_slice(&req.operation.body).expect("body is JSON");
                assert_eq!(body.options_id, 42);
                let auth = req
                    .operation
                    .headers
                    .iter()
                    .find(|h| h.name.eq_ignore_ascii_case("authorization"))
                    .expect("authorization header");
                assert_eq!(auth.value, "Bearer jwt-token");
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `DeckOptionsListRequested` emits `GET /deck-options` with the bearer
    /// header.
    #[test]
    fn deck_options_list_requested_emits_get() {
        let mut model = authenticated_model();
        let effects = update(Event::DeckOptionsListRequested, &mut model);

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "GET");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/deck-options"
                );
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// A canned preset list populates the model and is exposed in the view.
    #[test]
    fn deck_options_list_result_populates_view() {
        let mut model = authenticated_model();
        let response = ResponseBuilder::ok()
            .body(vec![deck_options(5, "Medical"), deck_options(6, "Language")])
            .build();
        let _ = update(Event::DeckOptionsListResult(Ok(response)), &mut model);

        assert!(model.presets_error.is_none());
        let vm = Anjuman.view(&model);
        assert_eq!(vm.presets.len(), 2);
        assert_eq!(vm.presets[0].id, 5);
        assert_eq!(vm.presets[0].name, "Medical");
        assert_eq!(vm.presets[1].name, "Language");
    }

    /// Assignment success updates the deck's effective `options_id` in the model
    /// and re-renders (the preset re-fetch is chained as a follow-up event).
    #[test]
    fn deck_options_assign_success_updates_deck_and_refetches() {
        let mut model = authenticated_model();
        model.decks = vec![deck(1, "Spanish")]; // options_id: 0

        // The server responds with the updated deck (now preset 42).
        let mut updated_deck = deck(1, "Spanish");
        updated_deck.options_id = 42;
        let response = ResponseBuilder::ok().body(updated_deck).build();
        let effects = update(Event::DeckOptionsAssigned(Ok(response)), &mut model);

        // The deck's effective options_id is now 42.
        assert_eq!(model.decks[0].options_id, 42);
        assert!(model.deck_options_error.is_none());
        // A render is emitted; the preset re-fetch is chained as a follow-up
        // event (`DeckOptionsRequested`), not an effect in this call.
        assert!(effects.iter().any(|e| matches!(e, Effect::Render(_))));
    }

    // --------------------------------------------------------------------
    // US-6.5a — tag list + tree in the client core
    // --------------------------------------------------------------------

    /// `TagsRequested` emits `GET /tags` with the bearer header.
    #[test]
    fn tags_requested_emits_get_with_bearer() {
        let mut model = authenticated_model();
        let effects = update(Event::TagsRequested, &mut model);

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "GET");
                assert_eq!(req.operation.url.as_str(), "http://127.0.0.1:3000/tags");
                let auth = req
                    .operation
                    .headers
                    .iter()
                    .find(|h| h.name.eq_ignore_ascii_case("authorization"))
                    .expect("authorization header");
                assert_eq!(auth.value, "Bearer jwt-token");
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `TagsRequested` while unauthenticated is a no-op render (no request).
    #[test]
    fn tags_requested_unauthenticated_is_noop() {
        let mut model = Model::default();
        let effects = update(Event::TagsRequested, &mut model);
        assert!(!effects.iter().any(|e| matches!(e, Effect::Http(_))));
    }

    /// `ClearUnusedTags` emits `DELETE /tags` with the bearer header.
    #[test]
    fn clear_unused_tags_emits_delete() {
        let mut model = authenticated_model();
        let effects = update(Event::ClearUnusedTags, &mut model);

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "DELETE");
                assert_eq!(req.operation.url.as_str(), "http://127.0.0.1:3000/tags");
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// A successful import DTO for `ImportDeckDone(Ok)` / view tests.
    fn import_response() -> anjuman_contracts::import::ImportDeckResponse {
        use anjuman_contracts::import::{
            ImportDeckResponse, ImportMediaRefsResponse, ImportNoteTypeResponse,
            ImportReportResponse, ImportSummaryResponse, ImportTokensResponse,
        };
        ImportDeckResponse {
            summary: ImportSummaryResponse {
                note_types: 2,
                decks: 3,
                notes: 2,
                cards: 3,
                media: 1,
                tags: 3,
            },
            report: ImportReportResponse {
                container: "collection.anki21".to_string(),
                notes: 2,
                cards: 3,
                revlog: 0,
                decks: 3,
                media_files: 1,
                media_bytes: 7,
                note_types: vec![ImportNoteTypeResponse {
                    name: "Basic".to_string(),
                    kind: "standard".to_string(),
                    field_count: 2,
                    template_count: 1,
                }],
                tokens: ImportTokensResponse {
                    fields: vec!["Front".to_string()],
                    special_fields: vec!["FrontSide".to_string()],
                    filters: vec!["cloze".to_string()],
                    conditionals: 0,
                    replacements: 0,
                },
                media_refs: ImportMediaRefsResponse {
                    images: 1,
                    sounds: 0,
                    latex: 0,
                    notes_with_images: 1,
                },
            },
        }
    }

    /// `ImportDeck` POSTs the raw package to `/import?filename=...` as an
    /// octet-stream body with the bearer token.
    #[test]
    fn import_deck_emits_post_with_raw_body() {
        let mut model = authenticated_model();
        let bytes = b"PK\x03\x04apkg".to_vec();
        let effects = update(
            Event::ImportDeck {
                filename: "my deck.apkg".to_string(),
                bytes: bytes.clone(),
            },
            &mut model,
        );

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "POST");
                let url = req.operation.url.as_str();
                assert!(
                    url.starts_with("http://127.0.0.1:3000/import?filename="),
                    "url: {url}"
                );
                assert!(!url.contains(' '), "filename must be percent-encoded: {url}");
                assert_eq!(req.operation.body, bytes, "raw package body");

                let auth = req
                    .operation
                    .headers
                    .iter()
                    .find(|h| h.name.eq_ignore_ascii_case("authorization"))
                    .expect("authorization header present");
                assert_eq!(auth.value, "Bearer jwt-token");

                let ct = req
                    .operation
                    .headers
                    .iter()
                    .find(|h| h.name.eq_ignore_ascii_case("content-type"))
                    .expect("content-type header present");
                assert_eq!(ct.value, "application/octet-stream");
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `ImportDeckDone(Ok)` stores the result, refreshes the deck list + counts,
    /// and the view mirrors the summary + report.
    #[test]
    fn import_deck_done_populates_result_and_refreshes() {
        let mut model = authenticated_model();
        let app = Anjuman::default();
        let response = ResponseBuilder::ok().body(import_response()).build();
        let mut command = app.update(Event::ImportDeckDone(Ok(response)), &mut model);

        let stored = model.import_result.as_ref().expect("import result stored");
        assert_eq!(stored.summary.notes, 2);
        assert_eq!(stored.report.container, "collection.anki21");

        let events: Vec<Event> = command.events().collect();
        assert!(
            events.iter().any(|e| matches!(e, Event::DecksRequested)),
            "should re-fetch decks, got {events:?}"
        );
        assert!(
            events.iter().any(|e| matches!(e, Event::DecksCountsRequested)),
            "should re-fetch deck counts, got {events:?}"
        );

        let view = Anjuman.view(&model);
        let view_result = view.import_result.expect("view exposes import result");
        assert_eq!(view_result.summary.cards, 3);
        assert_eq!(view_result.report.note_types.len(), 1);
        assert_eq!(view_result.report.note_types[0].kind, "standard");
    }

    /// `ImportDeckDone(Err)` surfaces the error on `import_error`.
    #[test]
    fn import_deck_done_error_surfaces() {
        let mut model = authenticated_model();
        let err = crux_http::testing::rejection::<ImportDeckResponse>(400, "bad package")
            .unwrap_err();
        let _ = update(Event::ImportDeckDone(Err(err)), &mut model);

        assert!(model.import_error.is_some());
        assert!(model.import_result.is_none());
        assert!(Anjuman.view(&model).import_error.is_some());
    }

    /// `ClearUnusedTagsDone(Ok)` re-fetches the distinct tag namespace.
    #[test]
    fn clear_unused_tags_done_refreshes_tags() {
        let mut model = authenticated_model();

        let app = Anjuman::default();
        let response = ResponseBuilder::ok()
            .body(MessageResponse {
                message: "Removed 3 unused tag(s)".to_string(),
            })
            .build();
        let mut command = app.update(Event::ClearUnusedTagsDone(Ok(response)), &mut model);

        let events: Vec<Event> = command.events().collect();
        assert!(
            events.iter().any(|e| matches!(e, Event::TagsRequested)),
            "should re-fetch tags, got {events:?}"
        );
    }

    /// `RenameTag` emits `PATCH /tags/{id}` with the `{ name }` body + bearer.
    #[test]
    fn rename_tag_emits_patch_with_body() {
        let mut model = authenticated_model();
        let effects = update(
            Event::RenameTag {
                tag_id: 42,
                name: "biology".to_string(),
            },
            &mut model,
        );

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "PATCH");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/tags/42"
                );
                let body: RenameTag =
                    serde_json::from_slice(&req.operation.body).expect("body is JSON");
                assert_eq!(body.name, "biology");
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `RenameTagDone(Ok)` re-fetches the tag namespace (`refresh_tags`).
    #[test]
    fn rename_tag_done_refreshes_tags() {
        let mut model = authenticated_model();

        let app = Anjuman::default();
        let response = ResponseBuilder::ok()
            .body(Tag {
                id: 42,
                name: "biology".to_string(),
            })
            .build();
        let mut command = app.update(Event::RenameTagDone(Ok(response)), &mut model);

        let events: Vec<Event> = command.events().collect();
        assert!(
            events.iter().any(|e| matches!(e, Event::TagsRequested)),
            "should re-fetch tags, got {events:?}"
        );
    }

    /// `FindReplaceTags` emits `POST /tags/find-replace` with the body + bearer.
    #[test]
    fn find_replace_tags_emits_post() {
        let mut model = authenticated_model();
        let effects = update(
            Event::FindReplaceTags {
                find: "bio".to_string(),
                replace: "life".to_string(),
            },
            &mut model,
        );

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "POST");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/tags/find-replace"
                );
                let body: FindReplaceTags =
                    serde_json::from_slice(&req.operation.body).expect("body is JSON");
                assert_eq!(body.find, "bio");
                assert_eq!(body.replace, "life");
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `FindReplaceTagsDone(Ok)` re-fetches the tag namespace (`refresh_tags`).
    #[test]
    fn find_replace_tags_done_refreshes_tags() {
        let mut model = authenticated_model();

        let app = Anjuman::default();
        let response = ResponseBuilder::ok()
            .body(MessageResponse {
                message: "Rewrote 3 tag(s)".to_string(),
            })
            .build();
        let mut command = app.update(Event::FindReplaceTagsDone(Ok(response)), &mut model);

        let events: Vec<Event> = command.events().collect();
        assert!(
            events.iter().any(|e| matches!(e, Event::TagsRequested)),
            "should re-fetch tags, got {events:?}"
        );
    }

    /// `TagsStatsRequested` emits `GET /tags/stats` with the bearer header.
    #[test]
    fn tags_stats_requested_emits_get() {
        let mut model = authenticated_model();
        let effects = update(Event::TagsStatsRequested, &mut model);

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "GET");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/tags/stats"
                );
                let auth = req
                    .operation
                    .headers
                    .iter()
                    .find(|h| h.name.eq_ignore_ascii_case("authorization"))
                    .expect("authorization header");
                assert_eq!(auth.value, "Bearer jwt-token");
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `TagsStatsResult(Ok)` sets `has_unused_tags` from the returned count.
    #[test]
    fn tags_stats_result_sets_has_unused_tags() {
        let mut model = authenticated_model();

        let response = ResponseBuilder::ok()
            .body(UnusedTagsResponse { unused: 3 })
            .build();
        let _ = update(Event::TagsStatsResult(Ok(response)), &mut model);
        let vm = Anjuman.view(&model);
        assert!(vm.has_unused_tags, "should report unused tags present");

        let response = ResponseBuilder::ok()
            .body(UnusedTagsResponse { unused: 0 })
            .build();
        let _ = update(Event::TagsStatsResult(Ok(response)), &mut model);
        let vm = Anjuman.view(&model);
        assert!(!vm.has_unused_tags, "should report no unused tags");
    }

    /// `refresh_tags` chains `TagTreeRequested` and `TagsStatsRequested` so the
    /// tree and count stay fresh alongside the flat list.
    #[test]
    fn refresh_tags_chains_tags_stats_requested() {
        let mut refresh = refresh_tags();
        let events: Vec<Event> = refresh.events().collect();
        assert!(
            events.iter().any(|e| matches!(e, Event::TagsRequested)),
            "should re-fetch tags, got {events:?}"
        );
        assert!(
            events.iter().any(|e| matches!(e, Event::TagTreeRequested)),
            "should re-fetch the tag tree, got {events:?}"
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, Event::TagsStatsRequested)),
            "should re-fetch tag stats, got {events:?}"
        );
    }

    /// A tag mutation re-fires `TagTreeRequested` so the sidebar tree stays fresh.
    #[test]
    fn refresh_tags_chains_tag_tree_requested() {
        let mut model = authenticated_model();
        model.notes_filter = Some(NoteBrowserFilter::default());
        model.browser_filter = Some(CardBrowserFilter::default());

        let app = Anjuman::default();
        let response = ResponseBuilder::ok().body(Vec::<Tag>::new()).build();
        let mut command = app.update(Event::NoteTagsChanged(Ok(response)), &mut model);

        let events: Vec<Event> = command.events().collect();
        assert!(
            events.iter().any(|e| matches!(e, Event::TagTreeRequested)),
            "should re-fetch the tag tree, got {events:?}"
        );
    }

    /// `TagTreeRequested` emits `GET /tags/tree` with the bearer header.
    #[test]
    fn tag_tree_requested_emits_get() {
        let mut model = authenticated_model();
        let effects = update(Event::TagTreeRequested, &mut model);

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "GET");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/tags/tree"
                );
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// A canned tag list populates the model and is exposed in the view.
    #[test]
    fn tags_result_populates_view() {
        let mut model = authenticated_model();
        let response = ResponseBuilder::ok()
            .body(vec![
                Tag { id: 1, name: "biology".to_string() },
                Tag { id: 2, name: "biology::cells".to_string() },
            ])
            .build();
        let _ = update(Event::TagsResult(Ok(response)), &mut model);

        assert!(model.tags_error.is_none());
        let vm = Anjuman.view(&model);
        assert_eq!(vm.tags.len(), 2);
        assert_eq!(vm.tags[0].id, 1);
        assert_eq!(vm.tags[0].name, "biology");
        assert_eq!(vm.tags[1].name, "biology::cells");
    }

    /// A canned tag tree populates the model (nested) and is exposed in the view.
    #[test]
    fn tag_tree_result_populates_view() {
        let mut model = authenticated_model();
        let response = ResponseBuilder::ok()
            .body(vec![TagNode {
                name: "biology".to_string(),
                children: vec![TagNode { name: "cells".to_string(), children: vec![] }],
            }])
            .build();
        let _ = update(Event::TagTreeResult(Ok(response)), &mut model);

        assert!(model.tags_error.is_none());
        let vm = Anjuman.view(&model);
        assert_eq!(vm.tag_tree.len(), 1);
        assert_eq!(vm.tag_tree[0].name, "biology");
        assert_eq!(vm.tag_tree[0].children.len(), 1);
        assert_eq!(vm.tag_tree[0].children[0].name, "cells");
    }

    /// A tag-list error surfaces in `tags_error` and leaves tags empty.
    #[test]
    fn tags_result_error_sets_tags_error() {
        let mut model = authenticated_model();
        let err = crux_http::testing::rejection::<Vec<Tag>>(500, "boom").unwrap_err();
        let _ = update(Event::TagsResult(Err(err)), &mut model);

        assert!(model.tags_error.is_some());
        let vm = Anjuman.view(&model);
        assert!(vm.tags_error.is_some());
        assert!(vm.tags.is_empty());
    }

    /// `Logout` clears the tag list, tree and error state.
    #[test]
    fn logout_clears_tags_state() {
        let mut model = authenticated_model();
        model.tags = vec![Tag { id: 1, name: "biology".to_string() }];
        model.tag_tree = vec![TagNode { name: "biology".to_string(), children: vec![] }];
        model.tags_error = Some("boom".to_string());

        let _ = update(Event::Logout, &mut model);

        assert!(model.tags.is_empty());
        assert!(model.tag_tree.is_empty());
        assert!(model.tags_error.is_none());
    }

    // --------------------------------------------------------------------
    // US-4.5b — study actions (bury / suspend / reschedule / flag)
    // --------------------------------------------------------------------

    /// `BuryCard` emits `POST /cards/{id}/bury` with the bearer header.
    #[test]
    fn bury_card_emits_post() {
        let mut model = study_ready_model();
        model.current_card = Some(study_card(42));
        let effects = update(Event::BuryCard, &mut model);

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "POST");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/cards/42/bury"
                );
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `BuryNote` emits `POST /notes/{note_id}/bury` (using the current card's
    /// note id).
    #[test]
    fn bury_note_emits_post() {
        let mut model = study_ready_model();
        let mut card = study_card(42);
        card.note_id = 7;
        model.current_card = Some(card);
        let effects = update(Event::BuryNote, &mut model);

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "POST");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/notes/7/bury"
                );
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `SuspendCard` emits `POST /cards/{id}/suspend`.
    #[test]
    fn suspend_card_emits_post() {
        let mut model = study_ready_model();
        model.current_card = Some(study_card(42));
        let effects = update(Event::SuspendCard, &mut model);

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "POST");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/cards/42/suspend"
                );
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `UnsuspendCard` emits `POST /cards/{id}/unsuspend`.
    #[test]
    fn unsuspend_card_emits_post() {
        let mut model = study_ready_model();
        model.current_card = Some(study_card(42));
        let effects = update(Event::UnsuspendCard, &mut model);

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "POST");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/cards/42/unsuspend"
                );
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `UnburyCard` emits `POST /cards/{id}/unbury`.
    #[test]
    fn unbury_card_emits_post() {
        let mut model = study_ready_model();
        model.current_card = Some(study_card(42));
        let effects = update(Event::UnburyCard, &mut model);

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "POST");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/cards/42/unbury"
                );
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `SuspendNote` emits `POST /notes/{note_id}/suspend`.
    #[test]
    fn suspend_note_emits_post() {
        let mut model = study_ready_model();
        let mut card = study_card(42);
        card.note_id = 7;
        model.current_card = Some(card);
        let effects = update(Event::SuspendNote, &mut model);

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "POST");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/notes/7/suspend"
                );
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `RescheduleCard { days }` emits `PATCH /cards/{id}/reschedule` with a
    /// `RescheduleBody { days }` body.
    #[test]
    fn reschedule_card_emits_patch_with_body() {
        let mut model = study_ready_model();
        model.current_card = Some(study_card(42));
        let effects = update(Event::RescheduleCard { days: 3 }, &mut model);

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "PATCH");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/cards/42/reschedule"
                );
                let body: RescheduleBody =
                    serde_json::from_slice(&req.operation.body).expect("body is JSON");
                assert_eq!(body.days, Some(3));
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `ResetCard` emits `POST /cards/{id}/reset` using the current card id.
    #[test]
    fn reset_card_emits_post() {
        let mut model = study_ready_model();
        model.current_card = Some(study_card(42));
        let effects = update(Event::ResetCard, &mut model);

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "POST");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/cards/42/reset"
                );
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `ResetCard` with no current card is a no-op (no request).
    #[test]
    fn reset_card_no_current_card_is_noop() {
        let mut model = study_ready_model();
        let effects = update(Event::ResetCard, &mut model);
        assert!(!effects.iter().any(|e| matches!(e, Effect::Http(_))));
    }

    /// `ResetCardDone(Ok)` re-fetches the study loop (`StartStudy`).
    #[test]
    fn reset_card_done_refreshes_study() {
        let mut model = study_ready_model();
        model.current_card = Some(study_card(42));

        let app = Anjuman::default();
        let response = ResponseBuilder::ok().body(card_mod_response()).build();
        let mut command = app.update(Event::ResetCardDone(Ok(response)), &mut model);

        let events: Vec<Event> = command.events().collect();
        assert!(
            events.iter().any(|e| matches!(e, Event::StartStudy)),
            "should re-fetch study, got {events:?}"
        );
    }

    /// `NoteDetailRequested` emits `GET /notes/{id}` with the bearer header.
    #[test]
    fn note_detail_requested_emits_get() {
        let mut model = authenticated_model();
        let effects = update(Event::NoteDetailRequested { note_id: 7 }, &mut model);

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "GET");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/notes/7"
                );
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `NoteDetailResult(Ok)` populates `study_note` and the view's `study_note`.
    #[test]
    fn note_detail_result_populates_study_note() {
        let mut model = authenticated_model();
        let response = ResponseBuilder::ok().body(note(7)).build();
        let _ = update(Event::NoteDetailResult(Ok(response)), &mut model);

        assert!(model.study_note.is_some());
        let vm = Anjuman.view(&model);
        assert!(vm.study_note.is_some());
        assert_eq!(vm.study_note.as_ref().unwrap().id, 7);
    }

    /// Deleting the in-study note advances/closes the study loop (`StartStudy`).
    #[test]
    fn note_delete_studied_note_advances_study() {
        let mut model = study_ready_model();
        model.current_card = Some(study_card(42)); // note_id = 1

        let app = Anjuman::default();
        let response = ResponseBuilder::ok()
            .body(MessageResponse {
                message: "ok".to_string(),
            })
            .build();

        // Fire the delete, then the completion.
        let mut cmd = app.update(Event::NoteDelete { note_id: 1 }, &mut model);
        let _: Vec<Event> = cmd.events().collect();
        let mut cmd2 = app.update(Event::NoteDeleted(Ok(response)), &mut model);
        let events: Vec<Event> = cmd2.events().collect();

        assert!(
            events.iter().any(|e| matches!(e, Event::StartStudy)),
            "should advance the study loop, got {events:?}"
        );
        assert!(model.current_card.is_none(), "current card cleared while re-fetching");
    }

    /// `FlagCard { flag }` emits `PATCH /cards/{id}/flag` with a `SetFlag` body.
    #[test]
    fn flag_card_emits_patch_with_body() {
        let mut model = study_ready_model();
        model.current_card = Some(study_card(42));
        let effects = update(Event::FlagCard { flag: 3 }, &mut model);

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "PATCH");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/cards/42/flag"
                );
                let body: SetFlag =
                    serde_json::from_slice(&req.operation.body).expect("body is JSON");
                assert_eq!(body.flag, 3);
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// A card-level action has no-op (no request) when no card is shown, or the
    /// rating/flag is out of range.
    #[test]
    fn card_action_without_current_card_is_noop() {
        let mut model = study_ready_model(); // current_card: None
        for ev in [
            Event::BuryCard,
            Event::BuryNote,
            Event::SuspendCard,
            Event::SuspendNote,
            Event::RescheduleCard { days: 1 },
        ] {
            let effects = update(ev, &mut model);
            assert!(!effects.iter().any(|e| matches!(e, Effect::Http(_))));
        }

        // Flag out of range is ignored even with a current card.
        let mut model = study_ready_model();
        model.current_card = Some(study_card(42));
        let effects = update(Event::FlagCard { flag: 8 }, &mut model);
        assert!(!effects.iter().any(|e| matches!(e, Effect::Http(_))));
    }

    /// `FlagDone(Ok)` updates the current card's flag in place and re-renders.
    #[test]
    fn flag_done_updates_current_card_flag() {
        let mut model = study_ready_model();
        model.current_card = Some(study_card(42)); // flag 0
        let response = ResponseBuilder::ok().body(flag_response(3)).build();
        let effects = update(Event::FlagDone(Ok(response)), &mut model);

        assert_eq!(model.current_card.as_ref().map(|c| c.flag), Some(3));
        assert!(model.card_action_error.is_none());
        assert!(effects.iter().any(|e| matches!(e, Effect::Render(_))));
    }

    /// A card action error surfaces in `card_action_error` (and the view).
    #[test]
    fn card_action_error_surfaces() {
        let mut model = study_ready_model();
        model.current_card = Some(study_card(42));
        let err = crux_http::testing::rejection::<CardModResponse>(500, "boom").unwrap_err();
        let _ = update(Event::CardActionDone(Err(err)), &mut model);

        assert!(model.card_action_error.is_some());
        let vm = Anjuman.view(&model);
        assert!(vm.card_action_error.is_some());
    }

    /// `note_id` and `flag` are mapped into `StudyCardView` for the shell.
    #[test]
    fn study_maps_note_id_and_flag() {
        let mut model = study_ready_model();
        let mut card = study_card(7);
        card.note_id = 99;
        card.flag = 4;
        let response = ResponseBuilder::ok().body(study_advance(Some(card))).build();
        let _ = update(Event::StudyStarted(Ok(response)), &mut model);

        let vm = Anjuman.view(&model);
        let card_view = vm.current_card.as_ref().expect("current card");
        assert_eq!(card_view.note_id, 99);
        assert_eq!(card_view.flag, 4);
    }

    /// `StudyCard.suspended`/`buried_at` are mapped into `StudyCardView.suspended`/
    /// `buried` so the study screen can gate `UnsuspendCard`/`UnburyCard`.
    #[test]
    fn study_maps_suspended_and_buried() {
        let mut model = study_ready_model();
        let mut card = study_card(7);
        card.suspended = true;
        card.buried_at = Some(chrono::Utc::now());
        let response = ResponseBuilder::ok().body(study_advance(Some(card))).build();
        let _ = update(Event::StudyStarted(Ok(response)), &mut model);

        let vm = Anjuman.view(&model);
        let card_view = vm.current_card.as_ref().expect("current card");
        assert!(card_view.suspended);
        assert!(card_view.buried);

        // An unsuspended/unburied card maps both to false.
        let mut card2 = study_card(8);
        card2.suspended = false;
        card2.buried_at = None;
        let response2 = ResponseBuilder::ok().body(study_advance(Some(card2))).build();
        let _ = update(Event::StudyStarted(Ok(response2)), &mut model);
        let card_view2 = Anjuman.view(&model).current_card.expect("current card");
        assert!(!card_view2.suspended);
        assert!(!card_view2.buried);
    }

    // --------------------------------------------------------------------
    // US-4.12 — card browser
    // --------------------------------------------------------------------

    /// `CardsRequested` emits `GET /cards` with the folded query + bearer header.
    #[test]
    fn cards_requested_emits_get_with_query() {
        let mut model = authenticated_model();
        let filter = CardBrowserFilter {
            deck_ids: vec![1, 2],
            note_type_ids: vec![7],
            q: Some("DNA".to_string()),
            states: vec!["review".to_string()],
            statuses: vec!["suspended".to_string()],
            tags: vec!["biology".to_string()],
            flags: vec![1, 3],
            sort: "due_at".to_string(),
            page: 1,
            per_page: 25,
        };
        let effects = update(Event::CardsRequested { filter }, &mut model);

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "GET");
                let url = req.operation.url.to_string();
                assert!(url.starts_with("http://127.0.0.1:3000/cards?"), "url = {url}");
                assert!(url.contains("deck_id=1,2"), "url = {url}");
                assert!(url.contains("note_type_id=7"), "url = {url}");
                assert!(url.contains("q=DNA"), "url = {url}");
                assert!(url.contains("state=review"), "url = {url}");
                assert!(url.contains("status=suspended"), "url = {url}");
                assert!(url.contains("tag=biology"), "url = {url}");
                assert!(url.contains("flag=1,3"), "url = {url}");
                assert!(url.contains("sort=due_at"), "url = {url}");
                assert!(url.contains("page=1"), "url = {url}");
                assert!(url.contains("per_page=25"), "url = {url}");
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// Pure pagination (same filter, different page) keeps the requested page.
    #[test]
    fn cards_requested_honors_page_when_filter_unchanged() {
        let mut model = authenticated_model();
        // Seed a prior filter equal to the incoming non-page fields.
        model.browser_filter = Some(CardBrowserFilter {
            deck_ids: vec![1],
            q: Some("DNA".to_string()),
            sort: "created_at".to_string(),
            page: 1,
            per_page: 25,
            ..CardBrowserFilter::default()
        });

        let filter = CardBrowserFilter {
            deck_ids: vec![1],
            q: Some("DNA".to_string()),
            sort: "created_at".to_string(),
            page: 3,
            per_page: 25,
            ..CardBrowserFilter::default()
        };
        let effects = update(Event::CardsRequested { filter }, &mut model);

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert!(req.operation.url.to_string().contains("page=3"));
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// A non-page filter change resets to page 1 regardless of the sent page.
    #[test]
    fn cards_requested_resets_page_on_filter_change() {
        let mut model = authenticated_model();
        model.browser_filter = Some(CardBrowserFilter {
            deck_ids: vec![1],
            q: Some("DNA".to_string()),
            sort: "created_at".to_string(),
            page: 1,
            per_page: 25,
            ..CardBrowserFilter::default()
        });

        // Same page=1 but a *different* filter (deck 1 -> deck 2): the shell
        // (or a buggy shell) sends page=5; the core must force page 1.
        let filter = CardBrowserFilter {
            deck_ids: vec![2],
            q: Some("DNA".to_string()),
            sort: "created_at".to_string(),
            page: 5,
            per_page: 25,
            ..CardBrowserFilter::default()
        };
        let effects = update(Event::CardsRequested { filter }, &mut model);

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert!(
                    req.operation.url.to_string().contains("page=1"),
                    "page should reset to 1, url = {}",
                    req.operation.url
                );
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `CardsResult(Ok)` populates the browser list + page info and the view.
    #[test]
    fn cards_result_populates_view() {
        let mut model = authenticated_model();
        let response = ResponseBuilder::ok()
            .body(browser_page(vec![browser_card(11), browser_card(12)]))
            .build();
        let _ = update(Event::CardsResult(Ok(response)), &mut model);

        assert_eq!(model.browser_cards.len(), 2);
        assert_eq!(model.browser_total, 2);
        assert!(model.browser_error.is_none());

        let vm = Anjuman.view(&model);
        assert_eq!(vm.browser_cards.len(), 2);
        assert_eq!(vm.browser_cards[0].card_id, 11);
        assert_eq!(vm.browser_cards[0].deck_title, "Spanish");
    }

    /// `CardBrowserView::from(&CardBrowserResponse)` carries the card's note
    /// `fields` (flattened to strings), `note_type_id`, and `tags` (flattened to
    /// names), so the shared note-details panel can edit a selected card's note
    /// (and its tags) directly.
    #[test]
    fn card_browser_view_carries_fields_note_type_id_and_tags() {
        let c = browser_card(11);
        let v = CardBrowserView::from(&c);

        assert_eq!(v.note_type_id, 1);
        assert_eq!(
            v.fields.get("Front").map(|s| s.as_str()),
            Some("hola")
        );
        assert_eq!(
            v.fields.get("Back").map(|s| s.as_str()),
            Some("hello")
        );
        assert_eq!(v.tags, vec!["spanish".to_string()]);
    }

    /// `CardBrowserView::from(&CardBrowserResponse)` maps the browser-table column
    /// fields — `template_name`, `sort_field`, `due_at` (formatted string), and
    /// `deck_path` — through for the shell.
    #[test]
    fn card_browser_view_carries_column_fields() {
        let mut c = browser_card(11);
        c.template_name = "Card 1".to_string();
        c.sort_field = Some("hola".to_string());
        c.due_at = Some(chrono::Utc::now());
        c.deck_path = "Biology 101::Cell Biology".to_string();
        c.note_suspended = true;
        c.note_buried = true;

        let v = CardBrowserView::from(&c);

        assert_eq!(v.template_name, "Card 1");
        assert_eq!(v.sort_field.as_deref(), Some("hola"));
        assert!(v.due_at.is_some(), "due_at should be pre-formatted");
        assert_eq!(v.deck_path, "Biology 101::Cell Biology");
        assert!(v.note_suspended, "note_suspended should map through");
        assert!(v.note_buried, "note_buried should map through");
    }

    /// `BrowserSelectCard` records the selected card; an unknown id clears it.
    #[test]
    fn browser_select_card_records_selection() {
        let mut model = authenticated_model();
        model.browser_cards = vec![browser_card(11), browser_card(12)];

        let _ = update(Event::BrowserSelectCard { card_id: 12 }, &mut model);
        assert_eq!(model.browser_selected.as_ref().map(|c| c.card_id), Some(12));

        let _ = update(Event::BrowserSelectCard { card_id: 999 }, &mut model);
        assert!(model.browser_selected.is_none());
    }

    /// `BrowserSuspendCard` emits `POST /cards/{id}/suspend`.
    #[test]
    fn browser_suspend_emits_post() {
        let mut model = authenticated_model();
        let effects = update(Event::BrowserSuspendCard { card_id: 42 }, &mut model);

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "POST");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/cards/42/suspend"
                );
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `BrowserBuryCard` emits `POST /cards/{id}/bury`.
    #[test]
    fn browser_bury_emits_post() {
        let mut model = authenticated_model();
        let effects = update(Event::BrowserBuryCard { card_id: 42 }, &mut model);

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "POST");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/cards/42/bury"
                );
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `BrowserUnsuspendCard` emits `POST /cards/{id}/unsuspend`.
    #[test]
    fn browser_unsuspend_emits_post() {
        let mut model = authenticated_model();
        let effects = update(Event::BrowserUnsuspendCard { card_id: 42 }, &mut model);

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "POST");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/cards/42/unsuspend"
                );
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `BrowserUnburyCard` emits `POST /cards/{id}/unbury`.
    #[test]
    fn browser_unbury_emits_post() {
        let mut model = authenticated_model();
        let effects = update(Event::BrowserUnburyCard { card_id: 42 }, &mut model);

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "POST");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/cards/42/unbury"
                );
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `BrowserSuspendNote` emits `POST /notes/{id}/suspend`.
    #[test]
    fn browser_suspend_note_emits_post() {
        let mut model = authenticated_model();
        let effects = update(Event::BrowserSuspendNote { note_id: 7 }, &mut model);

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "POST");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/notes/7/suspend"
                );
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `BrowserBuryNote` emits `POST /notes/{id}/bury`.
    #[test]
    fn browser_bury_note_emits_post() {
        let mut model = authenticated_model();
        let effects = update(Event::BrowserBuryNote { note_id: 7 }, &mut model);

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "POST");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/notes/7/bury"
                );
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `BrowserUnsuspendNote` emits `POST /notes/{id}/unsuspend`.
    #[test]
    fn browser_unsuspend_note_emits_post() {
        let mut model = authenticated_model();
        let effects = update(Event::BrowserUnsuspendNote { note_id: 7 }, &mut model);

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "POST");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/notes/7/unsuspend"
                );
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `BrowserUnburyNote` emits `POST /notes/{id}/unbury`.
    #[test]
    fn browser_unbury_note_emits_post() {
        let mut model = authenticated_model();
        let effects = update(Event::BrowserUnburyNote { note_id: 7 }, &mut model);

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "POST");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/notes/7/unbury"
                );
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// A browser note action completion re-fetches both the notes list and the
    /// card browser (so suspended/buried state re-syncs without a toggle).
    #[test]
    fn browser_note_action_done_refreshes_both() {
        let mut model = authenticated_model();
        model.notes_filter = Some(NoteBrowserFilter::default());
        model.browser_filter = Some(CardBrowserFilter::default());

        let app = Anjuman::default();
        let response = ResponseBuilder::ok().body(note_mod_response()).build();
        let mut command = app.update(Event::BrowserNoteActionDone(Ok(response)), &mut model);

        let events: Vec<Event> = command.events().collect();
        assert!(
            events.iter().any(|e| matches!(e, Event::NotesRequested { .. })),
            "should re-fetch notes, got {events:?}"
        );
        assert!(
            events.iter().any(|e| matches!(e, Event::CardsRequested { .. })),
            "should re-fetch cards, got {events:?}"
        );
    }

    /// A browser scheduling action completion also re-fetches authoritative deck
    /// counts, so the deck-list badges stay in sync (US-4.12b consistency).
    #[test]
    fn browser_action_done_refreshes_deck_counts() {
        let mut model = authenticated_model();
        model.browser_filter = Some(CardBrowserFilter::default());

        let app = Anjuman::default();
        let response = ResponseBuilder::ok().body(card_mod_response()).build();
        let mut command = app.update(Event::BrowserCardActionDone(Ok(response)), &mut model);

        let events: Vec<Event> = command.events().collect();
        assert!(
            events.iter().any(|e| matches!(e, Event::DecksCountsRequested)),
            "should re-fetch deck counts, got {events:?}"
        );
        assert!(
            events.iter().any(|e| matches!(e, Event::CardsRequested { .. })),
            "should re-fetch cards, got {events:?}"
        );
    }

    /// `DecksCountsRequested` emits `GET /decks/counts` with the bearer header.
    #[test]
    fn decks_counts_requested_emits_get() {
        let mut model = authenticated_model();
        let effects = update(Event::DecksCountsRequested, &mut model);

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "GET");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/decks/counts"
                );
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `BrowserRescheduleCard` emits `PATCH /cards/{id}/reschedule` with a body.
    #[test]
    fn browser_reschedule_emits_patch_with_body() {
        let mut model = authenticated_model();
        let effects = update(Event::BrowserRescheduleCard { card_id: 42, days: 3 }, &mut model);

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "PATCH");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/cards/42/reschedule"
                );
                let body: RescheduleBody =
                    serde_json::from_slice(&req.operation.body).expect("body JSON");
                assert_eq!(body.days, Some(3));
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `BrowserRepositionCard` emits `PATCH /cards/{id}/position` with a body.
    #[test]
    fn browser_reposition_emits_patch_with_body() {
        let mut model = authenticated_model();
        let effects = update(Event::BrowserRepositionCard { card_id: 42, position: 5 }, &mut model);

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "PATCH");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/cards/42/position"
                );
                let body: RepositionBody =
                    serde_json::from_slice(&req.operation.body).expect("body JSON");
                assert_eq!(body.position, 5);
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `BrowserGradeCard` emits `POST /reviews` with a `SubmitReview` body (Grade
    /// Now — regrades the card regardless of due state; US-4.12b).
    #[test]
    fn browser_grade_card_emits_post_reviews() {
        let mut model = authenticated_model();
        let effects = update(Event::BrowserGradeCard { card_id: 42, rating: 3 }, &mut model);

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "POST");
                assert_eq!(req.operation.url.as_str(), "http://127.0.0.1:3000/reviews");
                let body: SubmitReview =
                    serde_json::from_slice(&req.operation.body).expect("body JSON");
                assert_eq!(body.card_id, 42);
                assert_eq!(body.rating, 3);
                assert_eq!(body.response_time_ms, None);
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `BrowserResetCard` emits `POST /cards/{id}/reset` (Anki "Forget").
    #[test]
    fn browser_reset_card_emits_post_reset() {
        let mut model = authenticated_model();
        let effects = update(Event::BrowserResetCard { card_id: 42 }, &mut model);

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "POST");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/cards/42/reset"
                );
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `BrowserMoveCard` emits `PATCH /cards/{id}/deck` with a `MoveCardBody`.
    #[test]
    fn browser_move_card_emits_patch_with_body() {
        let mut model = authenticated_model();
        let effects = update(Event::BrowserMoveCard { card_id: 42, deck_id: 9 }, &mut model);

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "PATCH");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/cards/42/deck"
                );
                let auth = req
                    .operation
                    .headers
                    .iter()
                    .find(|h| h.name.eq_ignore_ascii_case("authorization"))
                    .expect("authorization header");
                assert_eq!(auth.value, "Bearer jwt-token");
                let body: MoveCardBody =
                    serde_json::from_slice(&req.operation.body).expect("body JSON");
                assert_eq!(body.deck_id, 9);
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `BrowserFlagCard` emits `PATCH /cards/{id}/flag`; out-of-range is a no-op.
    #[test]
    fn browser_flag_emits_patch_and_rejects_out_of_range() {
        let mut model = authenticated_model();
        let effects = update(Event::BrowserFlagCard { card_id: 42, flag: 3 }, &mut model);

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "PATCH");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/cards/42/flag"
                );
                let body: SetFlag =
                    serde_json::from_slice(&req.operation.body).expect("body JSON");
                assert_eq!(body.flag, 3);
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }

        let noop = update(Event::BrowserFlagCard { card_id: 42, flag: 8 }, &mut model);
        assert!(!noop.iter().any(|e| matches!(e, Effect::Http(_))));
    }

    /// A filter fold rounds out defaults and commas for multi-selects.
    #[test]
    fn filter_to_wire_query_folds_defaults() {
        let f = CardBrowserFilter::default();
        let q = f.to_wire_query();
        assert_eq!(q.deck_id, "");
        assert_eq!(q.sort, "created_at");
        assert_eq!(q.page, 1);
        assert_eq!(q.per_page, 50);

        let f = CardBrowserFilter {
            deck_ids: vec![1, 2],
            flags: vec![1, 3],
            ..CardBrowserFilter::default()
        };
        let q = f.to_wire_query();
        assert_eq!(q.deck_id, "1,2");
        assert_eq!(q.flag, "1,3");
    }

    /// After a list refresh, `browser_selected` is re-synced to the freshest card
    /// with the same id (not left as a stale pre-action clone).
    #[test]
    fn cards_result_resyncs_selected_card() {
        let mut model = authenticated_model();
        // A stale selection: suspended=false.
        model.browser_selected = Some(browser_card(42));

        // The refreshed page contains the same card id but now suspended=true.
        let mut updated = browser_card(42);
        updated.suspended = Some(true);
        let response = ResponseBuilder::ok().body(browser_page(vec![updated])).build();
        let _ = update(Event::CardsResult(Ok(response)), &mut model);

        let sel = model.browser_selected.as_ref().expect("still selected");
        assert_eq!(sel.card_id, 42);
        assert_eq!(sel.suspended, Some(true), "selected card reflects the fresh data");
    }

    /// If the refreshed page no longer contains the selected card, the selection
    /// clears to `None`.
    #[test]
    fn cards_result_clears_selected_when_card_absent() {
        let mut model = authenticated_model();
        model.browser_selected = Some(browser_card(42));

        let response = ResponseBuilder::ok().body(browser_page(vec![browser_card(99)])).build();
        let _ = update(Event::CardsResult(Ok(response)), &mut model);

        assert!(model.browser_selected.is_none());
    }

    /// `BrowserFlagDone(Ok)` re-syncs the selection too (flag updates the list in
    /// place and must not leave `browser_selected.flag` stale).
    #[test]
    fn browser_flag_done_resyncs_selected_card() {
        let mut model = authenticated_model();
        model.browser_cards = vec![browser_card(42)];
        model.browser_selected = Some(browser_card(42));

        let response = ResponseBuilder::ok().body(flag_response(3)).build();
        let _ = update(Event::BrowserFlagDone(Ok(response)), &mut model);

        let sel = model.browser_selected.as_ref().expect("still selected");
        assert_eq!(sel.flag, Some(3), "selected card flag reflects the fresh data");
    }

    // --------------------------------------------------------------------
    // US-4.12 carve-out — note-type list for the browser filter dropdown
    // --------------------------------------------------------------------

    /// `NoteTypesRequested` emits `GET /note-types` with the bearer header.
    #[test]
    fn note_types_requested_emits_get_with_bearer() {
        let mut model = authenticated_model();
        let effects = update(Event::NoteTypesRequested, &mut model);

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "GET");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/note-types"
                );
                let auth = req
                    .operation
                    .headers
                    .iter()
                    .find(|h| h.name.eq_ignore_ascii_case("authorization"))
                    .expect("authorization header");
                assert_eq!(auth.value, "Bearer jwt-token");
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// A canned note-type list populates the model and is exposed (id + name) in
    /// the view.
    #[test]
    fn note_types_result_populates_view() {
        let mut model = authenticated_model();
        let response = ResponseBuilder::ok()
            .body(vec![note_type(1, "Basic"), note_type_with_template(2, "Reversed")])
            .build();
        let _ = update(Event::NoteTypesResult(Ok(response)), &mut model);

        assert!(model.note_types_error.is_none());
        let vm = Anjuman.view(&model);
        assert_eq!(vm.note_types.len(), 2);
        assert_eq!(vm.note_types[0].id, 1);
        assert_eq!(vm.note_types[0].name, "Basic");
        assert_eq!(vm.note_types[1].name, "Reversed");
        assert_eq!(vm.note_types[0].field_names, vec!["Front".to_string(), "Back".to_string()]);
        // The second note type carries a template, mirrored into the view.
        assert_eq!(vm.note_types[1].templates.len(), 1);
        assert_eq!(vm.note_types[1].templates[0].name, "Card 1");
    }

    /// `NoteTypeSelect` emits `GET /note-types/{id}`.
    #[test]
    fn note_type_select_emits_get() {
        let mut model = authenticated_model();
        let effects = update(Event::NoteTypeSelect { note_type_id: 7 }, &mut model);

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "GET");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/note-types/7"
                );
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `NoteTypeResult(Ok)` populates `selected_note_type` and the view.
    #[test]
    fn note_type_result_populates_selected() {
        let mut model = authenticated_model();
        let response = ResponseBuilder::ok().body(note_type_with_template(7, "Basic")).build();
        let _ = update(Event::NoteTypeResult(Ok(response)), &mut model);

        let vm = Anjuman.view(&model);
        let sel = vm.selected_note_type.expect("selected_note_type");
        assert_eq!(sel.id, 7);
        assert_eq!(sel.templates.len(), 1);
    }

    /// `NoteTypeClone` emits `POST /note-types/{id}/clone`.
    #[test]
    fn note_type_clone_emits_post() {
        let mut model = authenticated_model();
        let effects = update(Event::NoteTypeClone { note_type_id: 7 }, &mut model);

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "POST");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/note-types/7/clone"
                );
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `NoteTypeUpdate` emits `PATCH /note-types/{id}` with an `UpdateNoteType` body.
    #[test]
    fn note_type_update_emits_patch_with_body() {
        let mut model = authenticated_model();
        let effects = update(
            Event::NoteTypeUpdate {
                note_type_id: 7,
                name: Some("Renamed".to_string()),
                field_names: None,
                sort_field: Some("Front".to_string()),
                styling: None,
            },
            &mut model,
        );

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "PATCH");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/note-types/7"
                );
                let body: UpdateNoteType =
                    serde_json::from_slice(&req.operation.body).expect("body is JSON");
                assert_eq!(body.name.as_deref(), Some("Renamed"));
                assert_eq!(body.sort_field.as_deref(), Some("Front"));
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `NoteTypeDelete` emits `DELETE /note-types/{id}`.
    #[test]
    fn note_type_delete_emits_delete() {
        let mut model = authenticated_model();
        let effects = update(Event::NoteTypeDelete { note_type_id: 7 }, &mut model);

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "DELETE");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/note-types/7"
                );
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `NoteTypeTemplateCreate` emits `POST /note-types/{id}/templates` with a body.
    #[test]
    fn note_type_template_create_emits_post_with_body() {
        let mut model = authenticated_model();
        let effects = update(
            Event::NoteTypeTemplateCreate {
                note_type_id: 7,
                name: "Card 1".to_string(),
                front_pattern: "{{Front}}".to_string(),
                back_pattern: "{{Front}}<hr>{{Back}}".to_string(),
            },
            &mut model,
        );

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "POST");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/note-types/7/templates"
                );
                let body: CreateTemplate =
                    serde_json::from_slice(&req.operation.body).expect("body is JSON");
                assert_eq!(body.name, "Card 1");
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `NoteTypeTemplatesReorder` emits `PATCH /note-types/{id}/templates/order`.
    #[test]
    fn note_type_templates_reorder_emits_patch() {
        let mut model = authenticated_model();
        let effects = update(
            Event::NoteTypeTemplatesReorder {
                note_type_id: 7,
                template_ids: vec![2, 1],
            },
            &mut model,
        );

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "PATCH");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/note-types/7/templates/order"
                );
                let body: ReorderTemplates =
                    serde_json::from_slice(&req.operation.body).expect("body is JSON");
                assert_eq!(body.template_ids, vec![2, 1]);
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `NoteTypeTemplateChanged(Ok)` re-fetches the list + re-selects the detail.
    #[test]
    fn note_type_template_changed_refreshes() {
        let mut model = authenticated_model();
        model.selected_note_type = Some(note_type(7, "Basic"));

        let app = Anjuman::default();
        let response = ResponseBuilder::ok().body(note_type_with_template(7, "Basic")).build();
        let mut command = app.update(Event::NoteTypeTemplateChanged(Ok(response)), &mut model);

        let events: Vec<Event> = command.events().collect();
        assert!(events.iter().any(|e| matches!(e, Event::NoteTypesRequested)));
        assert!(
            events
                .iter()
                .any(|e| matches!(e, Event::NoteTypeSelect { .. }))
        );
    }

    /// `ShowNoteTypes` sets the route and clears any open deck.
    #[test]
    fn show_note_types_sets_route() {
        let mut model = authenticated_model();
        model.decks = vec![deck(1, "Spanish")];
        model.selected_deck = Some(find_deck(&model.decks.clone(), 1).unwrap());

        let _ = update(Event::ShowNoteTypes, &mut model);
        assert_eq!(model.route, CurrentRoute::NoteTypes);
        assert!(model.selected_deck.is_none());
    }

    // --------------------------------------------------------------------
    // Classes (US-classes — CRUD + roster)
    // --------------------------------------------------------------------

    /// `ShowClasses` sets the route, clears any open deck, and fetches classes.
    #[test]
    fn show_classes_sets_route_and_fetches() {
        let mut model = authenticated_model();
        model.decks = vec![deck(1, "Spanish")];
        model.selected_deck = Some(find_deck(&model.decks.clone(), 1).unwrap());

        let app = Anjuman::default();
        let mut command = app.update(Event::ShowClasses, &mut model);
        let events: Vec<Event> = command.events().collect();

        assert_eq!(model.route, CurrentRoute::Classes);
        assert!(model.selected_deck.is_none());
        assert!(
            events.iter().any(|e| matches!(e, Event::ClassesRequested)),
            "should fetch classes, got {events:?}"
        );
    }

    /// `ClassesRequested` emits `GET /classes`.
    #[test]
    fn classes_requested_emits_get() {
        let mut model = authenticated_model();
        let effects = update(Event::ClassesRequested, &mut model);

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "GET");
                assert_eq!(req.operation.url.as_str(), "http://127.0.0.1:3000/classes");
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `ClassesResult(Ok)` populates the class list + view.
    #[test]
    fn classes_result_populates_view() {
        let mut model = authenticated_model();
        let response = ResponseBuilder::ok()
            .body(vec![class_response(1, "Biology 101")])
            .build();
        let _ = update(Event::ClassesResult(Ok(response)), &mut model);

        let vm = Anjuman.view(&model);
        assert_eq!(vm.classes.len(), 1);
        assert_eq!(vm.classes[0].name, "Biology 101");
    }

    /// `ClassRosterRequested` emits `GET /classes/{id}/roster`.
    #[test]
    fn class_roster_requested_emits_get() {
        let mut model = authenticated_model();
        let effects = update(Event::ClassRosterRequested { class_id: 7 }, &mut model);

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "GET");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/classes/7/roster"
                );
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `ClassRosterResult(Ok)` populates `selected_class` (class + members).
    #[test]
    fn class_roster_result_populates_selected() {
        let mut model = authenticated_model();
        let response = ResponseBuilder::ok().body(roster(7, "Biology 101")).build();
        let _ = update(Event::ClassRosterResult(Ok(response)), &mut model);

        let vm = Anjuman.view(&model);
        let sel = vm.selected_class.expect("selected_class");
        assert_eq!(sel.info.name, "Biology 101");
        assert_eq!(sel.members.len(), 1);
        assert_eq!(sel.members[0].email, "s@b.c");
    }

    /// `can_delete` is `true` when the authenticated user is the class creator.
    #[test]
    fn roster_can_delete_is_true_for_creator() {
        let mut model = authenticated_model(); // user.id == 1
        let response = ResponseBuilder::ok().body(roster(7, "Bio")).build();
        let _ = update(Event::ClassRosterResult(Ok(response)), &mut model);

        let vm = Anjuman.view(&model);
        assert_eq!(
            vm.selected_class.expect("selected_class").can_delete,
            true,
            "creator (created_by=1, user.id=1) must be able to delete"
        );
    }

    /// `can_delete` is `false` when the authenticated user is not the creator.
    #[test]
    fn roster_can_delete_is_false_for_non_creator() {
        let mut model = authenticated_model(); // user.id == 1
        // A roster whose class is owned by someone else (id 99).
        let r = RosterResponse {
            detail: class_response_owned(7, "Bio", 99),
            members: vec![
                member(2, "s@b.c"),
            ],
        };
        let response = ResponseBuilder::ok().body(r).build();
        let _ = update(Event::ClassRosterResult(Ok(response)), &mut model);

        let vm = Anjuman.view(&model);
        assert_eq!(
            vm.selected_class.expect("selected_class").can_delete,
            false,
            "non-creator (created_by=99, user.id=1) must not be able to delete"
        );
    }

    /// `ClassCreate` emits `POST /classes` with a `CreateClass` body.
    #[test]
    fn class_create_emits_post_with_body() {
        let mut model = authenticated_model();
        let effects = update(
            Event::ClassCreate {
                name: "Biology 101".to_string(),
                description: Some("Intro".to_string()),
            },
            &mut model,
        );

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "POST");
                assert_eq!(req.operation.url.as_str(), "http://127.0.0.1:3000/classes");
                let body: CreateClass =
                    serde_json::from_slice(&req.operation.body).expect("body is JSON");
                assert_eq!(body.name, "Biology 101");
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `ClassRename` emits `PATCH /classes/{id}/rename` with a `RenameClass` body.
    #[test]
    fn class_rename_emits_patch_with_body() {
        let mut model = authenticated_model();
        let effects = update(
            Event::ClassRename {
                class_id: 7,
                name: "Bio".to_string(),
            },
            &mut model,
        );

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "PATCH");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/classes/7/rename"
                );
                let body: RenameClass =
                    serde_json::from_slice(&req.operation.body).expect("body is JSON");
                assert_eq!(body.name, "Bio");
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `ClassArchive` emits `POST /classes/{id}/archive`.
    #[test]
    fn class_archive_emits_post() {
        let mut model = authenticated_model();
        let effects = update(Event::ClassArchive { class_id: 7 }, &mut model);

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "POST");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/classes/7/archive"
                );
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `ClassDelete` emits `DELETE /classes/{id}`.
    #[test]
    fn class_delete_emits_delete() {
        let mut model = authenticated_model();
        let effects = update(Event::ClassDelete { class_id: 7 }, &mut model);

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "DELETE");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/classes/7"
                );
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `ClassAddMember` emits `POST /classes/{id}/members` with an `AddMember` body.
    #[test]
    fn class_add_member_emits_post_with_body() {
        let mut model = authenticated_model();
        let effects = update(
            Event::ClassAddMember {
                class_id: 7,
                user_id: 2,
            },
            &mut model,
        );

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "POST");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/classes/7/members"
                );
                let body: AddMember =
                    serde_json::from_slice(&req.operation.body).expect("body is JSON");
                assert_eq!(body.user_id, 2);
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `ClassRemoveMember` emits `DELETE /classes/{id}/members/{user_id}`.
    #[test]
    fn class_remove_member_emits_delete() {
        let mut model = authenticated_model();
        let effects = update(
            Event::ClassRemoveMember {
                class_id: 7,
                user_id: 2,
            },
            &mut model,
        );

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "DELETE");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/classes/7/members/2"
                );
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `ClassMemberAdded(Ok)` re-fetches the open roster.
    #[test]
    fn class_member_added_refreshes_roster() {
        let mut model = authenticated_model();
        model.selected_class = Some(roster(7, "Bio"));

        let app = Anjuman::default();
        let response = ResponseBuilder::ok().body(member(3, "t@b.c")).build();
        let mut command = app.update(Event::ClassMemberAdded(Ok(response)), &mut model);

        let events: Vec<Event> = command.events().collect();
        assert!(
            events.iter().any(|e| matches!(e, Event::ClassRosterRequested { .. })),
            "should re-fetch roster, got {events:?}"
        );
    }

    // --------------------------------------------------------------------
    // US-4.15b — dashboard + analytics
    // --------------------------------------------------------------------

    /// `DashboardRequested` emits `GET /dashboard` with the bearer header.
    #[test]
    fn dashboard_requested_emits_get() {
        let mut model = authenticated_model();
        let effects = update(Event::DashboardRequested, &mut model);

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "GET");
                assert_eq!(req.operation.url.as_str(), "http://127.0.0.1:3000/dashboard");
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `DashboardResult(Ok)` populates `view.dashboard`.
    #[test]
    fn dashboard_result_populates_view() {
        let mut model = authenticated_model();
        let response = ResponseBuilder::ok().body(dashboard()).build();
        let _ = update(Event::DashboardResult(Ok(response)), &mut model);

        let vm = Anjuman.view(&model);
        let d = vm.dashboard.expect("dashboard");
        assert_eq!(d.total_students, 12);
        assert_eq!(d.classes.len(), 1);
        assert_eq!(d.attention_needed.len(), 1);
        assert_eq!(d.attention_needed[0].reason, "inactive_7d");
    }

    /// `MyStatsRequested` emits `GET /analytics/me`; `MyStatsResult(Ok)` populates
    /// `view.my_stats`.
    #[test]
    fn my_stats_requested_emits_get_and_result_populates_view() {
        let mut model = authenticated_model();
        let effects = update(Event::MyStatsRequested, &mut model);
        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "GET");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/analytics/me"
                );
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }

        let response = ResponseBuilder::ok().body(student_stats()).build();
        let _ = update(Event::MyStatsResult(Ok(response)), &mut model);
        let vm = Anjuman.view(&model);
        let s = vm.my_stats.expect("my_stats");
        assert_eq!(s.total_reviews, 100);
        assert_eq!(s.retention_rate, 0.9);
    }

    /// `MyDailyRequested` emits `GET /analytics/me/daily`; `MyDailyResult(Ok)`
    /// populates `view.my_daily`.
    #[test]
    fn my_daily_result_populates_view() {
        let mut model = authenticated_model();
        let effects = update(Event::MyDailyRequested, &mut model);
        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/analytics/me/daily"
                );
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }

        let response = ResponseBuilder::ok()
            .body(vec![DailyPoint {
                date: "2026-12-07".to_string(),
                reviews: 10,
                avg_rating: 3.5,
                avg_time_ms: 3000.0,
            }])
            .build();
        let _ = update(Event::MyDailyResult(Ok(response)), &mut model);
        let vm = Anjuman.view(&model);
        assert_eq!(vm.my_daily.len(), 1);
        assert_eq!(vm.my_daily[0].date, "2026-12-07");
    }

    /// `ClassAnalyticsRequested` emits `GET /analytics/classes/{id}`;
    /// `ClassAnalyticsResult(Ok)` populates `view.class_analytics`.
    #[test]
    fn class_analytics_result_populates_view() {
        let mut model = authenticated_model();
        let effects = update(Event::ClassAnalyticsRequested { class_id: 7 }, &mut model);
        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/analytics/classes/7"
                );
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }

        let response = ResponseBuilder::ok().body(class_analytics()).build();
        let _ = update(Event::ClassAnalyticsResult(Ok(response)), &mut model);
        let vm = Anjuman.view(&model);
        let c = vm.class_analytics.expect("class_analytics");
        assert_eq!(c.class_name, "Bio");
        assert_eq!(c.most_difficult_cards.len(), 1);
        assert_eq!(c.students.len(), 1);
    }

    /// `StudentDetailRequested` emits `GET /analytics/classes/{id}/students/{sid}`;
    /// `StudentDetailResult(Ok)` populates `view.student_detail`.
    #[test]
    fn student_detail_result_populates_view() {
        let mut model = authenticated_model();
        let effects = update(
            Event::StudentDetailRequested {
                class_id: 7,
                student_id: 9,
            },
            &mut model,
        );
        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/analytics/classes/7/students/9"
                );
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }

        let response = ResponseBuilder::ok().body(student_detail()).build();
        let _ = update(Event::StudentDetailResult(Ok(response)), &mut model);
        let vm = Anjuman.view(&model);
        let s = vm.student_detail.expect("student_detail");
        assert_eq!(s.student_id, 9);
        assert_eq!(s.daily.len(), 1);
    }

    /// An analytics `Err` surfaces into `view.analytics_error`.
    #[test]
    fn analytics_error_surfaces() {
        let mut model = authenticated_model();
        let err = crux_http::testing::rejection::<DashboardResponse>(403, "forbidden").unwrap_err();
        let _ = update(Event::DashboardResult(Err(err)), &mut model);
        let vm = Anjuman.view(&model);
        assert!(vm.analytics_error.is_some());
    }

    // --------------------------------------------------------------------
    // US-10.1 — single-user stats
    // --------------------------------------------------------------------

    fn stats_summary() -> StatsSummary {
        StatsSummary {
            period: anjuman_contracts::analytics::StatsPeriod::Month,
            reviews: 10,
            time_spent_seconds: 120,
            average_rating: 3.1,
            answer_buttons: AnswerButtonCounts {
                again: 1,
                hard: 2,
                good: 5,
                easy: 2,
            },
            state_reviews: StateReviewCounts {
                new_count: 3,
                learning: 2,
                review: 5,
                relearning: 0,
            },
            card_counts: CardStateCounts {
                new_count: 4,
                learning: 4,
                review: 12,
                relearning: 0,
                young: 8,
                mature: 4,
                suspended: 1,
                buried: 0,
                total: 20,
            },
        }
    }

    /// `StatsRequested` emits `GET /stats?period=<period>` with the bearer header.
    #[test]
    fn stats_requested_emits_get_with_period() {
        let mut model = authenticated_model();
        let effects = update(
            Event::StatsRequested {
                period: StatsPeriod::Today,
                filter: StatsFilter::default(),
            },
            &mut model,
        );

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "GET");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/stats?period=today"
                );
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }

        // `All` maps to `period=all`.
        let effects = update(
            Event::StatsRequested {
                period: StatsPeriod::All,
                filter: StatsFilter::default(),
            },
            &mut model,
        );
        match effects.as_slice() {
            [Effect::Http(req)] => assert_eq!(
                req.operation.url.as_str(),
                "http://127.0.0.1:3000/stats?period=all"
            ),
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `StatsResult(Ok)` populates `view.stats` (all boxes).
    #[test]
    fn stats_result_populates_view() {
        let mut model = authenticated_model();
        let response = ResponseBuilder::ok().body(stats_summary()).build();
        let _ = update(Event::StatsResult(Ok(response)), &mut model);

        let vm = Anjuman.view(&model);
        let s = vm.stats.expect("stats");
        assert_eq!(s.period, "month");
        assert_eq!(s.reviews, 10);
        assert_eq!(s.time_spent_seconds, 120);
        assert_eq!(s.answer_buttons.good, 5);
        assert_eq!(s.state_reviews.review, 5);
        assert_eq!(s.card_counts.total, 20);
        assert_eq!(s.card_counts.suspended, 1);
    }

    /// A stats `Err` surfaces into `view.stats_error`.
    #[test]
    fn stats_error_surfaces() {
        let mut model = authenticated_model();
        let err = crux_http::testing::rejection::<StatsSummary>(400, "bad period").unwrap_err();
        let _ = update(Event::StatsResult(Err(err)), &mut model);
        let vm = Anjuman.view(&model);
        assert!(vm.stats_error.is_some());
    }

    fn stats_period_summary(
        period: anjuman_contracts::analytics::StatsPeriod,
        reviews: i64,
    ) -> StatsPeriodSummary {
        StatsPeriodSummary {
            period,
            reviews,
            time_spent_seconds: reviews * 10,
            average_rating: 3.0,
            answer_buttons: AnswerButtonCounts {
                again: 0,
                hard: 0,
                good: reviews,
                easy: 0,
            },
            state_reviews: StateReviewCounts {
                new_count: 0,
                learning: 0,
                review: reviews,
                relearning: 0,
            },
        }
    }

    fn stats_bundle() -> StatsBundle {
        StatsBundle {
            card_counts: CardStateCounts {
                new_count: 4,
                learning: 4,
                review: 12,
                relearning: 0,
                young: 8,
                mature: 4,
                suspended: 1,
                buried: 0,
                total: 20,
            },
            today: stats_period_summary(anjuman_contracts::analytics::StatsPeriod::Today, 2),
            month: stats_period_summary(anjuman_contracts::analytics::StatsPeriod::Month, 20),
            all: stats_period_summary(anjuman_contracts::analytics::StatsPeriod::All, 200),
        }
    }

    /// `StatsBundleRequested` emits `GET /stats/bundle` with the folded filter.
    #[test]
    fn stats_bundle_requested_emits_get() {
        let mut model = authenticated_model();
        let effects = update(
            Event::StatsBundleRequested {
                filter: StatsFilter {
                    deck_id: Some(3),
                    note_type_id: None,
                    tag: Some("bio".to_string()),
                },
            },
            &mut model,
        );
        match effects.as_slice() {
            [Effect::Http(req)] => {
                let url = req.operation.url.as_str();
                assert!(url.starts_with("http://127.0.0.1:3000/stats/bundle"), "{url}");
                assert!(url.contains("deck_id=3"), "{url}");
                assert!(url.contains("tag=bio"), "{url}");
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `StatsBundleResult(Ok)` populates `view.stats_bundle` (all three periods +
    /// shared card counts).
    #[test]
    fn stats_bundle_result_populates_view() {
        let mut model = authenticated_model();
        let response = ResponseBuilder::ok().body(stats_bundle()).build();
        let _ = update(Event::StatsBundleResult(Ok(response)), &mut model);
        let vm = Anjuman.view(&model);
        let b = vm.stats_bundle.expect("stats_bundle");
        assert_eq!(b.today.reviews, 2);
        assert_eq!(b.month.reviews, 20);
        assert_eq!(b.all.reviews, 200);
        assert_eq!(b.card_counts.total, 20);
        assert_eq!(b.all.period, "all");
    }

    fn answer_buttons_stats() -> AnswerButtonsStats {
        AnswerButtonsStats {
            period: anjuman_contracts::analytics::StatsPeriod::Month,
            buckets: vec![
                AnswerButtonBucket {
                    bucket: "learning".to_string(),
                    again: 1,
                    hard: 2,
                    good: 3,
                    easy: 0,
                },
                AnswerButtonBucket {
                    bucket: "young".to_string(),
                    again: 0,
                    hard: 0,
                    good: 4,
                    easy: 1,
                },
                AnswerButtonBucket {
                    bucket: "mature".to_string(),
                    again: 0,
                    hard: 0,
                    good: 2,
                    easy: 2,
                },
            ],
        }
    }

    /// `AnswerButtonsRequested` emits `GET /stats/answer-buttons` with period +
    /// folded filter.
    #[test]
    fn answer_buttons_requested_emits_get() {
        let mut model = authenticated_model();
        let effects = update(
            Event::AnswerButtonsRequested {
                period: StatsPeriod::Year,
                filter: StatsFilter {
                    deck_id: Some(3),
                    note_type_id: None,
                    tag: Some("bio".to_string()),
                },
            },
            &mut model,
        );
        match effects.as_slice() {
            [Effect::Http(req)] => {
                let url = req.operation.url.as_str();
                assert!(
                    url.starts_with("http://127.0.0.1:3000/stats/answer-buttons?period=year"),
                    "{url}"
                );
                assert!(url.contains("deck_id=3"), "{url}");
                assert!(url.contains("tag=bio"), "{url}");
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `AnswerButtonsResult(Ok)` populates `view.answer_buttons_stats`.
    #[test]
    fn answer_buttons_result_populates_view() {
        let mut model = authenticated_model();
        let response = ResponseBuilder::ok().body(answer_buttons_stats()).build();
        let _ = update(Event::AnswerButtonsResult(Ok(response)), &mut model);
        let vm = Anjuman.view(&model);
        let s = vm.answer_buttons_stats.expect("answer_buttons_stats");
        assert_eq!(s.period, "month");
        assert_eq!(s.buckets.len(), 3);
        assert_eq!(s.buckets[1].bucket, "young");
        assert_eq!(s.buckets[1].good, 4);
    }

    fn review_counts() -> ReviewCounts {
        ReviewCounts {
            period: anjuman_contracts::analytics::StatsPeriod::Month,
            period_days: 30,
            days_studied: 2,
            total_reviews: 6,
            total_time_ms: 9000,
            days: vec![
                ReviewCountDay {
                    day_offset: -1,
                    learn: 2,
                    learn_ms: 3000,
                    relearn: 1,
                    relearn_ms: 1500,
                    young: 1,
                    young_ms: 2000,
                    mature: 0,
                    mature_ms: 0,
                },
                ReviewCountDay {
                    day_offset: 0,
                    learn: 0,
                    learn_ms: 0,
                    relearn: 0,
                    relearn_ms: 0,
                    young: 2,
                    young_ms: 2500,
                    mature: 0,
                    mature_ms: 0,
                },
            ],
        }
    }

    /// `ReviewCountsRequested` emits `GET /stats/review-counts?period=…`.
    #[test]
    fn review_counts_requested_emits_get() {
        let mut model = authenticated_model();
        let effects = update(
            Event::ReviewCountsRequested {
                period: StatsPeriod::Year,
            },
            &mut model,
        );
        match effects.as_slice() {
            [Effect::Http(req)] => assert_eq!(
                req.operation.url.as_str(),
                "http://127.0.0.1:3000/stats/review-counts?period=year"
            ),
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `ReviewCountsResult(Ok)` populates `view.review_counts`.
    #[test]
    fn review_counts_result_populates_view() {
        let mut model = authenticated_model();
        let response = ResponseBuilder::ok().body(review_counts()).build();
        let _ = update(Event::ReviewCountsResult(Ok(response)), &mut model);
        let vm = Anjuman.view(&model);
        let r = vm.review_counts.expect("review_counts");
        assert_eq!(r.period, "month");
        assert_eq!(r.period_days, 30);
        assert_eq!(r.days_studied, 2);
        assert_eq!(r.total_reviews, 6);
        assert_eq!(r.days.len(), 2);
        assert_eq!(r.days[0].day_offset, -1);
        assert_eq!(r.days[0].learn, 2);
        assert_eq!(r.days[1].young_ms, 2500);
    }

    fn hours_stats() -> HourlyStats {
        let mut hours: Vec<HourBucket> = (0..24)
            .map(|h| HourBucket {
                hour: h,
                ..Default::default()
            })
            .collect();
        hours[9] = HourBucket {
            hour: 9,
            total: 5,
            correct: 4,
        };
        hours[14] = HourBucket {
            hour: 14,
            total: 2,
            correct: 1,
        };
        HourlyStats {
            period: anjuman_contracts::analytics::StatsPeriod::Month,
            hours,
        }
    }

    /// `HoursRequested` emits `GET /stats/hours?period=…`.
    #[test]
    fn hours_requested_emits_get() {
        let mut model = authenticated_model();
        let effects = update(
            Event::HoursRequested {
                period: StatsPeriod::ThreeMonths,
            },
            &mut model,
        );
        match effects.as_slice() {
            [Effect::Http(req)] => assert_eq!(
                req.operation.url.as_str(),
                "http://127.0.0.1:3000/stats/hours?period=threemonths"
            ),
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `HoursResult(Ok)` populates `view.hours_stats` with a dense 24-slot series.
    #[test]
    fn hours_result_populates_view() {
        let mut model = authenticated_model();
        let response = ResponseBuilder::ok().body(hours_stats()).build();
        let _ = update(Event::HoursResult(Ok(response)), &mut model);
        let vm = Anjuman.view(&model);
        let h = vm.hours_stats.expect("hours_stats");
        assert_eq!(h.period, "month");
        assert_eq!(h.hours.len(), 24);
        assert_eq!(h.hours[0].hour, 0);
        assert_eq!(h.hours[9].total, 5);
        assert_eq!(h.hours[9].correct, 4);
    }

    fn interval_stats() -> IntervalStats {
        IntervalStats {
            interval_distribution: vec![StatBucket { value: 10, count: 3 }],
            stability_distribution: vec![StatBucket { value: 8, count: 2 }],
            difficulty_distribution: vec![StatBucket { value: 5, count: 4 }],
            difficulty_percent_distribution: vec![
                StatBucket { value: 39, count: 1 },
                StatBucket { value: 79, count: 1 },
            ],
            difficulty_median_percent: 59.0,
            interval_trend: vec![TrendPoint {
                date: "2026-12-07".to_string(),
                average: 6.5,
            }],
            stability_trend: vec![TrendPoint {
                date: "2026-12-07".to_string(),
                average: 7.25,
            }],
        }
    }

    /// `IntervalsRequested` emits `GET /stats/intervals` with the bearer header.
    #[test]
    fn intervals_requested_emits_get() {
        let mut model = authenticated_model();
        let effects = update(Event::IntervalsRequested, &mut model);

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "GET");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/stats/intervals"
                );
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `IntervalsResult(Ok)` populates `view.interval_stats` (distributions + trends).
    #[test]
    fn intervals_result_populates_view() {
        let mut model = authenticated_model();
        let response = ResponseBuilder::ok().body(interval_stats()).build();
        let _ = update(Event::IntervalsResult(Ok(response)), &mut model);

        let vm = Anjuman.view(&model);
        let s = vm.interval_stats.expect("interval_stats");
        assert_eq!(s.interval_distribution[0].value, 10);
        assert_eq!(s.interval_distribution[0].count, 3);
        assert_eq!(s.stability_distribution[0].value, 8);
        assert_eq!(s.difficulty_distribution[0].value, 5);
        assert_eq!(s.difficulty_percent_distribution.len(), 2);
        assert_eq!(s.difficulty_percent_distribution[0].value, 39);
        assert_eq!(s.difficulty_percent_distribution[1].count, 1);
        assert!((s.difficulty_median_percent - 59.0).abs() < 1e-9);
        assert_eq!(s.interval_trend[0].average, 6.5);
        assert_eq!(s.stability_trend[0].average, 7.25);
    }

    /// An intervals `Err` surfaces into `view.interval_stats_error`.
    #[test]
    fn intervals_error_surfaces() {
        let mut model = authenticated_model();
        let err = crux_http::testing::rejection::<IntervalStats>(500, "boom").unwrap_err();
        let _ = update(Event::IntervalsResult(Err(err)), &mut model);
        let vm = Anjuman.view(&model);
        assert!(vm.interval_stats_error.is_some());
    }

    // --------------------------------------------------------------------
    // US-10.4 — subject filters on /stats
    // --------------------------------------------------------------------

    /// `StatsRequested` folds the filter into the query string.
    #[test]
    fn stats_requested_with_filter_emits_query() {
        let mut model = authenticated_model();
        let effects = update(
            Event::StatsRequested {
                period: StatsPeriod::Today,
                filter: StatsFilter {
                    deck_id: Some(3),
                    note_type_id: Some(2),
                    tag: Some("bio cells".to_string()),
                },
            },
            &mut model,
        );

        match effects.as_slice() {
            [Effect::Http(req)] => {
                let url = req.operation.url.as_str();
                assert!(url.contains("period=today"), "{url}");
                assert!(url.contains("deck_id=3"), "{url}");
                assert!(url.contains("note_type_id=2"), "{url}");
                assert!(url.contains("tag=bio%20cells"), "{url}");
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    // --------------------------------------------------------------------
    // US-10.3 — retention
    // --------------------------------------------------------------------

    fn retention_stats() -> RetentionStats {
        RetentionStats {
            overall_retention: 0.82,
            total_reviews: 50,
            series: vec![RetentionPoint {
                date: "2026-12-07".to_string(),
                reviews: 10,
                retention: 0.8,
            }],
        }
    }

    #[test]
    fn retention_requested_emits_get() {
        let mut model = authenticated_model();
        let effects = update(Event::RetentionRequested, &mut model);
        match effects.as_slice() {
            [Effect::Http(req)] => assert_eq!(
                req.operation.url.as_str(),
                "http://127.0.0.1:3000/stats/retention"
            ),
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    #[test]
    fn retention_result_populates_view() {
        let mut model = authenticated_model();
        let response = ResponseBuilder::ok().body(retention_stats()).build();
        let _ = update(Event::RetentionResult(Ok(response)), &mut model);
        let vm = Anjuman.view(&model);
        let r = vm.retention_stats.expect("retention_stats");
        assert_eq!(r.overall_retention, 0.82);
        assert_eq!(r.series[0].retention, 0.8);
    }

    fn retention_table() -> RetentionTable {
        let rows = |vals: [(i64, i64); 5]| -> Vec<RetentionRow> {
            ["today", "yesterday", "last_week", "last_month", "last_year"]
                .iter()
                .zip(vals)
                .map(|(p, (pass, fail))| RetentionRow {
                    period: (*p).to_string(),
                    pass,
                    fail,
                })
                .collect()
        };
        RetentionTable {
            young: rows([(1, 0), (2, 1), (3, 1), (4, 2), (5, 2)]),
            mature: rows([(0, 1), (1, 1), (2, 2), (3, 3), (4, 4)]),
            all: rows([(1, 1), (3, 2), (5, 3), (7, 5), (9, 6)]),
        }
    }

    /// `RetentionTableRequested` emits `GET /stats/retention-table`.
    #[test]
    fn retention_table_requested_emits_get() {
        let mut model = authenticated_model();
        let effects = update(Event::RetentionTableRequested, &mut model);
        match effects.as_slice() {
            [Effect::Http(req)] => assert_eq!(
                req.operation.url.as_str(),
                "http://127.0.0.1:3000/stats/retention-table"
            ),
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `RetentionTableResult(Ok)` populates `view.retention_table` (dense 5-row
    /// series for each of young/mature/all).
    #[test]
    fn retention_table_result_populates_view() {
        let mut model = authenticated_model();
        let response = ResponseBuilder::ok().body(retention_table()).build();
        let _ = update(Event::RetentionTableResult(Ok(response)), &mut model);
        let vm = Anjuman.view(&model);
        let t = vm.retention_table.expect("retention_table");
        assert_eq!(t.young.len(), 5);
        assert_eq!(t.mature.len(), 5);
        assert_eq!(t.all.len(), 5);
        assert_eq!(t.all[0].period, "today");
        assert_eq!(t.all[0].pass, 1);
        assert_eq!(t.all[0].fail, 1);
        assert_eq!(t.mature[4].period, "last_year");
    }

    fn future_due_stats() -> FutureDueStats {
        FutureDueStats {
            due: vec![
                FutureDueDay { day: -2, count: 1 },
                FutureDueDay { day: 0, count: 3 },
                FutureDueDay { day: 1, count: 2 },
                FutureDueDay { day: 7, count: 4 },
            ],
            have_backlog: true,
            daily_load: 12,
        }
    }

    /// `FutureDueRequested` emits `GET /stats/future-due`.
    #[test]
    fn future_due_requested_emits_get() {
        let mut model = authenticated_model();
        let effects = update(Event::FutureDueRequested, &mut model);
        match effects.as_slice() {
            [Effect::Http(req)] => assert_eq!(
                req.operation.url.as_str(),
                "http://127.0.0.1:3000/stats/future-due"
            ),
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `FutureDueResult(Ok)` populates `view.future_due_stats`.
    #[test]
    fn future_due_result_populates_view() {
        let mut model = authenticated_model();
        let response = ResponseBuilder::ok().body(future_due_stats()).build();
        let _ = update(Event::FutureDueResult(Ok(response)), &mut model);
        let vm = Anjuman.view(&model);
        let f = vm.future_due_stats.expect("future_due_stats");
        assert!(f.have_backlog);
        assert_eq!(f.daily_load, 12);
        assert_eq!(f.due.len(), 4);
        assert_eq!(f.due[0].day, -2);
        assert_eq!(f.due[1].day, 0);
        assert_eq!(f.due[1].count, 3);
    }

    fn added_stats() -> AddedStats {
        AddedStats {
            days: vec![
                AddedDay {
                    day_offset: -10,
                    count: 2,
                },
                AddedDay {
                    day_offset: -1,
                    count: 5,
                },
                AddedDay {
                    day_offset: 0,
                    count: 3,
                },
            ],
        }
    }

    /// `AddedRequested` emits `GET /stats/added`.
    #[test]
    fn added_requested_emits_get() {
        let mut model = authenticated_model();
        let effects = update(Event::AddedRequested, &mut model);
        match effects.as_slice() {
            [Effect::Http(req)] => assert_eq!(
                req.operation.url.as_str(),
                "http://127.0.0.1:3000/stats/added"
            ),
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `AddedResult(Ok)` populates `view.added_stats`.
    #[test]
    fn added_result_populates_view() {
        let mut model = authenticated_model();
        let response = ResponseBuilder::ok().body(added_stats()).build();
        let _ = update(Event::AddedResult(Ok(response)), &mut model);
        let vm = Anjuman.view(&model);
        let a = vm.added_stats.expect("added_stats");
        assert_eq!(a.days.len(), 3);
        assert_eq!(a.days[0].day_offset, -10);
        assert_eq!(a.days[1].count, 5);
        assert_eq!(a.days[2].day_offset, 0);
    }

    fn retrievability_stats() -> RetrievabilityStats {
        RetrievabilityStats {
            retrievability: vec![
                RetrievabilityBin {
                    percent: 84,
                    count: 1,
                },
                RetrievabilityBin {
                    percent: 94,
                    count: 2,
                },
            ],
            average: 89.5,
            sum_by_card: 1.79,
            sum_by_note: 1.36,
        }
    }

    /// `RetrievabilityRequested` emits `GET /stats/retrievability`.
    #[test]
    fn retrievability_requested_emits_get() {
        let mut model = authenticated_model();
        let effects = update(Event::RetrievabilityRequested, &mut model);
        match effects.as_slice() {
            [Effect::Http(req)] => assert_eq!(
                req.operation.url.as_str(),
                "http://127.0.0.1:3000/stats/retrievability"
            ),
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `RetrievabilityResult(Ok)` populates `view.retrievability_stats`.
    #[test]
    fn retrievability_result_populates_view() {
        let mut model = authenticated_model();
        let response = ResponseBuilder::ok().body(retrievability_stats()).build();
        let _ = update(Event::RetrievabilityResult(Ok(response)), &mut model);
        let vm = Anjuman.view(&model);
        let r = vm.retrievability_stats.expect("retrievability_stats");
        assert_eq!(r.retrievability.len(), 2);
        assert_eq!(r.retrievability[0].percent, 84);
        assert_eq!(r.retrievability[1].count, 2);
        assert!((r.average - 89.5).abs() < 1e-9);
        assert!((r.sum_by_note - 1.36).abs() < 1e-9);
    }

    // --------------------------------------------------------------------
    // US-10.5 — activity
    // --------------------------------------------------------------------

    fn activity_stats() -> ActivityStats {
        ActivityStats {
            hourly: vec![HourCount {
                hour: 9,
                count: 12,
            }],
            daily: vec![DayCount {
                date: "2026-12-07".to_string(),
                reviews: 12,
            }],
            current_streak: 3,
            longest_streak: 10,
        }
    }

    #[test]
    fn activity_requested_emits_get() {
        let mut model = authenticated_model();
        let effects = update(Event::ActivityRequested, &mut model);
        match effects.as_slice() {
            [Effect::Http(req)] => assert_eq!(
                req.operation.url.as_str(),
                "http://127.0.0.1:3000/stats/activity"
            ),
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    #[test]
    fn activity_result_populates_view() {
        let mut model = authenticated_model();
        let response = ResponseBuilder::ok().body(activity_stats()).build();
        let _ = update(Event::ActivityResult(Ok(response)), &mut model);
        let vm = Anjuman.view(&model);
        let a = vm.activity.expect("activity");
        assert_eq!(a.hourly[0].hour, 9);
        assert_eq!(a.daily[0].reviews, 12);
        assert_eq!(a.current_streak, 3);
        assert_eq!(a.longest_streak, 10);
    }

    // --------------------------------------------------------------------
    // US-10.9 — per-card difficulty
    // --------------------------------------------------------------------

    fn card_difficulty() -> CardDifficultyReport {
        CardDifficultyReport {
            deck_id: 3,
            cards: vec![CardDifficultyRow {
                card_id: 7,
                front: "Q".to_string(),
                again_count: 4,
                lapses: 3,
                reviews: 10,
                retention: 0.4,
                stuck: true,
            }],
        }
    }

    #[test]
    fn card_difficulty_requested_emits_get() {
        let mut model = authenticated_model();
        let effects = update(Event::CardDifficultyRequested { deck_id: 3 }, &mut model);
        match effects.as_slice() {
            [Effect::Http(req)] => assert_eq!(
                req.operation.url.as_str(),
                "http://127.0.0.1:3000/analytics/cards?deck_id=3"
            ),
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    #[test]
    fn card_difficulty_result_populates_view() {
        let mut model = authenticated_model();
        let response = ResponseBuilder::ok().body(card_difficulty()).build();
        let _ = update(Event::CardDifficultyResult(Ok(response)), &mut model);
        let vm = Anjuman.view(&model);
        let r = vm.card_difficulty.expect("card_difficulty");
        assert_eq!(r.deck_id, 3);
        assert!(r.cards[0].stuck);
    }

    // --------------------------------------------------------------------
    // US-10.10 — export
    // --------------------------------------------------------------------

    #[test]
    fn export_requested_emits_get() {
        let mut model = authenticated_model();
        let effects = update(
            Event::ExportRequested {
                period: StatsPeriod::Month,
            },
            &mut model,
        );
        match effects.as_slice() {
            [Effect::Http(req)] => assert_eq!(
                req.operation.url.as_str(),
                "http://127.0.0.1:3000/stats/export?period=month"
            ),
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    #[test]
    fn export_result_populates_view() {
        let mut model = authenticated_model();
        let response = ResponseBuilder::ok()
            .body(ExportResponse {
                filename: "a.csv".to_string(),
                csv: "date,reviews\n2026-12-07,10\n".to_string(),
            })
            .build();
        let _ = update(Event::ExportResult(Ok(response)), &mut model);
        let vm = Anjuman.view(&model);
        let e = vm.export_data.expect("export");
        assert_eq!(e.filename, "a.csv");
        assert!(e.csv.contains("2026-12-07,10"));
    }

    // --------------------------------------------------------------------
    // US-4.19 — preferences
    // --------------------------------------------------------------------

    fn user_preferences() -> UserPreferences {
        UserPreferences {
            learn_ahead_minutes: 20,
            day_start_hour: 4,
            timezone: "Europe/London".to_string(),
            timebox_time_limit: 30,
        }
    }

    #[test]
    fn preferences_requested_emits_get() {
        let mut model = authenticated_model();
        let effects = update(Event::PreferencesRequested, &mut model);
        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "GET");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/preferences"
                );
                assert!(req
                    .operation
                    .headers
                    .iter()
                    .any(|h| h.name.eq_ignore_ascii_case("authorization")));
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    #[test]
    fn preferences_result_populates_view() {
        let mut model = authenticated_model();
        let response = ResponseBuilder::ok().body(user_preferences()).build();
        let _ = update(Event::PreferencesResult(Ok(response)), &mut model);
        let vm = Anjuman.view(&model);
        let p = vm.preferences.expect("preferences");
        assert_eq!(p.learn_ahead_minutes, 20);
        assert_eq!(p.day_start_hour, 4);
        assert_eq!(p.timezone, "Europe/London");
        assert_eq!(p.timebox_time_limit, 30);
    }

    #[test]
    fn preferences_save_emits_patch_with_body() {
        let mut model = authenticated_model();
        let effects = update(
            Event::PreferencesSave {
                learn_ahead_minutes: Some(30),
                day_start_hour: Some(3),
                timezone: Some("UTC".to_string()),
                timebox_time_limit: None,
            },
            &mut model,
        );
        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "PATCH");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/preferences"
                );
                let body: UpdatePreferences =
                    serde_json::from_slice(&req.operation.body).expect("body is JSON");
                assert_eq!(body.learn_ahead_minutes, Some(30));
                assert_eq!(body.day_start_hour, Some(3));
                assert_eq!(body.timezone.as_deref(), Some("UTC"));
                assert_eq!(body.timebox_time_limit, None);
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    #[test]
    fn preferences_saved_updates_view() {
        let mut model = authenticated_model();
        let response = ResponseBuilder::ok()
            .body(UserPreferences {
                learn_ahead_minutes: 40,
                day_start_hour: 5,
                timezone: "UTC".to_string(),
                timebox_time_limit: 0,
            })
            .build();
        let _ = update(Event::PreferencesSaved(Ok(response)), &mut model);
        let vm = Anjuman.view(&model);
        assert_eq!(vm.preferences.expect("preferences").learn_ahead_minutes, 40);
    }

    #[test]
    fn preferences_error_surfaces() {
        let mut model = authenticated_model();
        let err = crux_http::testing::rejection::<UserPreferences>(400, "bad").unwrap_err();
        let _ = update(Event::PreferencesResult(Err(err)), &mut model);
        let vm = Anjuman.view(&model);
        assert!(vm.preferences_error.is_some());
    }

    // --------------------------------------------------------------------
    // US-4.13 — notes browser
    // --------------------------------------------------------------------

    /// `NotesRequested` emits `GET /notes` with the folded query + bearer.
    #[test]
    fn notes_requested_emits_get_with_query() {
        let mut model = authenticated_model();
        let filter = NoteBrowserFilter {
            deck_ids: vec![5],
            note_type_ids: vec![1],
            q: Some("hola".to_string()),
            tags: vec!["biology".to_string()],
            sort: "created_at".to_string(),
            page: 1,
            per_page: 25,
        };
        let effects = update(Event::NotesRequested { filter }, &mut model);

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "GET");
                let url = req.operation.url.to_string();
                assert!(url.starts_with("http://127.0.0.1:3000/notes?"), "url = {url}");
                assert!(url.contains("deck_id=5"), "url = {url}");
                assert!(url.contains("note_type_id=1"), "url = {url}");
                assert!(url.contains("q=hola"), "url = {url}");
                assert!(url.contains("tag=biology"), "url = {url}");
                assert!(url.contains("page=1"), "url = {url}");
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
        assert_eq!(model.notes_filter.as_ref().map(|f| f.deck_ids.clone()), Some(vec![5]));
    }

    /// Pure pagination (same filter, different page) keeps the requested page.
    #[test]
    fn notes_requested_honors_page_when_filter_unchanged() {
        let mut model = authenticated_model();
        model.notes_filter = Some(NoteBrowserFilter {
            deck_ids: vec![5],
            sort: "created_at".to_string(),
            page: 1,
            per_page: 25,
            ..NoteBrowserFilter::default()
        });

        let filter = NoteBrowserFilter {
            deck_ids: vec![5],
            sort: "created_at".to_string(),
            page: 3,
            per_page: 25,
            ..NoteBrowserFilter::default()
        };
        let effects = update(Event::NotesRequested { filter }, &mut model);

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert!(req.operation.url.to_string().contains("page=3"));
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// A non-page filter change resets to page 1 regardless of the sent page.
    #[test]
    fn notes_requested_resets_page_on_filter_change() {
        let mut model = authenticated_model();
        model.notes_filter = Some(NoteBrowserFilter {
            deck_ids: vec![5],
            sort: "created_at".to_string(),
            page: 1,
            per_page: 25,
            ..NoteBrowserFilter::default()
        });

        let filter = NoteBrowserFilter {
            deck_ids: vec![9],
            sort: "created_at".to_string(),
            page: 5,
            per_page: 25,
            ..NoteBrowserFilter::default()
        };
        let effects = update(Event::NotesRequested { filter }, &mut model);

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert!(
                    req.operation.url.to_string().contains("page=1"),
                    "page should reset to 1, url = {}",
                    req.operation.url
                );
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `NotesResult(Ok)` populates the page fields and flattens fields + tags into
    /// the view.
    #[test]
    fn notes_result_populates_view() {
        let mut model = authenticated_model();
        let page = NoteBrowserPage {
            notes: vec![note(1), note(2)],
            page: 1,
            per_page: 50,
            total: 2,
        };
        let response = ResponseBuilder::ok().body(page).build();
        let _ = update(Event::NotesResult(Ok(response)), &mut model);

        assert_eq!(model.notes.len(), 2);
        assert_eq!(model.notes_total, 2);
        assert!(model.notes_error.is_none());

        let vm = Anjuman.view(&model);
        assert_eq!(vm.notes.len(), 2);
        assert_eq!(vm.notes_total, 2);
        assert_eq!(vm.notes[0].id, 1);
        assert_eq!(vm.notes[0].note_type_name, "Basic");
        assert_eq!(vm.notes[0].fields.get("Front").map(|s| s.as_str()), Some("hola"));
        assert_eq!(vm.notes[0].tags, vec!["spanish".to_string()]);
    }

    /// `NoteView::from(&NoteResponse)` carries the resolved sort field through so
    /// the shell can render it without resolving the note type's field itself.
    #[test]
    fn note_view_carries_sort_field() {
        let r = note(1);
        assert_eq!(r.sort_field.as_deref(), Some("hola"));

        let v = NoteView::from(&r);
        assert_eq!(v.sort_field.as_deref(), Some("hola"));

        // A missing sort field (no value to resolve) maps to `None`.
        let mut none = note(2);
        none.sort_field = None;
        assert_eq!(NoteView::from(&none).sort_field, None);
    }

    /// `NoteView::from(&NoteResponse)` carries the note-level suspend/bury state
    /// through so the shell can render true toggles (not one-way buttons).
    #[test]
    fn note_view_carries_note_suspended_and_buried() {
        let mut r = note(1);
        assert!(!r.note_suspended);
        assert!(!r.note_buried);

        let v = NoteView::from(&r);
        assert!(!v.note_suspended);
        assert!(!v.note_buried);

        r.note_suspended = true;
        r.note_buried = true;
        let v = NoteView::from(&r);
        assert!(v.note_suspended);
        assert!(v.note_buried);
    }

    /// `NoteView::from(&NoteResponse)` carries the note's card count (the number
    /// of generated cards) through, derived from the wire `cards` length.
    #[test]
    fn note_view_carries_card_count() {
        let mut r = note(1);
        r.cards = vec![
            CardSummary {
                id: 1,
                template_id: 1,
                template_name: "Card 1".to_string(),
                deck_id: 1,
                front: "f".to_string(),
                back: "b".to_string(),
            },
            CardSummary {
                id: 2,
                template_id: 2,
                template_name: "Card 2".to_string(),
                deck_id: 1,
                front: "f".to_string(),
                back: "b".to_string(),
            },
        ];
        assert_eq!(NoteView::from(&r).card_count, 2);
    }

    /// `NoteView::from(&NoteResponse)` carries the note's deck (the first card's
    /// deck) for the duplicate-note prefill, and `None` when it has no cards.
    #[test]
    fn note_view_carries_deck_id_for_duplicate_prefill() {
        let mut r = note(1);
        r.cards = vec![
            CardSummary {
                id: 1,
                template_id: 1,
                template_name: "Card 1".to_string(),
                deck_id: 7,
                front: "f".to_string(),
                back: "b".to_string(),
            },
            CardSummary {
                id: 2,
                template_id: 2,
                template_name: "Card 2".to_string(),
                deck_id: 8,
                front: "f".to_string(),
                back: "b".to_string(),
            },
        ];
        assert_eq!(NoteView::from(&r).deck_id, Some(7));

        // No cards → no deck.
        let mut empty = note(2);
        empty.cards = vec![];
        assert_eq!(NoteView::from(&empty).deck_id, None);
    }

    /// `CardBrowserView::from(&CardBrowserResponse)` carries the note's card
    /// count through (mapped from the wire `card_count` field).
    #[test]
    fn card_browser_view_carries_card_count() {
        let mut c = browser_card(11);
        c.card_count = 3;
        assert_eq!(CardBrowserView::from(&c).card_count, 3);
    }

    /// `CardBrowserView::from(&CardBrowserResponse)` carries the stored new-card
    /// queue position through (`Some` for new cards, `None` otherwise).
    #[test]
    fn card_browser_view_carries_position() {
        let mut c = browser_card(11);
        c.position = None;
        assert_eq!(CardBrowserView::from(&c).position, None);

        c.position = Some(42);
        assert_eq!(CardBrowserView::from(&c).position, Some(42));
    }

    /// `CardBrowserView::from(&CardBrowserResponse)` maps the wire string-keyed
    /// `predicted_interval` into an i32-keyed map for the Grade dialog.
    #[test]
    fn card_browser_view_carries_predicted_interval() {
        let mut c = browser_card(11);
        c.predicted_interval = Some(
            [("1".to_string(), 60), ("2".to_string(), 600)]
                .into_iter()
                .collect(),
        );
        let v = CardBrowserView::from(&c);
        let m = v.predicted_interval.expect("predicted_interval mapped");
        assert_eq!(m.get(&1), Some(&60));
        assert_eq!(m.get(&2), Some(&600));
    }

    /// `NoteBrowserSelectNote` records the selection; an unknown id clears it.
    #[test]
    fn note_browser_select_note_records_selection() {
        let mut model = authenticated_model();
        model.notes = vec![note(1), note(2)];

        let _ = update(Event::NoteBrowserSelectNote { note_id: 2 }, &mut model);
        assert_eq!(model.notes_selected.as_ref().map(|n| n.id), Some(2));

        let _ = update(Event::NoteBrowserSelectNote { note_id: 999 }, &mut model);
        assert!(model.notes_selected.is_none());
    }

    /// A list refresh that no longer contains the selected note clears
    /// `notes_selected`.
    #[test]
    fn notes_selected_resyncs_after_list_refresh() {
        let mut model = authenticated_model();
        model.notes = vec![note(1), note(2)];
        model.notes_selected = Some(note(2));

        // The refreshed page contains only note 1 (not 2).
        let page = NoteBrowserPage {
            notes: vec![note(1)],
            page: 1,
            per_page: 50,
            total: 1,
        };
        let response = ResponseBuilder::ok().body(page).build();
        let _ = update(Event::NotesResult(Ok(response)), &mut model);

        assert!(model.notes_selected.is_none());
    }

    /// A list refresh that still contains the selected note re-selects it from the
    /// fresh data (not a stale clone).
    #[test]
    fn notes_selected_resyncs_to_fresh_data() {
        let mut model = authenticated_model();
        model.notes = vec![note(1)];
        model.notes_selected = Some(note(1));

        // Same note id, but with changed fields (e.g. an edit).
        let mut edited = note(1);
        edited.fields.insert("Front".to_string(), serde_json::Value::String("edited".to_string()));
        let page = NoteBrowserPage {
            notes: vec![edited],
            page: 1,
            per_page: 50,
            total: 1,
        };
        let response = ResponseBuilder::ok().body(page).build();
        let _ = update(Event::NotesResult(Ok(response)), &mut model);

        let sel = model.notes_selected.as_ref().expect("still selected");
        assert_eq!(sel.id, 1);
        assert_eq!(
            sel.fields.get("Front"),
            Some(&serde_json::Value::String("edited".to_string()))
        );
    }

    /// `NoteCreate` emits `POST /notes` with a `CreateNote` body over string fields.
    #[test]
    fn note_create_emits_post_with_body() {
        let mut model = authenticated_model();
        let effects = update(
            Event::NoteCreate {
                note_type_id: 1,
                deck_id: 9,
                fields: [("Front".to_string(), "hola".to_string())].into_iter().collect(),
                tags: vec!["biology".to_string(), "cells".to_string()],
            },
            &mut model,
        );

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "POST");
                assert_eq!(req.operation.url.as_str(), "http://127.0.0.1:3000/notes");
                let body: CreateNote =
                    serde_json::from_slice(&req.operation.body).expect("body JSON");
                assert_eq!(body.note_type_id, 1);
                assert_eq!(body.deck_id, 9);
                assert_eq!(body.fields.get("Front"), Some(&serde_json::Value::String("hola".into())));
                assert_eq!(body.tags, vec!["biology".to_string(), "cells".to_string()]);
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `NoteSave` emits `PATCH /notes/{id}` with an `UpdateNote` body.
    #[test]
    fn note_save_emits_patch_with_body() {
        let mut model = authenticated_model();
        let effects = update(
            Event::NoteSave {
                note_id: 7,
                note_type_id: Some(2),
                fields: Some([("Back".to_string(), "hello".to_string())].into_iter().collect()),
            },
            &mut model,
        );

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "PATCH");
                assert_eq!(req.operation.url.as_str(), "http://127.0.0.1:3000/notes/7");
                let body: UpdateNote =
                    serde_json::from_slice(&req.operation.body).expect("body JSON");
                assert_eq!(body.note_type_id, Some(2));
                assert!(body.fields.is_some());
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `NoteDelete` emits `DELETE /notes/{id}`.
    #[test]
    fn note_delete_emits_delete() {
        let mut model = authenticated_model();
        let effects = update(Event::NoteDelete { note_id: 7 }, &mut model);

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "DELETE");
                assert_eq!(req.operation.url.as_str(), "http://127.0.0.1:3000/notes/7");
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `NoteAddTags` emits `POST /notes/{id}/tags` with an `AddTags` body.
    #[test]
    fn note_add_tags_emits_post_with_body() {
        let mut model = authenticated_model();
        let effects = update(
            Event::NoteAddTags {
                note_id: 7,
                tags: vec!["biology".to_string(), "cells".to_string()],
            },
            &mut model,
        );

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "POST");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/notes/7/tags"
                );
                let auth = req
                    .operation
                    .headers
                    .iter()
                    .find(|h| h.name.eq_ignore_ascii_case("authorization"))
                    .expect("authorization header");
                assert_eq!(auth.value, "Bearer jwt-token");
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// `NoteRemoveTags` emits `DELETE /notes/{id}/tags` with a `RemoveTags` body.
    #[test]
    fn note_remove_tags_emits_delete_with_body() {
        let mut model = authenticated_model();
        let effects = update(
            Event::NoteRemoveTags {
                note_id: 7,
                tags: vec!["biology".to_string()],
            },
            &mut model,
        );

        match effects.as_slice() {
            [Effect::Http(req)] => {
                assert_eq!(req.operation.method.as_str(), "DELETE");
                assert_eq!(
                    req.operation.url.as_str(),
                    "http://127.0.0.1:3000/notes/7/tags"
                );
            }
            other => panic!("expected one Http effect, got {other:?}"),
        }
    }

    /// A successful note create clears the error and re-renders (the re-fetch is a
    /// chained `NotesRequested` command, not an effect here).
    #[test]
    fn note_created_clears_error_and_renders() {
        let mut model = authenticated_model();
        let response = ResponseBuilder::ok().body(note(3)).build();
        let effects = update(Event::NoteCreated(Ok(response)), &mut model);

        assert!(model.notes_error.is_none());
        assert!(effects.iter().any(|e| matches!(e, Effect::Render(_))));
    }

    /// `NoteCreated(Ok)` re-fetches **both** the notes list and the card browser
    /// (the new note's generated cards must appear without toggling views).
    #[test]
    fn note_created_refreshes_both_notes_and_browser() {
        let mut model = authenticated_model();
        model.notes_filter = Some(NoteBrowserFilter::default());
        model.browser_filter = Some(CardBrowserFilter::default());

        let app = Anjuman::default();
        let response = ResponseBuilder::ok().body(note(3)).build();
        let mut command = app.update(Event::NoteCreated(Ok(response)), &mut model);

        let events: Vec<Event> = command.events().collect();
        assert!(
            events.iter().any(|e| matches!(e, Event::NotesRequested { .. })),
            "NoteCreated should re-fetch notes, got {events:?}"
        );
        assert!(
            events.iter().any(|e| matches!(e, Event::CardsRequested { .. })),
            "NoteCreated should re-fetch cards, got {events:?}"
        );
    }

    /// `NoteSaved(Ok)` also re-fetches the distinct tag namespace (a saved note's
    /// tags may have introduced a new tag name).
    #[test]
    fn note_saved_refreshes_tags() {
        let mut model = authenticated_model();
        model.notes_filter = Some(NoteBrowserFilter::default());
        model.browser_filter = Some(CardBrowserFilter::default());

        let app = Anjuman::default();
        let response = ResponseBuilder::ok().body(note(1)).build();
        let mut command = app.update(Event::NoteSaved(Ok(response)), &mut model);

        let events: Vec<Event> = command.events().collect();
        assert!(
            events.iter().any(|e| matches!(e, Event::TagsRequested)),
            "should re-fetch tags, got {events:?}"
        );
    }

    /// `NoteTagsChanged(Ok)` also re-fetches the distinct tag namespace.
    #[test]
    fn note_tags_changed_refreshes_tags() {
        let mut model = authenticated_model();
        model.notes_filter = Some(NoteBrowserFilter::default());
        model.browser_filter = Some(CardBrowserFilter::default());

        let app = Anjuman::default();
        let response = ResponseBuilder::ok().body(Vec::<Tag>::new()).build();
        let mut command = app.update(Event::NoteTagsChanged(Ok(response)), &mut model);

        let events: Vec<Event> = command.events().collect();
        assert!(
            events.iter().any(|e| matches!(e, Event::TagsRequested)),
            "should re-fetch tags, got {events:?}"
        );
    }
}
