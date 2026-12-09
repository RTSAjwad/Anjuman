//! Smoke-test fixture CLI — `nix run .#seed-smoke`.
//!
//! Ensures school 1 / deck 1 ("Biology 101") / Alice have enough per-caller
//! study history for the stats smoke suite. See [`anjuman_server::smoke_seed`].
//!
//! Flags: `--reset` (rebuild Alice's history for these cards), `--days N`
//! (window, default 75), `--seed N` (RNG seed, default fixed).

use std::process::ExitCode;

use anjuman_server::smoke_seed::{seed_smoke, SmokeOptions};

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("seed-smoke error: {e}");
            ExitCode::from(1)
        }
    }
}

async fn run() -> Result<(), String> {
    let opts = parse_args()?;
    if std::env::var("DATABASE_URL").is_err() {
        return Err("DATABASE_URL is not set".to_string());
    }

    let pool = anjuman_server::db::connect()
        .await
        .map_err(|e| e.to_string())?;
    // Bring the DB to head first (idempotent), so the fixture can run against a
    // fresh database as well as the dev DB.
    sqlx::migrate!("./migrations")
        .run(&pool)
        .await
        .map_err(|e| e.to_string())?;

    let summary = seed_smoke(&pool, &opts).await?;

    if summary.already_seeded {
        println!(
            "smoke fixture already seeded ({} reviews on deck 1's cards); pass --reset to rebuild",
            summary.total_reviews
        );
    } else {
        println!(
            "seeded {} reviews for Alice ({} today, {} distinct days, ratings={}, \
             review-state cards={}, interval_before={}), {} for Charlie ({} total, {} good), \
             {} for Dana ({} total, {} good)",
            summary.reviews_added,
            summary.reviews_today,
            summary.distinct_days,
            summary.distinct_ratings,
            summary.review_state_cards,
            summary.interval_reviews,
            summary.charlie_reviews_added,
            summary.charlie_total_reviews,
            summary.charlie_good_reviews,
            summary.dana_reviews_added,
            summary.dana_total_reviews,
            summary.dana_good_reviews,
        );
    }
    Ok(())
}

fn parse_args() -> Result<SmokeOptions, String> {
    let mut opts = SmokeOptions::default();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--reset" => opts.reset = true,
            "--days" => {
                i += 1;
                opts.days = args
                    .get(i)
                    .and_then(|s| s.parse().ok())
                    .ok_or_else(|| "--days requires a number".to_string())?;
            }
            "--seed" => {
                i += 1;
                opts.seed = args
                    .get(i)
                    .and_then(|s| s.parse().ok())
                    .ok_or_else(|| "--seed requires a number".to_string())?;
            }
            other => return Err(format!("unknown flag: {other}")),
        }
        i += 1;
    }
    if opts.days <= 0 {
        return Err("--days must be positive".to_string());
    }
    Ok(opts)
}
