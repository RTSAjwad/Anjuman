//! `apkg` — Anki package tooling (stage 12).
//!
//! Usage:
//!
//! ```text
//! apkg [--dry-run] <path.apkg>                         # feature report (Phase 1)
//! apkg --import --school <id> --owner <user-id> \
//!      [--media-dir <dir>] <path.apkg>                 # import (Phase 2)
//! ```
//!
//! `--dry-run` (the default) parses and prints a feature report without writing
//! anything. `--import` maps the package into Postgres (needs `DATABASE_URL`).

use std::path::PathBuf;
use std::process::ExitCode;

use anjuman_server::apkg;
use anjuman_server::apkg_import::{import_package, ImportOptions};

fn usage() {
    eprintln!("usage:");
    eprintln!("  apkg [--dry-run] <path.apkg>");
    eprintln!("  apkg --import --school <id> --owner <user-id> [--media-dir <dir>] <path.apkg>");
}

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();

    let mut import = false;
    let mut school: Option<i64> = None;
    let mut owner: Option<i64> = None;
    let mut media_dir: Option<PathBuf> = None;
    let mut path: Option<PathBuf> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--dry-run" => {}
            "--import" => import = true,
            "--school" => {
                i += 1;
                school = args.get(i).and_then(|s| s.parse().ok());
            }
            "--owner" => {
                i += 1;
                owner = args.get(i).and_then(|s| s.parse().ok());
            }
            "--media-dir" => {
                i += 1;
                media_dir = args.get(i).map(PathBuf::from);
            }
            other if other.starts_with("--") => {
                eprintln!("unknown flag: {other}");
                usage();
                return ExitCode::from(2);
            }
            other => path = Some(PathBuf::from(other)),
        }
        i += 1;
    }

    let Some(path) = path else {
        usage();
        return ExitCode::from(2);
    };

    if import {
        let (Some(school), Some(owner)) = (school, owner) else {
            eprintln!("--import requires --school and --owner");
            usage();
            return ExitCode::from(2);
        };
        let media_dir = media_dir.unwrap_or_else(|| PathBuf::from("data/media"));
        match run_import(&path, school, owner, media_dir).await {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("import error: {e}");
                ExitCode::from(1)
            }
        }
    } else {
        match apkg::parse_apkg(&path) {
            Ok(report) => {
                print!("{}", apkg::format_report(&report));
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::from(1)
            }
        }
    }
}

async fn run_import(
    path: &std::path::Path,
    school: i64,
    owner: i64,
    media_dir: PathBuf,
) -> Result<(), String> {
    if std::env::var("DATABASE_URL").is_err() {
        return Err("DATABASE_URL is not set".to_string());
    }
    let package = apkg::read_package(path).map_err(|e| e.to_string())?;
    let pool = anjuman_server::db::connect()
        .await
        .map_err(|e| e.to_string())?;
    let source_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("import.apkg")
        .to_string();
    let opts = ImportOptions {
        school_id: school,
        created_by: owner,
        media_dir,
        source_name,
    };
    let summary = import_package(path, &package, &pool, &opts)
        .await
        .map_err(|e| e.to_string())?;
    println!("import complete");
    println!("  note types: {}", summary.note_types);
    println!("  decks:      {}", summary.decks);
    println!("  notes:      {}", summary.notes);
    println!("  cards:      {}", summary.cards);
    println!("  media:      {}", summary.media);
    println!("  tags:       {}", summary.tags);
    Ok(())
}
