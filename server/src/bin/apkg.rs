//! `apkg` — Anki package tooling (stage 12).
//!
//! Phase 1: parse-only feature report. Usage:
//!
//! ```text
//! apkg [--dry-run] <path.apkg>
//! ```
//!
//! `--dry-run` is the only mode for now (and the default); it prints a feature
//! report without writing anything. `--import` is reserved for Phase 2.

use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let mut path: Option<PathBuf> = None;

    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "--dry-run" => {}
            "--import" => {
                eprintln!("--import is not implemented yet (stage 12 Phase 2)");
                return ExitCode::from(2);
            }
            other if other.starts_with("--") => {
                eprintln!("unknown flag: {other}");
                eprintln!("usage: apkg [--dry-run] <path.apkg>");
                return ExitCode::from(2);
            }
            other => path = Some(PathBuf::from(other)),
        }
    }

    let Some(path) = path else {
        eprintln!("usage: apkg [--dry-run] <path.apkg>");
        return ExitCode::from(2);
    };

    match anjuman_server::apkg::parse_apkg(&path) {
        Ok(report) => {
            print!("{}", anjuman_server::apkg::format_report(&report));
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::from(1)
        }
    }
}
