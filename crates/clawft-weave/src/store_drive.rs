//! `store.drive.*`: the daemon side of the ADR-131 materialise-plus-watch prototype
//! (`weftos_store::drive`). `weaver store drive <verb>` calls these.
//!
//! - `materialise {name, prefix?, dest, read_only?}`: bind `dest` to the store and fill or refresh it.
//! - `sync-down {root, name?}`: apply remote changes to an existing drive.
//! - `sync-up {name, root, path?}`: push local changes (refused with `read_only`). `path` looks only
//!   at those paths and what is under them instead of scanning the tree.
//! - `resolve {name, root, path, keep: local|remote}`: close one open conflict.
//! - `watch {root}`: ONE scan per call, reporting pending local changes. It does not block. The daemon
//!   loop is ADR-131 work; a shell loop can call this and seal when two reports in a row match.
//! - `sparse {name, prefix?, dest, select}`: `materialise` that fetches only the paths `select`
//!   matches; the rest are recorded as virtual.
//! - `hydrate {root, path, pin?}`: fetch virtual paths; `pin` keeps them from eviction.
//! - `evict {root, path | budget_bytes}`: put clean files back to virtual.
//! - `pool-gc {name, budget_bytes}`: trim the store's shared pool.
//!
//! `select` and `path` are comma-separated. `shared_cas` on `materialise` or `sparse` makes the drive
//! use the daemon's pool for that store from then on. A caller can ask for the pool, never name it.
//!
//! A drive has no size or file-count limit: the disk is the limit. Replies from the verbs that move
//! files carry `unsynced`, the number of files that should have synced and did not; the CLI exits
//! non-zero when it is not 0. A list in a reply is cut at [`MAX_LISTED`] entries, with its full length
//! in `<key>_total`.
//!
//! Nothing is left out by name or content. Only what the tree's `.weftignore` lists stays behind
//! ([`weftos_store::drive::IGNORE_FILE`]), besides the drive's own state.
//!
//! Wired like the S2 verbs: an Admin act on the raw data plane, every path checked by
//! [`Guard`] (absolute, resolved, outside the daemon's own state). `materialise`, `sparse`, `sync-up` and
//! `resolve` change shared state or bind a drive and are recorded in the activity log and on the
//! chain, success or failure. The other verbs record nothing. The verbs other than `materialise`
//! take the existing drive as `root` (`dest` is accepted as the same thing).

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::Deserialize;
use serde_json::{Value, json};
use weftos_store::drive::{self, Dirty, DownReport, Index, Keep, Options, SparseReport, UpReport};
use weftos_store::{Outcome, StoreName, StoreService};

use crate::store_error::{ErrorCode, Fail};
use crate::store_worktree::Op;
use crate::store_worktree_paths::{Guard, Use};

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct P {
    name: Option<String>,
    prefix: Option<String>,
    dest: Option<String>,
    root: Option<String>,
    path: Option<String>,
    keep: Option<String>,
    select: Option<String>,
    budget_bytes: Option<u64>,
    #[serde(default)]
    read_only: bool,
    #[serde(default)]
    shared_cas: bool,
    #[serde(default)]
    pin: bool,
    /// Output format; the CLI formats, the daemon ignores it.
    #[serde(default)]
    #[allow(dead_code)]
    json: bool,
    /// Who is acting; `run_with` reads them from the raw params for the records.
    #[allow(dead_code)]
    agent: Option<String>,
    #[allow(dead_code)]
    host: Option<String>,
}

fn missing(what: &str) -> Fail {
    Fail::coded(ErrorCode::MissingFlag, format!("missing --{what}"))
}

fn need<'a>(v: &'a Option<String>, what: &str) -> Result<&'a str, Fail> {
    v.as_deref().filter(|s| !s.is_empty()).ok_or_else(|| missing(what))
}

/// `root`, or `dest` as its synonym; two different values are refused rather than guessed between.
fn drive_root(p: &P) -> Result<&str, Fail> {
    match (p.root.as_deref().filter(|s| !s.is_empty()), p.dest.as_deref().filter(|s| !s.is_empty())) {
        (Some(r), Some(d)) if r != d => Err(Fail::coded(ErrorCode::InvalidParams, "--root and --dest differ; give one")),
        (Some(r), _) | (None, Some(r)) => Ok(r),
        (None, None) => Err(missing("root")),
    }
}

/// The skipped entries, the ones that should have synced first, so a cut list still shows them.
pub(crate) fn skipped(v: &[drive::Skipped]) -> Value {
    let (failed, by_design): (Vec<_>, Vec<_>) = v.iter().partition(|s| !s.why.excluded_by_design());
    failed.into_iter().chain(by_design).map(|s| json!({"path": s.path, "why": s.why, "detail": s.detail})).collect()
}

/// How many of `v` should have synced and did not.
fn unsynced(v: &[drive::Skipped]) -> usize {
    v.iter().filter(|s| !s.why.excluded_by_design()).count()
}

/// Most entries of any one list in a reply.
const MAX_LISTED: usize = 1000;

/// Cut long lists, so a drive of millions of files still gets a reply that can be read.
fn bounded(v: Value) -> Value {
    match v {
        Value::Object(m) => {
            let mut out = serde_json::Map::new();
            for (k, x) in m {
                if let Some(n) = x.as_array().map(Vec::len).filter(|n| *n > MAX_LISTED) {
                    out.insert(format!("{k}_total"), json!(n));
                }
                out.insert(k, bounded(x));
            }
            Value::Object(out)
        }
        Value::Array(mut a) => {
            a.truncate(MAX_LISTED);
            a.into_iter().map(bounded).collect()
        }
        o => o,
    }
}

pub(crate) fn down_json(r: &DownReport) -> Value {
    json!({
        "created": r.created, "updated": r.updated, "mode_updated": r.mode_updated, "removed": r.removed, "conflicts": r.conflicts,
        "open_conflicts": r.open_conflicts, "unchanged": r.unchanged, "not_placed": r.not_placed, "fetched": r.fetched,
        "bytes_fetched": r.bytes_fetched, "skipped": skipped(&r.skipped), "unsynced": unsynced(&r.skipped),
    })
}

pub(crate) fn up_json(r: &UpReport) -> Value {
    json!({
        "put": r.put, "deleted": r.deleted, "virtual_left": r.virtual_left, "conflicts": r.conflicts, "open_conflicts": r.open_conflicts,
        "bytes_put": r.bytes_put, "conditional": r.conditional, "head_then_write": r.head_then_write,
        "skipped": skipped(&r.skipped), "unsynced": unsynced(&r.skipped),
    })
}

fn sparse_json(r: &SparseReport) -> Value {
    json!({
        "hydrated": r.hydrated, "virtualised": r.virtualised, "unchanged": r.unchanged, "fetched": r.fetched,
        "bytes_fetched": r.bytes_fetched, "conflicts": r.conflicts, "skipped": skipped(&r.skipped), "unsynced": unsynced(&r.skipped),
    })
}

/// Counts instead of path lists, for the chain payload.
fn summary(v: &Value) -> Value {
    match v {
        Value::Object(m) => Value::Object(m.iter().map(|(k, x)| (k.clone(), summary(x))).collect()),
        Value::Array(a) => json!(a.len()),
        o => o.clone(),
    }
}

/// Run one verb. `method` is `store.drive.<verb>`; a refusal carries its [`ErrorCode`].
pub fn run(svc: &StoreService, method: &str, params: Value) -> Result<Value, Fail> {
    run_pooled(svc, method, params, &Guard::from_runtime(), crate::store_rt::drive_pool_root().as_deref())
}

/// [`run_kinded`] with the failure as its message only.
pub fn run_with(svc: &StoreService, method: &str, params: Value, guard: &Guard) -> Result<Value, String> {
    run_kinded(svc, method, params, guard).map_err(|f| f.msg)
}

/// [`run`] with an explicit set of protected paths and no shared pool.
pub fn run_kinded(svc: &StoreService, method: &str, params: Value, guard: &Guard) -> Result<Value, Fail> {
    run_pooled(svc, method, params, guard, None)
}

/// [`run`] with the protected paths and the directory shared pools live under.
pub fn run_pooled(svc: &StoreService, method: &str, params: Value, guard: &Guard, pools: Option<&Path>) -> Result<Value, Fail> {
    let verb = method.strip_prefix("store.drive.").unwrap_or(method).to_owned();
    let who = (params["name"].as_str().map(str::to_owned), params["agent"].as_str().map(str::to_owned), params["host"].as_str().map(str::to_owned));
    let r = dispatch(svc, &verb, params, guard, pools);
    record_verb(svc, &verb, who, &r);
    r.map(bounded)
}

fn record_verb(svc: &StoreService, verb: &str, who: (Option<String>, Option<String>, Option<String>), r: &Result<Value, Fail>) {
    let (kind, op) = match verb {
        "materialise" => ("store.drive.materialise", "DriveMaterialise"),
        "sparse" => ("store.drive.sparse", "DriveSparse"),
        "sync-up" => ("store.drive.sync-up", "DriveSyncUp"),
        "resolve" => ("store.drive.resolve", "DriveResolve"),
        _ => return,
    };
    // Every recorded verb requires `name`; a call that failed before naming one has nothing to attribute to.
    let Some(Ok(name)) = who.0.as_deref().map(StoreName::parse) else { return };
    let actor = format!("{}@{}", who.1.as_deref().unwrap_or("agent"), who.2.as_deref().unwrap_or("?"));
    let (outcome, detail) = match r {
        Ok(v) => (Outcome::Ok, summary(v)),
        Err(e) => (Outcome::Error(e.msg.clone()), json!({"error": e.msg})),
    };
    let bytes = detail["bytes_fetched"].as_u64().or_else(|| detail["bytes_put"].as_u64()).unwrap_or(0);
    svc.record_act(&actor, &name, op, None, bytes, outcome, Some((kind, json!({"store": name.to_string(), "actor": actor, "result": detail}))));
}

/// A path the guard refused.
fn path_refused(m: String) -> Fail {
    Fail::coded(ErrorCode::PathRefused, m)
}

/// Present in `.drive/`: this drive uses the daemon's shared pool.
const POOL_MARK: &str = "pool";

/// The daemon's pool for one store.
fn pool_dir(pools: Option<&Path>, bucket: &str) -> Result<PathBuf, Fail> {
    let root = pools.ok_or_else(|| Fail::coded(ErrorCode::Drive, "this daemon has no directory for a shared pool"))?;
    // The bucket may come from a drive's index file: it must stay one name under the root.
    if bucket.starts_with('.') || !bucket.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._".contains(&b)) {
        return Err(Fail::coded(ErrorCode::Drive, format!("{bucket:?} is not a bucket name")));
    }
    Ok(root.join(bucket))
}

/// The options for the drive at `dest`: the pool if the call asks for it or the drive already has it.
fn drive_options(p: &P, dest: &Path, bucket: &str, pools: Option<&Path>) -> Result<Options, Fail> {
    let pooled = p.shared_cas || dest.join(drive::DRIVE_DIR).join(POOL_MARK).is_file();
    let shared_cas = if pooled { Some(pool_dir(pools, bucket)?) } else { None };
    Ok(Options { read_only: p.read_only, shared_cas, ..Options::default() })
}

fn list_of(v: &Option<String>, what: &str) -> Result<Vec<String>, Fail> {
    let items: Vec<String> = need(v, what)?.split(',').filter(|s| !s.is_empty()).map(str::to_owned).collect();
    if items.is_empty() { Err(missing(what)) } else { Ok(items) }
}

/// `materialise` and `sparse`: bind `dest` and fill it.
fn fill(svc: &StoreService, p: &P, guard: &Guard, pools: Option<&Path>, sparse: bool) -> Result<Value, Fail> {
    let name = live_store(svc, p)?.ok_or_else(|| missing("name"))?;
    let dest = guard.check(need(&p.dest, "dest")?, "dest", Use::WriteDir).map_err(path_refused)?;
    let selectors = if sparse { list_of(&p.select, "select")? } else { Vec::new() };
    let (bucket, prefix) = (name.bucket(), p.prefix.clone().unwrap_or_default());
    let opts = drive_options(p, &dest, &bucket, pools)?;
    let b = Op(svc.operator_objects());
    let out = if sparse {
        sparse_json(&drive::materialise_sparse(&b, &bucket, &prefix, &dest, &selectors, &opts)?)
    } else {
        down_json(&drive::materialise_with(&b, &bucket, &prefix, &dest, &opts)?)
    };
    if p.shared_cas {
        std::fs::write(dest.join(drive::DRIVE_DIR).join(POOL_MARK), b"").map_err(|e| Fail::coded(ErrorCode::Drive, format!("pool mark: {e}")))?;
    }
    Ok(out)
}

/// The drive at `root`, checked against `name` when one is given.
fn existing(svc: &StoreService, p: &P, guard: &Guard) -> Result<(PathBuf, Index), Fail> {
    let root = guard.check(drive_root(p)?, "root", Use::WriteDir).map_err(path_refused)?;
    // Read once: the index of a large tree is large.
    let ix = match live_store(svc, p)? {
        Some(name) => bound_to(&name, &root)?,
        None => Index::load(&root)?.ok_or_else(|| not_a_drive(&root))?,
    };
    Ok((root, ix))
}

fn dispatch(svc: &StoreService, verb: &str, params: Value, guard: &Guard, pools: Option<&Path>) -> Result<Value, Fail> {
    let p: P = serde_json::from_value(params).map_err(|e| Fail::coded(ErrorCode::InvalidParams, format!("invalid params: {e}")))?;
    match verb {
        "materialise" => fill(svc, &p, guard, pools, false),
        "sparse" => fill(svc, &p, guard, pools, true),
        "sync-down" => {
            let (root, ix) = existing(svc, &p, guard)?;
            let opts = drive_options(&p, &root, &ix.bucket, pools)?;
            let b = Op(svc.operator_objects());
            Ok(down_json(&drive::sync_down_with(&b, &root, &opts)?))
        }
        "sync-up" => {
            let name = live_store(svc, &p)?.ok_or_else(|| missing("name"))?;
            let root = guard.check(drive_root(&p)?, "root", Use::WriteDir).map_err(path_refused)?;
            bound_to(&name, &root)?;
            let opts = drive_options(&p, &root, &name.bucket(), pools)?;
            let b = Op(svc.operator_objects());
            let dirty = match p.path.as_deref() {
                // The whole value too: a file name may hold a comma, and a name of nothing is harmless.
                Some(whole) => Dirty::paths(list_of(&p.path, "path")?.into_iter().chain([whole.to_owned()])),
                None => Dirty::Tree,
            };
            Ok(up_json(&drive::sync_up_paths(&b, &root, &dirty, &opts)?))
        }
        "hydrate" => {
            let (root, ix) = existing(svc, &p, guard)?;
            let paths = list_of(&p.path, "path")?;
            let opts = drive_options(&p, &root, &ix.bucket, pools)?;
            let r = drive::hydrate(&Op(svc.operator_objects()), &root, &paths, p.pin, &opts)?;
            Ok(json!({
                "hydrated": r.hydrated, "already_hydrated": r.already_hydrated, "missing": r.missing,
                "fetched": r.fetched, "bytes_fetched": r.bytes_fetched, "skipped": skipped(&r.skipped),
                "unsynced": unsynced(&r.skipped) + r.missing.len(),
            }))
        }
        "evict" => {
            let (root, ix) = existing(svc, &p, guard)?;
            let opts = drive_options(&p, &root, &ix.bucket, pools)?;
            let r = match (p.path.is_some(), p.budget_bytes) {
                (true, None) => drive::evict(&root, &list_of(&p.path, "path")?, &opts)?,
                (false, Some(budget)) => drive::evict_lru_to_budget(&root, budget, &opts)?,
                _ => return Err(Fail::coded(ErrorCode::InvalidParams, "give --path or --budget-bytes, one of them")),
            };
            Ok(json!({
                "evicted": r.evicted, "bytes_reclaimed": r.bytes_reclaimed, "bytes_still_cached": r.bytes_still_cached,
                "refused": skipped(&r.refused),
            }))
        }
        "pool-gc" => {
            let name = live_store(svc, &p)?.ok_or_else(|| missing("name"))?;
            let budget = p.budget_bytes.ok_or_else(|| missing("budget-bytes"))?;
            let r = drive::gc_pool(&pool_dir(pools, &name.bucket())?, budget, drive::DEFAULT_STALE_TMP_AGE, SystemTime::now())?;
            Ok(json!(r))
        }
        "resolve" => {
            let name = live_store(svc, &p)?.ok_or_else(|| missing("name"))?;
            let root = guard.check(drive_root(&p)?, "root", Use::WriteDir).map_err(path_refused)?;
            bound_to(&name, &root)?;
            let path = need(&p.path, "path")?;
            let keep = match need(&p.keep, "keep")? {
                "local" => Keep::Local,
                "remote" => Keep::Remote,
                o => return Err(Fail::coded(ErrorCode::InvalidParams, format!("--keep must be local or remote, not {o:?}"))),
            };
            let moved = drive::resolve(&root, path, keep)?;
            Ok(json!({"resolved": path, "kept": p.keep, "moved_aside": moved}))
        }
        "watch" => {
            let root = guard.check(drive_root(&p)?, "root", Use::WriteDir).map_err(path_refused)?;
            let ix = Index::load(&root)?.ok_or_else(|| not_a_drive(&root))?;
            let s = drive::scan(&root, &ix, &Options::default().limits)?;
            let ch: Vec<Value> = s.changes.iter().map(|c| json!({"path": c.path, "change": c.kind, "size": c.size})).collect();
            Ok(json!({"changes": ch, "skipped": skipped(&s.skipped), "open_conflicts": ix.conflicts.len()}))
        }
        other => Err(Fail::coded(ErrorCode::InvalidParams, format!("unknown drive verb: {other}"))),
    }
}

/// The named store, if a name was given. It must not be archived.
fn live_store(svc: &StoreService, p: &P) -> Result<Option<StoreName>, Fail> {
    let Some(n) = p.name.as_deref().filter(|s| !s.is_empty()) else { return Ok(None) };
    let name = StoreName::parse(n).map_err(|e| Fail::coded(ErrorCode::InvalidParams, e.to_string()))?;
    if svc.is_archived(&name) == Some(true) {
        return Err(Fail::coded(ErrorCode::Archived, format!("{name} is archived; refusing")));
    }
    Ok(Some(name))
}

/// The drive must be bound to the store the call names.
fn bound_to(name: &StoreName, root: &std::path::Path) -> Result<Index, Fail> {
    let ix = Index::load(root)?.ok_or_else(|| not_a_drive(root))?;
    if ix.bucket == name.bucket() {
        Ok(ix)
    } else {
        Err(Fail::coded(ErrorCode::WrongStore, format!("{} is bound to bucket {}, not {name}", root.display(), ix.bucket)))
    }
}

fn not_a_drive(root: &std::path::Path) -> Fail {
    Fail::coded(ErrorCode::Drive, format!("{} is not a drive", root.display()))
}

/// Dispatch one `store.drive.*` verb on the daemon's service.
pub async fn handle(method: &str, params: Value) -> clawft_rpc::Response {
    let Some(svc) = crate::store_rt::global() else {
        return Fail::coded(ErrorCode::StoreNotRunning, "the object store is not running on this daemon").into_response();
    };
    let method = method.to_owned();
    match tokio::task::spawn_blocking(move || run(&svc, &method, params)).await {
        Ok(Ok(v)) => clawft_rpc::Response::success(v),
        Ok(Err(fail)) => fail.into_response(),
        Err(e) => clawft_rpc::Response::error(format!("store task failed: {e}")),
    }
}

#[cfg(all(test, unix))] // fixtures use unix permissions and sockets
#[path = "store_drive_tests.rs"]
mod tests;
