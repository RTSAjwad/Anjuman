//! Server-local mirror enums for the Postgres `ENUM` column types.
//!
//! sqlx's compile-time `query!`/`query_as!` macros cannot map a custom Postgres
//! `ENUM` directly to a Rust type (see `TypeChecking::return_type_for_id`,
//! which only knows a fixed built-in list). So enum columns are handled with:
//!
//! - **Reads** — an explicit type override in the SQL, e.g.
//!   `role as "role!: DbUserRole"`. sqlx decodes the enum into the `Db*` type
//!   here (thanks to `#[derive(sqlx::Type)]`), keeping the column `NOT NULL`
//!   and avoiding any `.parse()` round-trip.
//! - **Writes** — the enum's lowercase string via `.as_str()`, cast on the SQL
//!   side (`$1::text::user_role`), since the compile-time macros can't accept
//!   a custom enum as a binding directly.
//!
//! These enums deliberately mirror (not reuse) the `anjuman_contracts` enums so
//! that `contracts` stays free of any `sqlx` dependency. Convert to/from the
//! contract types at the handler boundary.

use sqlx::Type;

/// Mirrors the `user_role` enum (`admin`, `teacher`, `student`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Type)]
#[sqlx(type_name = "user_role", rename_all = "lowercase")]
pub enum DbUserRole {
    Admin,
    Teacher,
    Student,
}

/// Mirrors the `membership_role` enum (`teacher`, `student`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Type)]
#[sqlx(type_name = "membership_role", rename_all = "lowercase")]
pub enum DbMembershipRole {
    Teacher,
    Student,
}

/// Mirrors the `card_state` enum (`new`, `learning`, `review`, `relearning`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Type)]
#[sqlx(type_name = "card_state", rename_all = "lowercase")]
pub enum DbCardState {
    New,
    Learning,
    Review,
    Relearning,
}

/// Mirrors the `step_kind` enum (`learning`, `relearning`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Type)]
#[sqlx(type_name = "step_kind", rename_all = "lowercase")]
pub enum DbStepKind {
    Learning,
    Relearning,
}

/// Mirrors the `note_type_kind` enum (`standard`, `cloze`). Drives cloze card
/// generation in the Anki importer (Phase 2) and renderer (Phase 3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Type)]
#[sqlx(type_name = "note_type_kind", rename_all = "lowercase")]
pub enum DbNoteTypeKind {
    Standard,
    Cloze,
}

/// Mirrors the `leech_action` enum (`tag_only`, `suspend_card`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Type)]
#[sqlx(type_name = "leech_action", rename_all = "snake_case")]
pub enum DbLeechAction {
    TagOnly,
    SuspendCard,
}

/// Mirrors the `limit_mode` enum (`preset`, `this_deck`, `today_only`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Type)]
#[sqlx(type_name = "limit_mode", rename_all = "snake_case")]
pub enum DbLimitMode {
    Preset,
    ThisDeck,
    TodayOnly,
}

/// Mirrors the `new_gather_order` enum (`deck`, `deck_then_random_notes`,
/// `ascending`, `descending`, `random_notes`, `random_cards`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Type)]
#[sqlx(type_name = "new_gather_order", rename_all = "snake_case")]
pub enum DbNewGatherOrder {
    Deck,
    DeckThenRandomNotes,
    Ascending,
    Descending,
    RandomNotes,
    RandomCards,
}

/// Mirrors the `new_sort_order` enum (`card_type_then_gathered`, `gathered`,
/// `card_type_then_random`, `random_note_then_card_type`, `random`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Type)]
#[sqlx(type_name = "new_sort_order", rename_all = "snake_case")]
pub enum DbNewSortOrder {
    CardTypeThenGathered,
    Gathered,
    CardTypeThenRandom,
    RandomNoteThenCardType,
    Random,
}

/// Mirrors the `new_review_order` enum (`mix`, `before`, `after`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Type)]
#[sqlx(type_name = "new_review_order", rename_all = "snake_case")]
pub enum DbNewReviewOrder {
    Mix,
    Before,
    After,
}

/// Mirrors the `interday_order` enum (`mix`, `before`, `after`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Type)]
#[sqlx(type_name = "interday_order", rename_all = "snake_case")]
pub enum DbInterdayOrder {
    Mix,
    Before,
    After,
}

/// Mirrors the `review_sort_order` enum (13 in-app review-sort options).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Type)]
#[sqlx(type_name = "review_sort_order", rename_all = "snake_case")]
pub enum DbReviewSortOrder {
    DueThenRandom,
    DueThenDeck,
    DeckThenDue,
    AscendingInterval,
    DescendingInterval,
    EasyFirst,
    DifficultFirst,
    AscendingRetrievability,
    DescendingRetrievability,
    RelativeOverdueness,
    Random,
    OrderAdded,
    LatestAddedFirst,
}

/// Mirrors the `insertion_order` enum (`sequential`, `random`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Type)]
#[sqlx(type_name = "insertion_order", rename_all = "snake_case")]
pub enum DbInsertionOrder {
    Sequential,
    Random,
}

/// Mirrors the `auto_advance_question_action` enum (`show_answer`, `show_card`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Type)]
#[sqlx(type_name = "auto_advance_question_action", rename_all = "snake_case")]
pub enum DbAutoAdvanceQuestionAction {
    ShowAnswer,
    ShowCard,
}

/// Mirrors the `auto_advance_answer_action` enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Type)]
#[sqlx(type_name = "auto_advance_answer_action", rename_all = "snake_case")]
pub enum DbAutoAdvanceAnswerAction {
    BuryCard,
    AnswerAgain,
    AnswerGood,
    AnswerHard,
    ShowReminder,
}

// ---------------------------------------------------------------------------
// Conversions (server-local DB enums <-> contract enum / application strings)
// ---------------------------------------------------------------------------

impl From<anjuman_contracts::UserRole> for DbUserRole {
    fn from(r: anjuman_contracts::UserRole) -> Self {
        match r {
            anjuman_contracts::UserRole::Admin => DbUserRole::Admin,
            anjuman_contracts::UserRole::Teacher => DbUserRole::Teacher,
            anjuman_contracts::UserRole::Student => DbUserRole::Student,
        }
    }
}

impl From<DbUserRole> for anjuman_contracts::UserRole {
    fn from(r: DbUserRole) -> Self {
        match r {
            DbUserRole::Admin => anjuman_contracts::UserRole::Admin,
            DbUserRole::Teacher => anjuman_contracts::UserRole::Teacher,
            DbUserRole::Student => anjuman_contracts::UserRole::Student,
        }
    }
}

impl From<DbMembershipRole> for anjuman_contracts::UserRole {
    fn from(r: DbMembershipRole) -> Self {
        match r {
            DbMembershipRole::Teacher => anjuman_contracts::UserRole::Teacher,
            DbMembershipRole::Student => anjuman_contracts::UserRole::Student,
        }
    }
}

impl From<DbUserRole> for DbMembershipRole {
    fn from(r: DbUserRole) -> Self {
        match r {
            DbUserRole::Teacher => DbMembershipRole::Teacher,
            // Students and admins both fall through to Student; `admin` is
            // rejected by callers before this conversion is used.
            _ => DbMembershipRole::Student,
        }
    }
}

impl DbUserRole {
    /// The role as a lowercase string (e.g. `"teacher"`), used to bind enum
    /// columns via a `::user_role` SQL cast in `query!` macros.
    pub fn as_str(self) -> &'static str {
        match self {
            DbUserRole::Admin => "admin",
            DbUserRole::Teacher => "teacher",
            DbUserRole::Student => "student",
        }
    }
}

impl DbMembershipRole {
    /// The role as a lowercase string (e.g. `"student"`).
    pub fn as_str(self) -> &'static str {
        match self {
            DbMembershipRole::Teacher => "teacher",
            DbMembershipRole::Student => "student",
        }
    }
}

impl From<anjuman_contracts::deck_options::LeechAction> for DbLeechAction {
    fn from(a: anjuman_contracts::deck_options::LeechAction) -> Self {
        match a {
            anjuman_contracts::deck_options::LeechAction::TagOnly => DbLeechAction::TagOnly,
            anjuman_contracts::deck_options::LeechAction::SuspendCard => DbLeechAction::SuspendCard,
        }
    }
}

impl From<DbLeechAction> for anjuman_contracts::deck_options::LeechAction {
    fn from(a: DbLeechAction) -> Self {
        match a {
            DbLeechAction::TagOnly => anjuman_contracts::deck_options::LeechAction::TagOnly,
            DbLeechAction::SuspendCard => {
                anjuman_contracts::deck_options::LeechAction::SuspendCard
            }
        }
    }
}

impl DbLeechAction {
    /// The action as a lowercase string (e.g. `"suspend_card"`), for binding
    /// enum columns via a `::leech_action` SQL cast in `query!` macros.
    pub fn as_str(self) -> &'static str {
        match self {
            DbLeechAction::TagOnly => "tag_only",
            DbLeechAction::SuspendCard => "suspend_card",
        }
    }
}

impl From<anjuman_contracts::decks::LimitMode> for DbLimitMode {
    fn from(m: anjuman_contracts::decks::LimitMode) -> Self {
        match m {
            anjuman_contracts::decks::LimitMode::Preset => DbLimitMode::Preset,
            anjuman_contracts::decks::LimitMode::ThisDeck => DbLimitMode::ThisDeck,
            anjuman_contracts::decks::LimitMode::TodayOnly => DbLimitMode::TodayOnly,
        }
    }
}

impl From<DbLimitMode> for anjuman_contracts::decks::LimitMode {
    fn from(m: DbLimitMode) -> Self {
        match m {
            DbLimitMode::Preset => anjuman_contracts::decks::LimitMode::Preset,
            DbLimitMode::ThisDeck => anjuman_contracts::decks::LimitMode::ThisDeck,
            DbLimitMode::TodayOnly => anjuman_contracts::decks::LimitMode::TodayOnly,
        }
    }
}

impl DbLimitMode {
    /// The mode as a lowercase string, for binding enum columns via a
    /// `::limit_mode` SQL cast in `query!` macros.
    pub fn as_str(self) -> &'static str {
        match self {
            DbLimitMode::Preset => "preset",
            DbLimitMode::ThisDeck => "this_deck",
            DbLimitMode::TodayOnly => "today_only",
        }
    }
}

impl From<anjuman_contracts::deck_options::NewGatherOrder> for DbNewGatherOrder {
    fn from(o: anjuman_contracts::deck_options::NewGatherOrder) -> Self {
        match o {
            anjuman_contracts::deck_options::NewGatherOrder::Deck => DbNewGatherOrder::Deck,
            anjuman_contracts::deck_options::NewGatherOrder::DeckThenRandomNotes => {
                DbNewGatherOrder::DeckThenRandomNotes
            }
            anjuman_contracts::deck_options::NewGatherOrder::Ascending => DbNewGatherOrder::Ascending,
            anjuman_contracts::deck_options::NewGatherOrder::Descending => DbNewGatherOrder::Descending,
            anjuman_contracts::deck_options::NewGatherOrder::RandomNotes => DbNewGatherOrder::RandomNotes,
            anjuman_contracts::deck_options::NewGatherOrder::RandomCards => DbNewGatherOrder::RandomCards,
        }
    }
}

impl From<DbNewGatherOrder> for anjuman_contracts::deck_options::NewGatherOrder {
    fn from(o: DbNewGatherOrder) -> Self {
        match o {
            DbNewGatherOrder::Deck => anjuman_contracts::deck_options::NewGatherOrder::Deck,
            DbNewGatherOrder::DeckThenRandomNotes => {
                anjuman_contracts::deck_options::NewGatherOrder::DeckThenRandomNotes
            }
            DbNewGatherOrder::Ascending => anjuman_contracts::deck_options::NewGatherOrder::Ascending,
            DbNewGatherOrder::Descending => anjuman_contracts::deck_options::NewGatherOrder::Descending,
            DbNewGatherOrder::RandomNotes => anjuman_contracts::deck_options::NewGatherOrder::RandomNotes,
            DbNewGatherOrder::RandomCards => anjuman_contracts::deck_options::NewGatherOrder::RandomCards,
        }
    }
}

impl DbNewGatherOrder {
    /// The order as a lowercase string, for binding enum columns via a
    /// `::new_gather_order` SQL cast in `query!` macros.
    pub fn as_str(self) -> &'static str {
        match self {
            DbNewGatherOrder::Deck => "deck",
            DbNewGatherOrder::DeckThenRandomNotes => "deck_then_random_notes",
            DbNewGatherOrder::Ascending => "ascending",
            DbNewGatherOrder::Descending => "descending",
            DbNewGatherOrder::RandomNotes => "random_notes",
            DbNewGatherOrder::RandomCards => "random_cards",
        }
    }
}

impl From<anjuman_contracts::deck_options::NewSortOrder> for DbNewSortOrder {
    fn from(o: anjuman_contracts::deck_options::NewSortOrder) -> Self {
        match o {
            anjuman_contracts::deck_options::NewSortOrder::CardTypeThenGathered => {
                DbNewSortOrder::CardTypeThenGathered
            }
            anjuman_contracts::deck_options::NewSortOrder::Gathered => DbNewSortOrder::Gathered,
            anjuman_contracts::deck_options::NewSortOrder::CardTypeThenRandom => {
                DbNewSortOrder::CardTypeThenRandom
            }
            anjuman_contracts::deck_options::NewSortOrder::RandomNoteThenCardType => {
                DbNewSortOrder::RandomNoteThenCardType
            }
            anjuman_contracts::deck_options::NewSortOrder::Random => DbNewSortOrder::Random,
        }
    }
}

impl From<DbNewSortOrder> for anjuman_contracts::deck_options::NewSortOrder {
    fn from(o: DbNewSortOrder) -> Self {
        match o {
            DbNewSortOrder::CardTypeThenGathered => {
                anjuman_contracts::deck_options::NewSortOrder::CardTypeThenGathered
            }
            DbNewSortOrder::Gathered => anjuman_contracts::deck_options::NewSortOrder::Gathered,
            DbNewSortOrder::CardTypeThenRandom => {
                anjuman_contracts::deck_options::NewSortOrder::CardTypeThenRandom
            }
            DbNewSortOrder::RandomNoteThenCardType => {
                anjuman_contracts::deck_options::NewSortOrder::RandomNoteThenCardType
            }
            DbNewSortOrder::Random => anjuman_contracts::deck_options::NewSortOrder::Random,
        }
    }
}

impl DbNewSortOrder {
    /// The order as a lowercase string, for binding enum columns via a
    /// `::new_sort_order` SQL cast in `query!` macros.
    pub fn as_str(self) -> &'static str {
        match self {
            DbNewSortOrder::CardTypeThenGathered => "card_type_then_gathered",
            DbNewSortOrder::Gathered => "gathered",
            DbNewSortOrder::CardTypeThenRandom => "card_type_then_random",
            DbNewSortOrder::RandomNoteThenCardType => "random_note_then_card_type",
            DbNewSortOrder::Random => "random",
        }
    }
}

impl From<anjuman_contracts::deck_options::NewReviewOrder> for DbNewReviewOrder {
    fn from(o: anjuman_contracts::deck_options::NewReviewOrder) -> Self {
        match o {
            anjuman_contracts::deck_options::NewReviewOrder::Mix => DbNewReviewOrder::Mix,
            anjuman_contracts::deck_options::NewReviewOrder::Before => DbNewReviewOrder::Before,
            anjuman_contracts::deck_options::NewReviewOrder::After => DbNewReviewOrder::After,
        }
    }
}

impl From<DbNewReviewOrder> for anjuman_contracts::deck_options::NewReviewOrder {
    fn from(o: DbNewReviewOrder) -> Self {
        match o {
            DbNewReviewOrder::Mix => anjuman_contracts::deck_options::NewReviewOrder::Mix,
            DbNewReviewOrder::Before => anjuman_contracts::deck_options::NewReviewOrder::Before,
            DbNewReviewOrder::After => anjuman_contracts::deck_options::NewReviewOrder::After,
        }
    }
}

impl DbNewReviewOrder {
    /// The order as a lowercase string, for binding enum columns via a
    /// `::new_review_order` SQL cast in `query!` macros.
    pub fn as_str(self) -> &'static str {
        match self {
            DbNewReviewOrder::Mix => "mix",
            DbNewReviewOrder::Before => "before",
            DbNewReviewOrder::After => "after",
        }
    }
}

impl From<anjuman_contracts::deck_options::InterdayOrder> for DbInterdayOrder {
    fn from(o: anjuman_contracts::deck_options::InterdayOrder) -> Self {
        match o {
            anjuman_contracts::deck_options::InterdayOrder::Mix => DbInterdayOrder::Mix,
            anjuman_contracts::deck_options::InterdayOrder::Before => DbInterdayOrder::Before,
            anjuman_contracts::deck_options::InterdayOrder::After => DbInterdayOrder::After,
        }
    }
}

impl From<DbInterdayOrder> for anjuman_contracts::deck_options::InterdayOrder {
    fn from(o: DbInterdayOrder) -> Self {
        match o {
            DbInterdayOrder::Mix => anjuman_contracts::deck_options::InterdayOrder::Mix,
            DbInterdayOrder::Before => anjuman_contracts::deck_options::InterdayOrder::Before,
            DbInterdayOrder::After => anjuman_contracts::deck_options::InterdayOrder::After,
        }
    }
}

impl DbInterdayOrder {
    /// The order as a lowercase string, for binding enum columns via a
    /// `::interday_order` SQL cast in `query!` macros.
    pub fn as_str(self) -> &'static str {
        match self {
            DbInterdayOrder::Mix => "mix",
            DbInterdayOrder::Before => "before",
            DbInterdayOrder::After => "after",
        }
    }
}

impl From<anjuman_contracts::deck_options::ReviewSortOrder> for DbReviewSortOrder {
    fn from(o: anjuman_contracts::deck_options::ReviewSortOrder) -> Self {
        use anjuman_contracts::deck_options::ReviewSortOrder as R;
        use DbReviewSortOrder as D;
        match o {
            R::DueThenRandom => D::DueThenRandom,
            R::DueThenDeck => D::DueThenDeck,
            R::DeckThenDue => D::DeckThenDue,
            R::AscendingInterval => D::AscendingInterval,
            R::DescendingInterval => D::DescendingInterval,
            R::EasyFirst => D::EasyFirst,
            R::DifficultFirst => D::DifficultFirst,
            R::AscendingRetrievability => D::AscendingRetrievability,
            R::DescendingRetrievability => D::DescendingRetrievability,
            R::RelativeOverdueness => D::RelativeOverdueness,
            R::Random => D::Random,
            R::OrderAdded => D::OrderAdded,
            R::LatestAddedFirst => D::LatestAddedFirst,
        }
    }
}

impl From<DbReviewSortOrder> for anjuman_contracts::deck_options::ReviewSortOrder {
    fn from(o: DbReviewSortOrder) -> Self {
        use anjuman_contracts::deck_options::ReviewSortOrder as R;
        use DbReviewSortOrder as D;
        match o {
            D::DueThenRandom => R::DueThenRandom,
            D::DueThenDeck => R::DueThenDeck,
            D::DeckThenDue => R::DeckThenDue,
            D::AscendingInterval => R::AscendingInterval,
            D::DescendingInterval => R::DescendingInterval,
            D::EasyFirst => R::EasyFirst,
            D::DifficultFirst => R::DifficultFirst,
            D::AscendingRetrievability => R::AscendingRetrievability,
            D::DescendingRetrievability => R::DescendingRetrievability,
            D::RelativeOverdueness => R::RelativeOverdueness,
            D::Random => R::Random,
            D::OrderAdded => R::OrderAdded,
            D::LatestAddedFirst => R::LatestAddedFirst,
        }
    }
}

impl DbReviewSortOrder {
    /// The order as a lowercase string, for binding enum columns via a
    /// `::review_sort_order` SQL cast in `query!` macros.
    pub fn as_str(self) -> &'static str {
        match self {
            DbReviewSortOrder::DueThenRandom => "due_then_random",
            DbReviewSortOrder::DueThenDeck => "due_then_deck",
            DbReviewSortOrder::DeckThenDue => "deck_then_due",
            DbReviewSortOrder::AscendingInterval => "ascending_interval",
            DbReviewSortOrder::DescendingInterval => "descending_interval",
            DbReviewSortOrder::EasyFirst => "easy_first",
            DbReviewSortOrder::DifficultFirst => "difficult_first",
            DbReviewSortOrder::AscendingRetrievability => "ascending_retrievability",
            DbReviewSortOrder::DescendingRetrievability => "descending_retrievability",
            DbReviewSortOrder::RelativeOverdueness => "relative_overdueness",
            DbReviewSortOrder::Random => "random",
            DbReviewSortOrder::OrderAdded => "order_added",
            DbReviewSortOrder::LatestAddedFirst => "latest_added_first",
        }
    }
}

impl From<anjuman_contracts::deck_options::InsertionOrder> for DbInsertionOrder {
    fn from(o: anjuman_contracts::deck_options::InsertionOrder) -> Self {
        match o {
            anjuman_contracts::deck_options::InsertionOrder::Sequential => {
                DbInsertionOrder::Sequential
            }
            anjuman_contracts::deck_options::InsertionOrder::Random => DbInsertionOrder::Random,
        }
    }
}

impl From<DbInsertionOrder> for anjuman_contracts::deck_options::InsertionOrder {
    fn from(o: DbInsertionOrder) -> Self {
        match o {
            DbInsertionOrder::Sequential => anjuman_contracts::deck_options::InsertionOrder::Sequential,
            DbInsertionOrder::Random => anjuman_contracts::deck_options::InsertionOrder::Random,
        }
    }
}

impl DbInsertionOrder {
    pub fn as_str(self) -> &'static str {
        match self {
            DbInsertionOrder::Sequential => "sequential",
            DbInsertionOrder::Random => "random",
        }
    }
}

impl From<anjuman_contracts::deck_options::AutoAdvanceQuestionAction>
    for DbAutoAdvanceQuestionAction
{
    fn from(a: anjuman_contracts::deck_options::AutoAdvanceQuestionAction) -> Self {
        match a {
            anjuman_contracts::deck_options::AutoAdvanceQuestionAction::ShowAnswer => {
                DbAutoAdvanceQuestionAction::ShowAnswer
            }
            anjuman_contracts::deck_options::AutoAdvanceQuestionAction::ShowCard => {
                DbAutoAdvanceQuestionAction::ShowCard
            }
        }
    }
}

impl From<DbAutoAdvanceQuestionAction>
    for anjuman_contracts::deck_options::AutoAdvanceQuestionAction
{
    fn from(a: DbAutoAdvanceQuestionAction) -> Self {
        match a {
            DbAutoAdvanceQuestionAction::ShowAnswer => {
                anjuman_contracts::deck_options::AutoAdvanceQuestionAction::ShowAnswer
            }
            DbAutoAdvanceQuestionAction::ShowCard => {
                anjuman_contracts::deck_options::AutoAdvanceQuestionAction::ShowCard
            }
        }
    }
}

impl DbAutoAdvanceQuestionAction {
    pub fn as_str(self) -> &'static str {
        match self {
            DbAutoAdvanceQuestionAction::ShowAnswer => "show_answer",
            DbAutoAdvanceQuestionAction::ShowCard => "show_card",
        }
    }
}

impl From<anjuman_contracts::deck_options::AutoAdvanceAnswerAction>
    for DbAutoAdvanceAnswerAction
{
    fn from(a: anjuman_contracts::deck_options::AutoAdvanceAnswerAction) -> Self {
        match a {
            anjuman_contracts::deck_options::AutoAdvanceAnswerAction::BuryCard => {
                DbAutoAdvanceAnswerAction::BuryCard
            }
            anjuman_contracts::deck_options::AutoAdvanceAnswerAction::AnswerAgain => {
                DbAutoAdvanceAnswerAction::AnswerAgain
            }
            anjuman_contracts::deck_options::AutoAdvanceAnswerAction::AnswerGood => {
                DbAutoAdvanceAnswerAction::AnswerGood
            }
            anjuman_contracts::deck_options::AutoAdvanceAnswerAction::AnswerHard => {
                DbAutoAdvanceAnswerAction::AnswerHard
            }
            anjuman_contracts::deck_options::AutoAdvanceAnswerAction::ShowReminder => {
                DbAutoAdvanceAnswerAction::ShowReminder
            }
        }
    }
}

impl From<DbAutoAdvanceAnswerAction>
    for anjuman_contracts::deck_options::AutoAdvanceAnswerAction
{
    fn from(a: DbAutoAdvanceAnswerAction) -> Self {
        match a {
            DbAutoAdvanceAnswerAction::BuryCard => {
                anjuman_contracts::deck_options::AutoAdvanceAnswerAction::BuryCard
            }
            DbAutoAdvanceAnswerAction::AnswerAgain => {
                anjuman_contracts::deck_options::AutoAdvanceAnswerAction::AnswerAgain
            }
            DbAutoAdvanceAnswerAction::AnswerGood => {
                anjuman_contracts::deck_options::AutoAdvanceAnswerAction::AnswerGood
            }
            DbAutoAdvanceAnswerAction::AnswerHard => {
                anjuman_contracts::deck_options::AutoAdvanceAnswerAction::AnswerHard
            }
            DbAutoAdvanceAnswerAction::ShowReminder => {
                anjuman_contracts::deck_options::AutoAdvanceAnswerAction::ShowReminder
            }
        }
    }
}

impl DbAutoAdvanceAnswerAction {
    pub fn as_str(self) -> &'static str {
        match self {
            DbAutoAdvanceAnswerAction::BuryCard => "bury_card",
            DbAutoAdvanceAnswerAction::AnswerAgain => "answer_again",
            DbAutoAdvanceAnswerAction::AnswerGood => "answer_good",
            DbAutoAdvanceAnswerAction::AnswerHard => "answer_hard",
            DbAutoAdvanceAnswerAction::ShowReminder => "show_reminder",
        }
    }
}

impl DbCardState {
    /// The card state as a lowercase string (e.g. `"learning"`), matching the
    /// application's existing `state: String` wire fields.
    pub fn as_str(self) -> &'static str {
        match self {
            DbCardState::New => "new",
            DbCardState::Learning => "learning",
            DbCardState::Review => "review",
            DbCardState::Relearning => "relearning",
        }
    }
}
