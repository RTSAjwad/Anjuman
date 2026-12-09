//! Smoke-test data fixture — populates the *dev* school (school 1) with enough
//! realistic, per-caller study history that the stats/analytics smoke suite has
//! something to render.
//!
//! It is deliberately **separate** from the full simulated-school seed
//! (`seed_sim`): this one touches only school 1, deck 1 ("Biology 101"), its 10
//! seed cards, and Alice (user 1, `teacher@school1.com`).
//!
//! What it guarantees:
//! - deck 1 ("Biology 101") and its 10 notes/cards exist (restored if deleted);
//! - Alice has FSRS study history replayed through the real `apply_review_at`
//!   path (so `interval_before`/`stability_before` and `reviewed_at` are set),
//!   spread across ~75 days and varied hours, with mixed ratings;
//! - at least one review today;
//! - some cards end in the `review` state with a >= 1 day interval.
//!
//! Deterministic (fixed-seed xorshift RNG) and fast (a couple hundred reviews).
//! `--reset` rebuilds only Alice's history for these 10 cards.

use chrono::{DateTime, Days, Duration, NaiveDate, Utc};
use sqlx::PgPool;

use crate::handlers::reviews::apply_review_at;

/// Alice — the teacher the smoke suite signs in as (`teacher@school1.com`).
const ALICE_ID: i64 = 1;

/// The dev-seed note types/deck/cards this fixture owns (deck 1, cards 1..=10).
const CARD_IDS: [i64; 10] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10];

/// Argon2id hash of `teach123` (matches the dev seed) so Alice can log in.
const ALICE_PASSWORD_HASH: &str =
    "$argon2id$v=19$m=19456,t=2,p=1$7ArQkDZAbK6WWtSMDD3swg$KzG8ucoLFw86POIGm9cZotQJiG/vM+R+Drsz19SgAvo";

/// Options controlling the fixture.
#[derive(Debug, Clone)]
pub struct SmokeOptions {
    /// Length of the simulated history window, ending today (60–90 recommended).
    pub days: i64,
    /// RNG seed (fixed ⇒ reproducible study pattern).
    pub seed: u64,
    /// Delete Alice's existing history for these cards first, then re-simulate.
    pub reset: bool,
}

impl Default for SmokeOptions {
    fn default() -> Self {
        SmokeOptions {
            days: 75,
            seed: 0x5EED,
            reset: false,
        }
    }
}

/// What the fixture did / what it produced.
#[derive(Debug, Clone, Default)]
pub struct SmokeSummary {
    /// Reviews inserted by this run (0 when it was a no-op).
    pub reviews_added: usize,
    /// Whether the fixture found existing history and skipped (no `--reset`).
    pub already_seeded: bool,
    pub total_reviews: i64,
    pub reviews_today: i64,
    pub distinct_days: i64,
    pub review_state_cards: i64,
    pub interval_reviews: i64,
    pub distinct_ratings: i64,
}

/// Small deterministic RNG (xorshift64*) so the pattern is reproducible without
/// pulling in an external crate.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Rng(seed.max(1))
    }
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: u64) -> u64 {
        if n == 0 {
            0
        } else {
            self.next_u64() % n
        }
    }
    fn shuffle<T>(&mut self, v: &mut [T]) {
        for i in (1..v.len()).rev() {
            let j = self.below((i + 1) as u64) as usize;
            v.swap(i, j);
        }
    }
}

/// Ensure deck 1, its note type/template, its 10 notes, and their 10 cards all
/// exist — restoring anything that was deleted. Idempotent.
async fn ensure_baseline(pool: &PgPool) -> Result<(), String> {
    // System school (owns the global default preset) + the dev school.
    sqlx::query("INSERT INTO schools (id, name) VALUES (0, 'System') ON CONFLICT DO NOTHING")
        .execute(pool)
        .await
        .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO schools (id, name) VALUES (1, 'Springfield High') ON CONFLICT DO NOTHING",
    )
    .execute(pool)
    .await
    .map_err(|e| e.to_string())?;

    // The global default deck-options preset (id 0) — re-create if a full DB
    // reset removed it. The server's `options_for_deck` falls back to it.
    sqlx::query(
        "INSERT INTO deck_options (id, school_id, name, desired_retention, new_per_day, review_per_day) \
         VALUES (0, 0, 'Default', 0.9, 20, 200) ON CONFLICT DO NOTHING",
    )
    .execute(pool)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO deck_option_steps (options_id, kind, step_index, seconds) VALUES \
         (0, 'learning', 0, 60), (0, 'learning', 1, 600), (0, 'relearning', 0, 600) \
         ON CONFLICT DO NOTHING",
    )
    .execute(pool)
    .await
    .map_err(|e| e.to_string())?;

    // Alice (teacher@school1.com, id 1).
    sqlx::query(
        "INSERT INTO users (id, school_id, email, password_hash, role, first_name, last_name) \
         VALUES (1, 1, 'teacher@school1.com', $1, 'teacher', 'Alice', 'Johnson') \
         ON CONFLICT DO NOTHING",
    )
    .bind(ALICE_PASSWORD_HASH)
    .execute(pool)
    .await
    .map_err(|e| e.to_string())?;

    // Note type 1 (Basic) + its single template.
    sqlx::query(
        "INSERT INTO note_types (id, school_id, name, field_names, sort_field, created_by) \
         VALUES (1, 1, 'Basic', '[\"Front\",\"Back\"]', 'Front', 1) ON CONFLICT DO NOTHING",
    )
    .execute(pool)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO note_type_templates (note_type_id, ord, name, front_pattern, back_pattern) \
         VALUES (1, 0, 'Card 1', '{{Front}}', '{{Front}}<hr>{{Back}}') ON CONFLICT DO NOTHING",
    )
    .execute(pool)
    .await
    .map_err(|e| e.to_string())?;

    // Deck 1 (Biology 101), owned by Alice.
    sqlx::query(
        "INSERT INTO decks (id, school_id, title, description, created_by) \
         VALUES (1, 1, 'Biology 101', 'Core biology deck', 1) ON CONFLICT DO NOTHING",
    )
    .execute(pool)
    .await
    .map_err(|e| e.to_string())?;

    // The 10 seed notes/cards (matching `0002_seed_data.sql`).
    let pairs: [(&str, &str); 10] = [
        ("What is the powerhouse of the cell?", "Mitochondria"),
        ("What is the process by which plants make food?", "Photosynthesis"),
        ("What gas do plants absorb from the atmosphere?", "Carbon dioxide"),
        ("What is the basic unit of life?", "The cell"),
        ("What organelle contains genetic material?", "Nucleus"),
        ("What is the jelly-like substance inside a cell?", "Cytoplasm"),
        ("Which organelle produces proteins?", "Ribosomes"),
        ("What is the cell membrane made of?", "Phospholipid bilayer"),
        ("What molecule carries genetic information?", "DNA"),
        ("What organelle is responsible for packaging proteins?", "Golgi apparatus"),
    ];
    let template_id: i64 = sqlx::query_scalar(
        "SELECT id FROM note_type_templates WHERE note_type_id = 1 AND ord = 0 LIMIT 1",
    )
    .fetch_one(pool)
    .await
    .map_err(|e| e.to_string())?;

    for (idx, (front, back)) in pairs.iter().enumerate() {
        let id = (idx + 1) as i64;
        let fields = serde_json::json!({ "Front": front, "Back": back });
        sqlx::query(
            "INSERT INTO notes (id, note_type_id, fields_json) VALUES ($1, 1, $2) \
             ON CONFLICT DO NOTHING",
        )
        .bind(id)
        .bind(sqlx::types::Json(fields))
        .execute(pool)
        .await
        .map_err(|e| e.to_string())?;
        sqlx::query(
            "INSERT INTO cards (id, note_id, deck_id, template_id) VALUES ($1, $1, 1, $2) \
             ON CONFLICT DO NOTHING",
        )
        .bind(id)
        .bind(template_id)
        .execute(pool)
        .await
        .map_err(|e| e.to_string())?;
    }

    Ok(())
}

/// Pick a rating for a review. New cards graduate fast (Good/Easy); mature
/// cards get a realistic mix that includes lapses (Again).
fn choose_rating(rng: &mut Rng, is_new: bool) -> i32 {
    if is_new {
        if rng.below(2) == 0 {
            3
        } else {
            4
        }
    } else {
        match rng.below(100) {
            0..=11 => 1,  // ~12% Again (lapse)
            12..=31 => 2, // ~20% Hard
            32..=87 => 3, // ~56% Good
            _ => 4,       // ~12% Easy
        }
    }
}

fn day_start(day: NaiveDate) -> DateTime<Utc> {
    day.and_hms_opt(0, 0, 0).unwrap().and_utc()
}

/// Ensure a `student_card_states` row exists (state `new`) for each card.
async fn ensure_new_states(pool: &PgPool) -> Result<(), String> {
    for card in CARD_IDS {
        sqlx::query(
            "INSERT INTO student_card_states (student_id, card_id, state, stability, difficulty, reps, lapses) \
             VALUES ($1, $2, 'new', 0.0, 0.0, 0, 0) ON CONFLICT (student_id, card_id) DO NOTHING",
        )
        .bind(ALICE_ID)
        .bind(card)
        .execute(pool)
        .await
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Delete only Alice's history for these 10 cards (leaves everything else).
async fn reset_alice(pool: &PgPool) -> Result<(), String> {
    let cards = CARD_IDS.to_vec();
    sqlx::query("DELETE FROM reviews WHERE student_id = $1 AND card_id = ANY($2)")
        .bind(ALICE_ID)
        .bind(&cards)
        .execute(pool)
        .await
        .map_err(|e| e.to_string())?;
    sqlx::query("DELETE FROM student_card_states WHERE student_id = $1 AND card_id = ANY($2)")
        .bind(ALICE_ID)
        .bind(&cards)
        .execute(pool)
        .await
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Read back the fixture's current shape.
async fn summarize(pool: &PgPool, reviews_added: usize, already_seeded: bool) -> Result<SmokeSummary, String> {
    let cards = CARD_IDS.to_vec();
    let total_reviews: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM reviews WHERE student_id = $1 AND card_id = ANY($2)",
    )
    .bind(ALICE_ID)
    .bind(&cards)
    .fetch_one(pool)
    .await
    .map_err(|e| e.to_string())?;
    let reviews_today: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM reviews WHERE student_id = $1 AND card_id = ANY($2) \
         AND reviewed_at >= DATE_TRUNC('day', NOW())",
    )
    .bind(ALICE_ID)
    .bind(&cards)
    .fetch_one(pool)
    .await
    .map_err(|e| e.to_string())?;
    let distinct_days: i64 = sqlx::query_scalar(
        "SELECT COUNT(DISTINCT DATE_TRUNC('day', reviewed_at)) FROM reviews \
         WHERE student_id = $1 AND card_id = ANY($2)",
    )
    .bind(ALICE_ID)
    .bind(&cards)
    .fetch_one(pool)
    .await
    .map_err(|e| e.to_string())?;
    let review_state_cards: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM student_card_states \
         WHERE student_id = $1 AND card_id = ANY($2) AND state = 'review'",
    )
    .bind(ALICE_ID)
    .bind(&cards)
    .fetch_one(pool)
    .await
    .map_err(|e| e.to_string())?;
    let interval_reviews: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM reviews WHERE student_id = $1 AND card_id = ANY($2) \
         AND interval_before IS NOT NULL",
    )
    .bind(ALICE_ID)
    .bind(&cards)
    .fetch_one(pool)
    .await
    .map_err(|e| e.to_string())?;
    let distinct_ratings: i64 = sqlx::query_scalar(
        "SELECT COUNT(DISTINCT rating) FROM reviews WHERE student_id = $1 AND card_id = ANY($2)",
    )
    .bind(ALICE_ID)
    .bind(&cards)
    .fetch_one(pool)
    .await
    .map_err(|e| e.to_string())?;

    Ok(SmokeSummary {
        reviews_added,
        already_seeded,
        total_reviews,
        reviews_today,
        distinct_days,
        review_state_cards,
        interval_reviews,
        distinct_ratings,
    })
}

/// Seed the smoke fixture. See the module docs for guarantees.
pub async fn seed_smoke(pool: &PgPool, opts: &SmokeOptions) -> Result<SmokeSummary, String> {
    if opts.days <= 0 {
        return Err("--days must be positive".to_string());
    }

    // Always ensure the baseline content (restores deleted deck/notes/cards).
    ensure_baseline(pool).await?;

    let cards = CARD_IDS.to_vec();
    let existing: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM reviews WHERE student_id = $1 AND card_id = ANY($2)",
    )
    .bind(ALICE_ID)
    .bind(&cards)
    .fetch_one(pool)
    .await
    .map_err(|e| e.to_string())?;

    if existing > 0 && !opts.reset {
        return summarize(pool, 0, true).await;
    }
    if opts.reset {
        reset_alice(pool).await?;
    }

    ensure_new_states(pool).await?;

    let mut rng = Rng::new(opts.seed);
    let now_real = Utc::now();
    let today = now_real.date_naive();
    let start = today - Days::new((opts.days - 1) as u64);
    let mut reviews_added = 0usize;
    let mut reviewed_today = false;

    for offset in 0..opts.days {
        let day = start + Days::new(offset as u64);
        let is_today = day == today;

        // Deterministic per-day order so cards interleave naturally.
        let mut order = CARD_IDS.to_vec();
        rng.shuffle(&mut order);

        for card in order {
            // Read the current state to decide whether the card is due.
            let row: Option<(String, Option<DateTime<Utc>>, i64)> = sqlx::query_as(
                "SELECT state::text, due_at, reps FROM student_card_states \
                 WHERE student_id = $1 AND card_id = $2",
            )
            .bind(ALICE_ID)
            .bind(card)
            .fetch_optional(pool)
            .await
            .map_err(|e| e.to_string())?;
            let (state, due_at, reps) =
                row.ok_or_else(|| format!("missing state for card {card}"))?;
            let _ = state;

            let end_of_day = day.and_hms_opt(23, 59, 59).unwrap().and_utc();
            let eligible = reps == 0 || due_at.map(|d| d <= end_of_day).unwrap_or(true);
            if !eligible {
                continue;
            }

            let rating = choose_rating(&mut rng, reps == 0);
            let hour = 8 + (rng.below(12) as u32); // 08:00–19:59
            let minute = rng.below(60) as u32;
            let mut at = day.and_hms_opt(hour, minute, 0).unwrap().and_utc();
            if is_today && at >= now_real {
                // Keep "today" reviews in the past but still today.
                let elapsed = (now_real - day_start(today)).num_seconds().max(1) as u64;
                at = day_start(today) + Duration::seconds(rng.below(elapsed) as i64);
            }

            let response_ms = Some(800 + rng.below(6000) as i64);
            apply_review_at(pool, ALICE_ID, card, rating, response_ms, at)
                .await
                .map_err(|(_, msg)| msg.to_string())?;
            reviews_added += 1;
            if is_today {
                reviewed_today = true;
            }
        }
    }

    // Guarantee at least one review today, even if nothing was due.
    if !reviewed_today {
        let card = CARD_IDS[rng.below(CARD_IDS.len() as u64) as usize];
        let rating = choose_rating(&mut rng, false);
        let elapsed = (now_real - day_start(today)).num_seconds().max(1) as u64;
        let at = day_start(today) + Duration::seconds(rng.below(elapsed) as i64);
        apply_review_at(pool, ALICE_ID, card, rating, Some(1500), at)
            .await
            .map_err(|(_, msg)| msg.to_string())?;
        reviews_added += 1;
    }

    summarize(pool, reviews_added, false).await
}
