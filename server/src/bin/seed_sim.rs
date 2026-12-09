//! Simulated-school seed — stage 12, Phase 6.
//!
//! Creates a self-contained simulation in its own school: 1 admin, 2 teachers,
//! N students split across 2 classes; a deck (the real Anki import if available,
//! else synthetic content) owned by Teacher 1 / shared with Teacher 2 and linked
//! to both classes; then simulates `--days` of study (≈ `--cards-per-student` new
//! cards/day + all due reviews) driven by the `fsrs` scheduler.
//!
//! Deterministic: a fixed RNG seed reproduces the same study pattern (counts,
//! ratings, retention). `--reset` clears the simulation school's data first.
//!
//! Run with `nix run .#seed -- [flags]`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::ExitCode;

use chrono::{DateTime, Duration, Utc};
use sqlx::{PgPool, Postgres, QueryBuilder};

/// Argon2id hash of `teach123` (from the dev seed) — reused for all sim users so
/// they can log in without runtime hashing.
const SIM_PASSWORD_HASH: &str =
    "$argon2id$v=19$m=19456,t=2,p=1$7ArQkDZAbK6WWtSMDD3swg$KzG8ucoLFw86POIGm9cZotQJiG/vM+R+Drsz19SgAvo";

const SCHOOL_NAME: &str = "Simulation";
const DEFAULT_DECK: &str = "decks/!Spranki Clinical V1 12.9.25.apkg";

#[derive(Debug, Clone)]
struct Config {
    days: i64,
    students: usize,
    per_student: usize,
    seed: u64,
    reset: bool,
    deck: Option<PathBuf>,
}

#[derive(Debug, Clone)]
struct CardSim {
    state: &'static str,
    stability: f32,
    difficulty: f32,
    due_day: i64,
    last_review_day: i64,
    reps: i64,
    lapses: i64,
}

struct ReviewRow {
    student: i64,
    card: i64,
    rating: i64,
    reviewed_at: DateTime<Utc>,
    response_ms: i64,
    state_before: String,
    interval_before: Option<i64>,
    stability_before: Option<f64>,
}

struct StateRow {
    student: i64,
    card: i64,
    state: String,
    stability: f32,
    difficulty: f32,
    due_at: DateTime<Utc>,
    last_reviewed_at: DateTime<Utc>,
    reps: i64,
    lapses: i64,
}

/// Small deterministic RNG (xorshift64*), so no external crates are needed.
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

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("seed error: {e}");
            ExitCode::from(1)
        }
    }
}

async fn run() -> Result<(), String> {
    let cfg = parse_args()?;
    if std::env::var("DATABASE_URL").is_err() {
        return Err("DATABASE_URL is not set".to_string());
    }
    let pool = anjuman_server::db::connect()
        .await
        .map_err(|e| e.to_string())?;

    let school = ensure_school(&pool).await?;
    if cfg.reset {
        reset_school(&pool, school).await?;
        println!("reset simulation school #{school}");
    } else {
        // Idempotent: don't append a second simulation on an already-seeded school.
        let existing: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM reviews WHERE student_id IN (SELECT id FROM users WHERE school_id = $1)",
        )
        .bind(school)
        .fetch_one(&pool)
        .await
        .map_err(|e| e.to_string())?;
        if existing > 0 {
            println!(
                "simulation school #{school} already seeded ({existing} reviews); pass --reset to rebuild"
            );
            return Ok(());
        }
    }

    let admin = upsert_user(&pool, school, "sim.admin@sim", "admin").await?;
    let teacher1 = upsert_user(&pool, school, "sim.teacher1@sim", "teacher").await?;
    let teacher2 = upsert_user(&pool, school, "sim.teacher2@sim", "teacher").await?;
    let _ = admin;

    let mut students = Vec::with_capacity(cfg.students);
    for i in 1..=cfg.students {
        let email = format!("sim.student{i:02}@sim");
        students.push(upsert_user(&pool, school, &email, "student").await?);
    }

    // Two classes, 10 students each (the last class takes any remainder).
    let class_a = upsert_class(&pool, school, "Sim Class A", teacher1).await?;
    let class_b = upsert_class(&pool, school, "Sim Class B", teacher1).await?;
    for (cls, teacher) in [(class_a, teacher1), (class_b, teacher2), (class_a, teacher2), (class_b, teacher1)] {
        add_member(&pool, cls, teacher, "teacher").await?;
    }
    for (idx, &student) in students.iter().enumerate() {
        let cls = if idx < 10 { class_a } else { class_b };
        add_member(&pool, cls, student, "student").await?;
    }

    // Content: real deck if available, else synthetic.
    let deck_path = cfg
        .deck
        .clone()
        .or_else(|| PathBuf::from(DEFAULT_DECK).exists().then(|| PathBuf::from(DEFAULT_DECK)));
    match &deck_path {
        Some(path) => import_real_deck(&pool, school, teacher1, path).await?,
        None => create_synthetic_content(&pool, school, teacher1, &cfg).await?,
    }

    // Link top-level decks to both classes; share with Teacher 2.
    let top_decks: Vec<i64> = sqlx::query_scalar(
        "SELECT id FROM decks WHERE school_id = $1 AND parent_id IS NULL ORDER BY id",
    )
    .bind(school)
    .fetch_all(&pool)
    .await
    .map_err(|e| e.to_string())?;
    for deck in top_decks {
        for cls in [class_a, class_b] {
            sqlx::query(
                "INSERT INTO deck_classes (deck_id, class_id, added_at) VALUES ($1, $2, NOW()) \
                 ON CONFLICT DO NOTHING",
            )
            .bind(deck)
            .bind(cls)
            .execute(&pool)
            .await
            .map_err(|e| e.to_string())?;
        }
        sqlx::query(
            "INSERT INTO deck_collaborators (deck_id, user_id, shared_at) VALUES ($1, $2, NOW()) \
             ON CONFLICT DO NOTHING",
        )
        .bind(deck)
        .bind(teacher2)
        .execute(&pool)
        .await
        .map_err(|e| e.to_string())?;
    }

    let card_ids: Vec<i64> = sqlx::query_scalar(
        "SELECT c.id FROM cards c JOIN decks d ON d.id = c.deck_id \
         WHERE d.school_id = $1 ORDER BY c.id",
    )
    .bind(school)
    .fetch_all(&pool)
    .await
    .map_err(|e| e.to_string())?;
    if card_ids.is_empty() {
        return Err("no cards to simulate (deck/content creation failed)".to_string());
    }

    let (review_total, state_total, good) =
        simulate(&pool, &cfg, &students, &card_ids).await?;
    let retention = if review_total > 0 {
        (good as f64 / review_total as f64) * 100.0
    } else {
        0.0
    };
    println!(
        "simulated {} students over {} days: {} reviews, {} card-states, retention {:.1}%",
        cfg.students, cfg.days, review_total, state_total, retention
    );
    println!(
        "cards in deck: {} (owner teacher1 #{teacher1})",
        card_ids.len()
    );
    Ok(())
}

fn parse_args() -> Result<Config, String> {
    let mut cfg = Config {
        days: 365,
        students: 20,
        per_student: 10,
        seed: 42,
        reset: false,
        deck: None,
    };
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--reset" => cfg.reset = true,
            "--days" => {
                i += 1;
                cfg.days = args.get(i).and_then(|s| s.parse().ok()).unwrap_or(cfg.days);
            }
            "--students" => {
                i += 1;
                cfg.students = args.get(i).and_then(|s| s.parse().ok()).unwrap_or(cfg.students);
            }
            "--cards-per-student" => {
                i += 1;
                cfg.per_student = args.get(i).and_then(|s| s.parse().ok()).unwrap_or(cfg.per_student);
            }
            "--seed" => {
                i += 1;
                cfg.seed = args.get(i).and_then(|s| s.parse().ok()).unwrap_or(cfg.seed);
            }
            "--deck" => {
                i += 1;
                cfg.deck = args.get(i).map(PathBuf::from);
            }
            other if other.starts_with("--") => {
                return Err(format!("unknown flag: {other}"));
            }
            other => cfg.deck = Some(PathBuf::from(other)),
        }
        i += 1;
    }
    if cfg.days <= 0 || cfg.students == 0 || cfg.per_student == 0 {
        return Err("--days, --students, --cards-per-student must be positive".to_string());
    }
    Ok(cfg)
}

async fn ensure_school(pool: &PgPool) -> Result<i64, String> {
    if let Some(id) = sqlx::query_scalar::<_, i64>("SELECT id FROM schools WHERE name = $1")
        .bind(SCHOOL_NAME)
        .fetch_optional(pool)
        .await
        .map_err(|e| e.to_string())?
    {
        return Ok(id);
    }
    sqlx::query_scalar("INSERT INTO schools (name) VALUES ($1) RETURNING id")
        .bind(SCHOOL_NAME)
        .fetch_one(pool)
        .await
        .map_err(|e| e.to_string())
}

async fn reset_school(pool: &PgPool, school: i64) -> Result<(), String> {
    let statements = [
        "DELETE FROM reviews WHERE student_id IN (SELECT id FROM users WHERE school_id = $1)",
        "DELETE FROM student_card_states WHERE student_id IN (SELECT id FROM users WHERE school_id = $1)",
        "DELETE FROM note_tags WHERE note_id IN (SELECT id FROM notes WHERE note_type_id IN (SELECT id FROM note_types WHERE school_id = $1))",
        "DELETE FROM cards WHERE deck_id IN (SELECT id FROM decks WHERE school_id = $1) OR note_id IN (SELECT id FROM notes WHERE note_type_id IN (SELECT id FROM note_types WHERE school_id = $1))",
        "DELETE FROM notes WHERE note_type_id IN (SELECT id FROM note_types WHERE school_id = $1)",
        "DELETE FROM note_type_templates WHERE note_type_id IN (SELECT id FROM note_types WHERE school_id = $1)",
        "DELETE FROM note_types WHERE school_id = $1",
        "DELETE FROM classes WHERE school_id = $1",
        "DELETE FROM decks WHERE school_id = $1",
        "DELETE FROM media WHERE school_id = $1",
        "DELETE FROM import_batches WHERE school_id = $1",
        "DELETE FROM user_preferences WHERE user_id IN (SELECT id FROM users WHERE school_id = $1)",
        "DELETE FROM revoked_tokens WHERE user_id IN (SELECT id FROM users WHERE school_id = $1)",
        "DELETE FROM users WHERE school_id = $1",
    ];
    for sql in statements {
        sqlx::query(sql).bind(school).execute(pool).await.map_err(|e| e.to_string())?;
    }
    Ok(())
}

async fn upsert_user(pool: &PgPool, school: i64, email: &str, role: &str) -> Result<i64, String> {
    if let Some(id) = sqlx::query_scalar::<_, i64>("SELECT id FROM users WHERE email = $1")
        .bind(email)
        .fetch_optional(pool)
        .await
        .map_err(|e| e.to_string())?
    {
        return Ok(id);
    }
    sqlx::query_scalar(
        "INSERT INTO users (school_id, email, password_hash, role, first_name, last_name) \
         VALUES ($1, $2, $3, $4::text::user_role, 'Sim', 'User') RETURNING id",
    )
    .bind(school)
    .bind(email)
    .bind(SIM_PASSWORD_HASH)
    .bind(role)
    .fetch_one(pool)
    .await
    .map_err(|e| e.to_string())
}

async fn upsert_class(pool: &PgPool, school: i64, name: &str, owner: i64) -> Result<i64, String> {
    if let Some(id) = sqlx::query_scalar::<_, i64>(
        "SELECT id FROM classes WHERE school_id = $1 AND name = $2",
    )
    .bind(school)
    .bind(name)
    .fetch_optional(pool)
    .await
    .map_err(|e| e.to_string())?
    {
        return Ok(id);
    }
    sqlx::query_scalar(
        "INSERT INTO classes (school_id, name, created_by, created_at) VALUES ($1, $2, $3, NOW()) \
         RETURNING id",
    )
    .bind(school)
    .bind(name)
    .bind(owner)
    .fetch_one(pool)
    .await
    .map_err(|e| e.to_string())
}

async fn add_member(pool: &PgPool, class_id: i64, user_id: i64, role: &str) -> Result<(), String> {
    sqlx::query(
        "INSERT INTO class_members (class_id, user_id, role, joined_at) \
         VALUES ($1, $2, $3::text::membership_role, NOW()) ON CONFLICT DO NOTHING",
    )
    .bind(class_id)
    .bind(user_id)
    .bind(role)
    .execute(pool)
    .await
    .map_err(|e| e.to_string())?;
    Ok(())
}

async fn import_real_deck(
    pool: &PgPool,
    school: i64,
    owner: i64,
    path: &std::path::Path,
) -> Result<(), String> {
    if sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM decks WHERE school_id = $1")
        .bind(school)
        .fetch_one(pool)
        .await
        .map_err(|e| e.to_string())?
        > 0
    {
        println!("deck already imported; skipping import (use --reset to re-import)");
        return Ok(());
    }
    let package = anjuman_server::apkg::read_package(path).map_err(|e| e.to_string())?;
    let opts = anjuman_server::apkg_import::ImportOptions {
        school_id: school,
        created_by: owner,
        media_dir: anjuman_server::media::media_dir(),
        source_name: path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("sim.apkg")
            .to_string(),
    };
    let summary = anjuman_server::apkg_import::import_package(path, &package, pool, &opts)
        .await
        .map_err(|e| e.to_string())?;
    println!(
        "imported deck: {} notes, {} cards, {} media",
        summary.notes, summary.cards, summary.media
    );
    Ok(())
}

async fn create_synthetic_content(
    pool: &PgPool,
    school: i64,
    owner: i64,
    cfg: &Config,
) -> Result<(), String> {
    // Skip if content already exists (idempotent without --reset).
    let existing: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM cards c JOIN decks d ON d.id = c.deck_id WHERE d.school_id = $1",
    )
    .bind(school)
    .fetch_one(pool)
    .await
    .map_err(|e| e.to_string())?;
    if existing > 0 {
        println!("synthetic content already present; skipping (use --reset to rebuild)");
        return Ok(());
    }

    let nt: i64 = sqlx::query_scalar(
        "INSERT INTO note_types (school_id, name, field_names, sort_field, created_by, styling, kind) \
         VALUES ($1, 'Sim Basic', '[\"Front\",\"Back\"]'::jsonb, 'Front', $2, '.card { font-family: arial; }', 'standard') \
         RETURNING id",
    )
    .bind(school)
    .bind(owner)
    .fetch_one(pool)
    .await
    .map_err(|e| e.to_string())?;
    let tpl: i64 = sqlx::query_scalar(
        "INSERT INTO note_type_templates (note_type_id, ord, name, front_pattern, back_pattern) \
         VALUES ($1, 0, 'Card 1', '{{Front}}', '{{FrontSide}}<hr>{{Back}}') RETURNING id",
    )
    .bind(nt)
    .fetch_one(pool)
    .await
    .map_err(|e| e.to_string())?;
    let deck: i64 = sqlx::query_scalar(
        "INSERT INTO decks (school_id, title, created_by) VALUES ($1, 'Sim Deck', $2) RETURNING id",
    )
    .bind(school)
    .bind(owner)
    .fetch_one(pool)
    .await
    .map_err(|e| e.to_string())?;

    // Enough cards for every student to see `per_student` new/day for `days`.
    let n = (cfg.days as usize * cfg.per_student) + 50;
    sqlx::query(
        "INSERT INTO notes (note_type_id, fields_json) \
         SELECT $1, jsonb_build_object('Front', 'Question ' || g, 'Back', 'Answer ' || g) \
         FROM generate_series(1, $2::bigint) AS g",
    )
    .bind(nt)
    .bind(n as i64)
    .execute(pool)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO cards (note_id, deck_id, template_id) \
         SELECT n.id, $2, $3 FROM notes n \
         WHERE n.note_type_id = $1 AND NOT EXISTS (SELECT 1 FROM cards c WHERE c.note_id = n.id)",
    )
    .bind(nt)
    .bind(deck)
    .bind(tpl)
    .execute(pool)
    .await
    .map_err(|e| e.to_string())?;
    println!("created synthetic content: {n} notes/cards");
    Ok(())
}

fn round_interval(interval: f32) -> i64 {
    (interval.round() as i64).max(1)
}

async fn simulate(
    pool: &PgPool,
    cfg: &Config,
    students: &[i64],
    card_ids: &[i64],
) -> Result<(i64, i64, i64), String> {
    let fsrs = fsrs::FSRS::new(&[]).map_err(|_| "fsrs init failed".to_string())?;
    let today = Utc::now().date_naive();
    let sim_start = today
        .and_hms_opt(0, 0, 0)
        .unwrap()
        .and_utc()
        - Duration::days(cfg.days - 1);

    let mut total_reviews = 0i64;
    let mut total_states = 0i64;
    let mut total_good = 0i64;

    for (index, &student) in students.iter().enumerate() {
        let mut rng = Rng::new(cfg.seed ^ (index as u64 + 1));
        let mut order: Vec<i64> = card_ids.to_vec();
        rng.shuffle(&mut order);
        let mut cursor = 0usize;
        let mut states: HashMap<i64, CardSim> = HashMap::new();
        let mut review_buf: Vec<ReviewRow> = Vec::new();

        for day in 0..cfg.days {
            // Due reviews first, in a deterministic (sorted) order.
            let mut due: Vec<i64> = states
                .iter()
                .filter(|(_, s)| s.state != "new" && s.due_day <= day)
                .map(|(c, _)| *c)
                .collect();
            due.sort_unstable();
            for card in due {
                simulate_one(
                    &fsrs, &mut rng, &mut states, &mut review_buf, student, card, day, sim_start,
                    &mut total_good,
                );
            }

            // Introduce new cards and answer them today.
            let mut introduced = 0usize;
            while introduced < cfg.per_student && cursor < order.len() {
                let card = order[cursor];
                cursor += 1;
                if states.contains_key(&card) {
                    continue;
                }
                states.insert(
                    card,
                    CardSim {
                        state: "new",
                        stability: 0.0,
                        difficulty: 0.0,
                        due_day: day,
                        last_review_day: day,
                        reps: 0,
                        lapses: 0,
                    },
                );
                simulate_one(
                    &fsrs, &mut rng, &mut states, &mut review_buf, student, card, day, sim_start,
                    &mut total_good,
                );
                introduced += 1;
            }

            if review_buf.len() >= 5000 {
                total_reviews += review_buf.len() as i64;
                flush_reviews(pool, &mut review_buf).await?;
            }
        }

        if !review_buf.is_empty() {
            total_reviews += review_buf.len() as i64;
            flush_reviews(pool, &mut review_buf).await?;
        }

        // Final per-card states.
        let mut state_rows: Vec<StateRow> = states
            .iter()
            .map(|(card, s)| StateRow {
                student,
                card: *card,
                state: s.state.to_string(),
                stability: s.stability,
                difficulty: s.difficulty,
                due_at: sim_start + Duration::days(s.due_day) + Duration::hours(10),
                last_reviewed_at: sim_start + Duration::days(s.last_review_day) + Duration::hours(10),
                reps: s.reps,
                lapses: s.lapses,
            })
            .collect();
        total_states += state_rows.len() as i64;
        flush_states(pool, &mut state_rows).await?;
    }

    Ok((total_reviews, total_states, total_good))
}

#[allow(clippy::too_many_arguments)]
fn simulate_one(
    fsrs: &fsrs::FSRS,
    rng: &mut Rng,
    states: &mut HashMap<i64, CardSim>,
    reviews: &mut Vec<ReviewRow>,
    student: i64,
    card: i64,
    day: i64,
    sim_start: DateTime<Utc>,
    total_good: &mut i64,
) {
    let Some(s) = states.get_mut(&card) else {
        return;
    };
    let state_before = s.state;
    let elapsed = if state_before == "new" {
        0
    } else {
        (day - s.last_review_day).max(0) as u32
    };
    let prev = if state_before == "new" {
        None
    } else {
        Some(fsrs::MemoryState {
            stability: s.stability,
            difficulty: s.difficulty,
        })
    };
    let Ok(next) = fsrs.next_states(prev, 0.9, elapsed) else {
        return;
    };

    let roll = rng.below(100);
    let (rating, item) = if roll < 10 {
        (1, &next.again)
    } else if roll < 30 {
        (2, &next.hard)
    } else if roll < 90 {
        (3, &next.good)
    } else {
        (4, &next.easy)
    };
    if rating > 1 {
        *total_good += 1;
    }

    let interval_before = if state_before == "new" {
        None
    } else {
        Some((s.due_day - s.last_review_day).max(0))
    };
    let stability_before = if state_before == "new" {
        None
    } else {
        Some(s.stability as f64)
    };

    let reviewed_at =
        sim_start + Duration::days(day) + Duration::hours(10) + Duration::minutes(rng.below(360) as i64);
    let response_ms = 2500 + rng.below(8000) as i64;
    reviews.push(ReviewRow {
        student,
        card,
        rating,
        reviewed_at,
        response_ms,
        state_before: state_before.to_string(),
        interval_before,
        stability_before,
    });

    let (new_state, interval_days) = match state_before {
        "new" => ("review", round_interval(item.interval)),
        "relearning" => {
            if rating >= 3 {
                ("review", round_interval(item.interval))
            } else {
                ("relearning", 1)
            }
        }
        _ => {
            if rating == 1 {
                s.lapses += 1;
                ("relearning", 1)
            } else {
                ("review", round_interval(item.interval))
            }
        }
    };

    s.stability = item.memory.stability;
    s.difficulty = item.memory.difficulty;
    s.last_review_day = day;
    s.reps += 1;
    s.state = new_state;
    s.due_day = day + interval_days;
}

async fn flush_reviews(pool: &PgPool, rows: &mut Vec<ReviewRow>) -> Result<(), String> {
    if rows.is_empty() {
        return Ok(());
    }
    let mut qb: QueryBuilder<Postgres> = QueryBuilder::new(
        "INSERT INTO reviews \
         (student_id, card_id, rating, reviewed_at, response_time_ms, state_before, interval_before, stability_before) ",
    );
    qb.push_values(rows.iter(), |mut b, r| {
        b.push_bind(r.student)
            .push_bind(r.card)
            .push_bind(r.rating)
            .push_bind(r.reviewed_at)
            .push_bind(r.response_ms)
            .push_bind(r.state_before.clone())
            .push_bind(r.interval_before)
            .push_bind(r.stability_before);
    });
    qb.build().execute(pool).await.map_err(|e| e.to_string())?;
    rows.clear();
    Ok(())
}

async fn flush_states(pool: &PgPool, rows: &mut Vec<StateRow>) -> Result<(), String> {
    if rows.is_empty() {
        return Ok(());
    }
    let mut qb: QueryBuilder<Postgres> = QueryBuilder::new(
        "INSERT INTO student_card_states \
         (student_id, card_id, state, stability, difficulty, due_at, last_reviewed_at, reps, lapses, flag, step_index, suspended) VALUES ",
    );
    for (i, r) in rows.iter().enumerate() {
        if i > 0 {
            qb.push(", ");
        }
        qb.push("(")
            .push_bind(r.student)
            .push(", ")
            .push_bind(r.card)
            .push(", ")
            .push_bind(r.state.clone())
            .push("::text::card_state, ")
            .push_bind(r.stability as f64)
            .push(", ")
            .push_bind(r.difficulty as f64)
            .push(", ")
            .push_bind(r.due_at)
            .push(", ")
            .push_bind(r.last_reviewed_at)
            .push(", ")
            .push_bind(r.reps)
            .push(", ")
            .push_bind(r.lapses)
            .push(", 0, 0, FALSE)");
    }
    qb.push(
        " ON CONFLICT (student_id, card_id) DO UPDATE SET \
         state = EXCLUDED.state, stability = EXCLUDED.stability, difficulty = EXCLUDED.difficulty, \
         due_at = EXCLUDED.due_at, last_reviewed_at = EXCLUDED.last_reviewed_at, \
         reps = EXCLUDED.reps, lapses = EXCLUDED.lapses",
    );
    qb.build().execute(pool).await.map_err(|e| e.to_string())?;
    rows.clear();
    Ok(())
}
