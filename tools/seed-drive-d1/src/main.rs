//! seeddrive: ADR-131 D1 prototype. A materialised native tree kept in step with the seed store.
mod coldjoin;
mod devtools;
mod drive;
#[allow(dead_code)]
mod overlay;
mod verify_policy;
#[allow(dead_code)]
mod overlay_rt;
#[cfg(test)]
mod test_bucket;
mod wal;
use clap::{Parser, Subcommand};
use drive::{ignored, Drive};
use notify::{Config, Event, RecommendedWatcher, RecursiveMode, Watcher};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};
use weftos_seed_store::common::Res;
use weftos_seed_store::gcs::Gcs;

#[derive(Parser)]
struct A {
    #[command(subcommand)]
    cmd: C,
}

#[derive(Subcommand)]
enum C {
    /// Run the daemon: join on first start, recover after a crash, watch, seal after quiet, refresh on a new head.
    Up {
        #[arg(long)] root: PathBuf,
        #[arg(long)] state: PathBuf,
        #[arg(long, default_value = "weavelogic-weftos-seed")] bucket: String,
        /// metadata | env ($GCS_TOKEN) | urls:<file>
        #[arg(long, default_value = "env")] auth: String,
        /// the store prefix of the chain to follow (a test chain such as drive-test/)
        #[arg(long, default_value = "")] store_prefix: String,
        #[arg(long, default_value_t = 2000)] quiet_ms: u64,
        #[arg(long, default_value_t = 1)] poll_s: u64,
        #[arg(long, default_value = "mac-d1")] machine: String,
        /// plain fsync for the ring instead of the full flush (F_FULLFSYNC on macOS, FlushFileBuffers on Windows; comparison only)
        #[arg(long)] plain_fsync: bool,
        /// Windows only: materialise a symlink entry as a copy of its target's content (default is a clear error, as creating a
        /// symlink needs Developer Mode or admin). Same as SEEDDRIVE_WIN_SYMLINK_COPY=1; ignored where real symlinks work.
        #[arg(long)] win_symlink_copy: bool,
        /// exit after the first join and index (no watch loop)
        #[arg(long)] join_only: bool,
        /// no bucket: baseline-seal the existing tree, then watch and seal only (kill-point and edit-to-seal tests)
        #[arg(long)] offline: bool,
    },
    /// Cost of one durable ring commit: fsync against F_FULLFSYNC.
    Fsbench { #[arg(long)] dir: PathBuf, #[arg(long, default_value_t = 200)] n: usize, #[arg(long, default_value_t = 4096)] size: usize },
    /// Kill-test verification against an {path: content-hash} JSON file.
    Check { #[arg(long)] root: PathBuf, #[arg(long)] state: PathBuf, #[arg(long)] expect: PathBuf },
    Status { #[arg(long)] root: PathBuf, #[arg(long)] state: PathBuf },
}

/// Access events that are not a write. `Access(Close(Write))` is how inotify reports IN_CLOSE_WRITE, a real change.
fn read_only(k: &notify::EventKind) -> bool {
    use notify::event::{AccessKind, AccessMode};
    matches!(k, notify::EventKind::Access(a) if !matches!(a, AccessKind::Close(AccessMode::Write)))
}

fn main() {
    let a = A::parse();
    if let Err(e) = run(a) {
        eprintln!("seeddrive: {e}");
        std::process::exit(1);
    }
}

fn run(a: A) -> Res<()> {
    match a.cmd {
        C::Fsbench { dir, n, size } => println!("{}", serde_json::to_string_pretty(&wal::fsbench(&dir, n, size)?)?),
        C::Status { root, state } => {
            let d = Drive::open(&root, &state, "status", true)?;
            let nl = std::fs::read_dir(state.join("layers")).map(|r| r.count()).unwrap_or(0);
            println!("{}", json!({"layer": d.ix.layer, "base": d.ix.base, "indexed": d.ix.idx.len(), "pending_paths": d.ix.pending.len(), "sealed_layers": nl, "refresh_intent": state.join("refresh.intent").exists()}));
        }
        C::Check { root, state, expect } => {
            let d = Drive::open(&root, &state, "check", true)?;
            let e: BTreeMap<String, String> = serde_json::from_slice(&std::fs::read(expect)?)?;
            let r = d.check(&e)?;
            println!("{}", serde_json::to_string_pretty(&r)?);
            if r["ok"].as_u64() != Some(e.len() as u64) {
                std::process::exit(2);
            }
        }
        C::Up { root, state, bucket, auth, store_prefix, quiet_ms, poll_s, machine, plain_fsync, win_symlink_copy, join_only, offline } => {
            if win_symlink_copy {
                weftos_seed_store::fsx::set_win_symlink_copy(true);
            }
            // SEEDDRIVE_WIN_LONG_PATHS=1 on Windows: refuse up front when the OS LongPathsEnabled setting is off
            weftos_seed_store::fsx::winpath::require_os_long_paths()?;
            // Windows long paths (SEEDDRIVE_WIN_LONG_PATHS=1): std only switches to the \\?\ form for absolute paths
            #[cfg(windows)]
            let (root, state) = (std::path::absolute(&root)?, std::path::absolute(&state)?);
            // RUP-8 prototype: SEEDDRIVE_SPARSE=apps/,docs/ materialises only those path prefixes. Join-only, and the state is
            // marked so no daemon ever runs on it: the watcher would read every unplaced path as a deletion and seal it.
            let sparse = crate::coldjoin::sparse_prefixes();
            if !sparse.is_empty() && !join_only {
                return Err("SEEDDRIVE_SPARSE is a join-only prototype: pass --join-only".into());
            }
            if state.join("SPARSE").exists() {
                return Err(format!("{} holds a sparse join (prototype): not usable by the daemon; join into a fresh state", state.display()).into());
            }
            if !sparse.is_empty() {
                std::fs::create_dir_all(&state)?;
            }
            let g = if offline { None } else { Some(Gcs::new(&bucket, &auth)?.with_prefix(&store_prefix)) };
            let mut d = Drive::open(&root, &state, &machine, !plain_fsync)?;
            if d.ix.layer.is_empty() && g.is_none() {
                std::fs::create_dir_all(&root)?;
                let l = d.capture(&BTreeSet::new(), true)?;
                d.log("offline_baseline", json!({"layer": l}));
            } else if d.ix.layer.is_empty() {
                let j = d.cold_join(g.as_ref().unwrap())?;
                if !sparse.is_empty() {
                    std::fs::write(state.join("SPARSE"), sparse.join(","))?;
                }
                d.log("materialised", j);
                if join_only {
                    return Ok(());
                }
            } else {
                d.recover(g.as_ref())?;
            }
            let root_c = root.canonicalize()?;
            let (tx, rx) = mpsc::channel::<notify::Result<Event>>();
            let mut w = RecommendedWatcher::new(tx, Config::default())?;
            w.watch(&root_c, RecursiveMode::Recursive)?;
            d.log("watching", json!({"root": root_c, "quiet_ms": quiet_ms}));
            let (mut dirty, mut full, mut last) = (BTreeSet::<String>::new(), false, Instant::now());
            let mut last_poll = Instant::now();
            loop {
                match rx.recv_timeout(Duration::from_millis(25)) {
                    Ok(Ok(ev)) if read_only(&ev.kind) => {
                        // an open or read is not a change (Linux inotify reports them, including the directory reads the drive's own
                        // scan makes, which would otherwise keep the quiet window from ever ending)
                        let _ = ev;
                    }
                    Ok(Ok(ev)) => {
                        if ev.need_rescan() {
                            full = true;
                        }
                        for p in &ev.paths {
                            if let Some(r) = weftos_seed_store::fsx::rel_str(&root_c, p) {
                                if !r.is_empty() && !ignored(&r) {
                                    dirty.insert(r);
                                    last = Instant::now();
                                }
                            }
                        }
                        if full {
                            last = Instant::now();
                        }
                    }
                    Ok(Err(e)) => {
                        d.log("watch_error", json!(e.to_string()));
                        full = true;
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(_) => return Err("watcher closed".into()),
                }
                if (!dirty.is_empty() || full) && last.elapsed() >= Duration::from_millis(quiet_ms) {
                    let (ds, f) = (std::mem::take(&mut dirty), std::mem::take(&mut full));
                    if let Err(e) = d.capture(&ds, f) {
                        d.log("capture_error", json!(e.to_string()));
                        dirty.extend(ds);
                    }
                }
                if let (Some(g), true) = (g.as_ref(), last_poll.elapsed() >= Duration::from_secs(poll_s)) {
                    last_poll = Instant::now();
                    match d.refresh(&g, false) {
                        Ok(Some(_)) => {
                            dirty.clear();
                            full = false;
                        }
                        Ok(None) => {}
                        Err(e) => d.log("refresh_error", json!(e.to_string())),
                    }
                }
            }
        }
    }
    Ok(())
}
