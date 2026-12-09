//! Operator helper for per-source RuView tokens. Prints digests only.
//!
//! Ported from RuView local branch `live/app-runtime-fusion` (commit
//! dcb0ec87, unpushed as of 2026-11-20); see
//! `clawft_weave::ruview_source_token`.
//!
//! ```text
//! cargo run -p clawft-weave --example ruview_source_digest -- <tokens-file>
//!     print `<source> sha256:<64 hex>` for every source in the node's file
//! cargo run -p clawft-weave --example ruview_source_digest -- <tokens-file> --issue <source_id>
//!     mint a token for <source_id>, save the file (mode 0600), print its digest line
//! ```
//!
//! Copy the printed lines into the file RuView's `RUVIEW_SOURCE_TOKENS_FILE`
//! names. The tokens themselves never reach stdout, stderr or a log.

use std::path::PathBuf;
use std::process::ExitCode;

use clawft_weave::ruview_source_token::{LoadProblem, OutboundSourceTokens, RuviewSourceToken};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (path, issue) = match args.as_slice() {
        [p] => (PathBuf::from(p), None),
        [p, flag, s] if flag == "--issue" => (PathBuf::from(p), Some(s.clone())),
        _ => {
            eprintln!("usage: ruview_source_digest <tokens-file> [--issue <source_id>]");
            return ExitCode::from(2);
        }
    };
    let (mut table, problem) = OutboundSourceTokens::load(&path);
    match (problem, &issue) {
        (None, _) => {}
        (Some(LoadProblem::Unreadable), Some(_)) if !path.exists() => {}
        (Some(LoadProblem::TooOpen(mode)), _) => {
            eprintln!(
                "refusing: {} is mode {mode:o}; it must be 0600",
                path.display()
            );
            return ExitCode::from(1);
        }
        (Some(LoadProblem::Unreadable), _) => {
            eprintln!("refusing: {} cannot be read", path.display());
            return ExitCode::from(1);
        }
    }
    // Saving rewrites the file from the table, so a file with refused lines
    // (which the table dropped) is never rewritten.
    if issue.is_some() && path.exists() {
        let refused = std::fs::read_to_string(&path).map(|t| OutboundSourceTokens::parse(&t).1);
        match refused {
            Ok(lines) if lines.is_empty() => {}
            Ok(lines) => {
                eprintln!(
                    "refusing to rewrite {}: lines {lines:?} are refused; fix them first",
                    path.display()
                );
                return ExitCode::from(1);
            }
            Err(_) => {
                eprintln!("refusing: {} cannot be read", path.display());
                return ExitCode::from(1);
            }
        }
    }
    let Some(source) = issue else {
        print!("{}", table.digest_lines());
        return ExitCode::SUCCESS;
    };
    let token = match RuviewSourceToken::issue(&source) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("refusing: {e}");
            return ExitCode::from(2);
        }
    };
    let line = token.digest_line();
    if !table.insert(token) {
        eprintln!("refusing: {source} already has a token (remove it from the file to rotate)");
        return ExitCode::from(1);
    }
    if let Err(e) = table.save(&path) {
        eprintln!("could not save {}: {e}", path.display());
        return ExitCode::from(1);
    }
    println!("{line}");
    ExitCode::SUCCESS
}
