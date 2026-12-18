//! Prints what each reproduction observes. Run in release mode for timings:
//! `cargo run --release` (set `U5C_RECORDS` to change the case (c) size).

use std::process::ExitCode;

use ruvector_u5_repro::{
    observe_depth2, observe_metadata_cost, observe_signed_branch, observe_sparse_branch, Res,
};

const DEFAULT_RECORDS: u64 = 90_000;
const REPEATS: u32 = 3;

fn run() -> Res<()> {
    let records = std::env::var("U5C_RECORDS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(DEFAULT_RECORDS);

    let dir = tempfile::tempdir().map_err(|e| format!("tempdir: {e}"))?;
    println!("== (a) depth-2 branch() drops inherited records");
    println!("{:#?}", observe_depth2(dir.path())?);

    let dir = tempfile::tempdir().map_err(|e| format!("tempdir: {e}"))?;
    println!("== (b) branched child of a signed parent");
    println!("{:#?}", observe_signed_branch(dir.path())?);

    let dir = tempfile::tempdir().map_err(|e| format!("tempdir: {e}"))?;
    println!("== control: U2 sparse 64-bit ids through branch()");
    println!("{:#?}", observe_sparse_branch(dir.path())?);

    println!("== (c) first commit on a branched child, {records} records, {REPEATS} runs");
    for run in 1..=REPEATS {
        let dir = tempfile::tempdir().map_err(|e| format!("tempdir: {e}"))?;
        println!(
            "run {run}: {:?}",
            observe_metadata_cost(dir.path(), records)?
        );
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("repro failed: {e}");
            ExitCode::FAILURE
        }
    }
}
