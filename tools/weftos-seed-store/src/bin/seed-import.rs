//! `seed-import`: publish a git worktree as a signed seed head (ADR-131 D5). See `weftos_seed_store::import`.
//!
//!   seed-import --worktree DIR --bucket B --store-prefix P --state FILE --head-key ED.key [--mldsa-key ML.wpqk]
//!               [--auth env|gcloud] [--message M] [--threads N] [--dry-run]
//!
//! There is no default bucket, and the production seed bucket is refused outright.
use std::path::PathBuf;
use weftos_seed_store::{gcs::Gcs, head, import, pq};

const PROD_BUCKET: &str = "weavelogic-weftos-seed";

fn main() {
    if let Err(e) = run() {
        eprintln!("seed-import: {e}");
        std::process::exit(1);
    }
}

fn run() -> weftos_seed_store::common::Res<()> {
    let mut a = std::collections::BTreeMap::<String, String>::new();
    let mut dry = false;
    let mut it = std::env::args().skip(1);
    while let Some(k) = it.next() {
        match k.as_str() {
            "--dry-run" => dry = true,
            "-h" | "--help" => {
                println!("seed-import --worktree DIR --bucket B --store-prefix P --state FILE --head-key ED.key [--mldsa-key ML.wpqk] [--auth env] [--message M] [--threads N] [--dry-run]");
                return Ok(());
            }
            k if k.starts_with("--") => {
                a.insert(k[2..].to_string(), it.next().ok_or(format!("{k} needs a value"))?);
            }
            k => return Err(format!("unexpected argument {k}").into()),
        }
    }
    let need = |k: &str| a.get(k).cloned().ok_or(format!("--{k} is required"));
    let bucket = need("bucket")?;
    if bucket == PROD_BUCKET {
        return Err("refusing the production seed bucket".into());
    }
    let prefix = need("store-prefix")?;
    if !prefix.is_empty() && !prefix.ends_with('/') {
        return Err("--store-prefix must end with /".into());
    }
    let ed = PathBuf::from(need("head-key")?);
    let ml = a.get("mldsa-key").map(PathBuf::from);
    head::set_signer(pq::Signer::load(&ed, ml.as_deref())?);
    let g = Gcs::new(&bucket, a.get("auth").map(|s| s.as_str()).unwrap_or("env"))?.with_prefix(&prefix);
    let wt = PathBuf::from(need("worktree")?);
    let state = PathBuf::from(need("state")?);
    let msg = a.get("message").cloned().unwrap_or_else(|| "import".into());
    let threads = a.get("threads").and_then(|t| t.parse().ok()).unwrap_or(16);
    let r = import::import(&g, &import::Opts { worktree: &wt, state: &state, message: &msg, threads, dry_run: dry })?;
    println!("{}", serde_json::to_string_pretty(&r)?);
    Ok(())
}
