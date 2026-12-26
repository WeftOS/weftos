//! Tri-state sparse / demand-pull worktrees over the shared host CAS pool.
//!
//! A sparse drive records every remote object in `.drive/index.json` while placing only the paths
//! matched by `selectors` on disk (`Placement::Hydrated`). Unmatched entries stay
//! `Placement::Virtual`: zero GETs on initial materialise, zero deletions on `sync_up`, metadata
//! updated in place on `sync_down`. Call [`hydrate`] to demand-pull paths through the shared CAS
//! pool, and [`evict`] / [`evict_lru_to_budget`] to reclaim working-tree disk space safely.

use std::collections::{BTreeSet, HashMap};
use std::path::Path;

use super::cas::Cas;
use super::index::{Entry, Index, Local, Placement, local_state, lock_drive};
use super::materialise::{place_file, run_down};
use super::mounts::Mounts;
use super::remote::{attrs_of, fetch_to_cas};
use super::seen::Seen;
use super::{DRIVE_DIR, DriveError, Options, Result, Skipped, log_event, norm_prefix, now_ms};
use crate::backend::{ObjectBackend, ObjectMeta};

/// Outcome of [`materialise_sparse`].
#[derive(Debug, Default, Clone)]
pub struct SparseReport {
    /// Paths newly placed on disk (`Placement::Hydrated`).
    pub hydrated: Vec<String>,
    /// Paths indexed from remote metadata only (`Placement::Virtual`, zero GETs).
    pub virtualised: Vec<String>,
    /// Existing hydrated paths kept as-is.
    pub unchanged: usize,
    /// Actual remote object downloads (GETs).
    pub fetched: usize,
    pub bytes_fetched: u64,
    pub skipped: Vec<Skipped>,
    pub stale_tmp_removed: usize,
    /// Paths where the remote and a local file disagree; the local file is kept.
    pub conflicts: Vec<String>,
}

/// Outcome of [`hydrate`].
#[derive(Debug, Default, Clone)]
pub struct HydrateReport {
    /// Paths transitioned from `Virtual` -> `Hydrated` (or `Pinned`).
    pub hydrated: Vec<String>,
    /// Paths already present on disk.
    pub already_hydrated: usize,
    /// Paths not found in the drive index.
    pub missing: Vec<String>,
    /// Remote GETs performed (0 when bytes were already in the shared CAS pool).
    pub fetched: usize,
    pub bytes_fetched: u64,
    pub skipped: Vec<Skipped>,
}

/// Return `true` if `rel` matches at least one sparse selector.
///
/// Supported selector forms (case-sensitive POSIX relative paths):
/// - `""` or `"*"` or `"**"` matches everything
/// - trailing `"/"` matches that directory prefix (e.g. `"crates/weftos-store/"`)
/// - `"dir/**"` matches everything under `dir/`
/// - `"*.rs"` or `"src/*.rs"` matches glob with `*` wildcards (single-segment for `*`,
///   multi-segment for `**`)
/// - exact relative path (e.g. `"Cargo.toml"`)
pub fn path_matches_selectors(rel: &str, selectors: &[String]) -> bool {
    if selectors.is_empty() {
        return true;
    }
    selectors.iter().any(|sel| match_one(rel, sel))
}

fn match_one(rel: &str, raw: &str) -> bool {
    let sel = raw.trim_start_matches("./").trim_start_matches('/');
    if sel.is_empty() || sel == "*" || sel == "**" {
        return true;
    }
    if let Some(dir) = sel.strip_suffix('/') {
        return rel == dir || rel.starts_with(&format!("{dir}/"));
    }
    if let Some(dir) = sel.strip_suffix("/**").filter(|d| !d.contains('*')) {
        return rel == dir || rel.starts_with(&format!("{dir}/"));
    }
    if let Some(suffix) = sel.strip_prefix("**/") {
        return rel == suffix
            || rel.ends_with(&format!("/{suffix}"))
            || glob_match(suffix, rel)
            || rel.split('/').any(|seg| glob_match(suffix, seg));
    }
    glob_match(sel, rel)
}

fn glob_match(pat: &str, text: &str) -> bool {
    let (p, t) = (pat.as_bytes(), text.as_bytes());
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star, mut match_t) = (None::<usize>, 0usize);
    while ti < t.len() {
        if pi < p.len() && p[pi] == b'*' {
            // `**` crosses `/`; single `*` matches within one path segment.
            let multi = pi + 1 < p.len() && p[pi + 1] == b'*';
            if multi {
                let stars = pi;
                while pi < p.len() && p[pi] == b'*' {
                    pi += 1;
                }
                if pi == p.len() {
                    return true;
                }
                // `a/**/b` also matches `a/b`: a whole-segment `**` may stand for no segment.
                let whole = pat[pi..].starts_with('/') && (pat[..stars].is_empty() || pat[..stars].ends_with('/'));
                if whole && text.is_char_boundary(ti) && glob_match(&pat[pi + 1..], &text[ti..]) {
                    return true;
                }
                let mut rest = ti;
                while rest <= t.len() {
                    if let (Ok(ps), Ok(ts)) = (
                        std::str::from_utf8(&p[pi..]),
                        std::str::from_utf8(&t[rest..]),
                    ) && glob_match(ps, ts)
                    {
                        return true;
                    }
                    rest += 1;
                }
                return false;
            }
            star = Some(pi);
            match_t = ti;
            pi += 1;
        } else if pi < p.len() && p[pi] == t[ti] {
            pi += 1;
            ti += 1;
        } else if let Some(sp) = star {
            if t[match_t] == b'/' {
                return false;
            }
            match_t += 1;
            ti = match_t;
            pi = sp + 1;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }
    pi == p.len()
}

/// Bind `dest` to `(bucket, prefix)` and materialise only paths matching `selectors`.
///
/// Unmatched remote objects are recorded as `Placement::Virtual` with **zero GETs**. Placement and
/// conflicts follow the same rules as `sync_down`: a local file is never overwritten.
/// Safe to call repeatedly; uses `opts.shared_cas` when set so sibling worktrees share one blob pool.
pub fn materialise_sparse<B: ObjectBackend + ?Sized>(
    backend: &B,
    bucket: &str,
    prefix: &str,
    dest: &Path,
    selectors: &[String],
    opts: &Options,
) -> Result<SparseReport> {
    if bucket.is_empty() {
        return Err(DriveError::Invalid("empty bucket".into()));
    }
    let prefix = norm_prefix(prefix);
    std::fs::create_dir_all(dest.join(DRIVE_DIR))?;
    let _lock = lock_drive(dest)?;
    let mut index = match Index::load(dest)? {
        Some(ix) if ix.bucket == bucket && ix.prefix == prefix => ix,
        Some(ix) => {
            return Err(DriveError::Invalid(format!(
                "{} is already bound to {}/{}, not {bucket}/{prefix}",
                dest.display(),
                ix.bucket,
                ix.prefix
            )));
        }
        None => Index::new(bucket, &prefix, opts.device.as_deref()),
    };
    index.sparse_selectors = selectors.to_vec();
    // Newly selected paths that are not on disk are forgotten so the refresh places them.
    let mounts = Mounts::look(dest, &index);
    index.entries.retain(|rel, e| {
        e.placement != Placement::Virtual
            || !path_matches_selectors(rel, selectors)
            || mounts.holding(rel)
            || std::fs::symlink_metadata(dest.join(rel)).is_ok()
    });
    let had_virtual: BTreeSet<String> = index
        .entries
        .iter()
        .filter(|(_, e)| e.placement == Placement::Virtual)
        .map(|(rel, _)| rel.clone())
        .collect();
    let down = run_down(backend, dest, &mut index, opts)?;
    let is_virtual = |rel: &String| {
        index
            .entries
            .get(rel)
            .is_some_and(|e| e.placement == Placement::Virtual)
    };
    Ok(SparseReport {
        hydrated: down
            .created
            .into_iter()
            .chain(down.updated)
            .filter(|rel| !is_virtual(rel))
            .collect(),
        virtualised: index
            .entries
            .iter()
            .filter(|(rel, e)| e.placement == Placement::Virtual && !had_virtual.contains(*rel))
            .map(|(rel, _)| rel.clone())
            .collect(),
        unchanged: down.unchanged,
        fetched: down.fetched,
        bytes_fetched: down.bytes_fetched,
        skipped: down.skipped,
        stale_tmp_removed: down.stale_tmp_removed,
        conflicts: down.conflicts,
    })
}

/// Demand-pull `paths` from the shared CAS pool (or remote store on miss) into `dest`.
///
/// When `pin` is `true`, hydrated entries are marked `Placement::Pinned` so LRU eviction keeps them.
pub fn hydrate<B: ObjectBackend + ?Sized>(
    backend: &B,
    dest: &Path,
    paths: &[String],
    pin: bool,
    opts: &Options,
) -> Result<HydrateReport> {
    let _lock = lock_drive(dest)?;
    let mut index = Index::load(dest)?
        .ok_or_else(|| DriveError::Invalid(format!("{} is not a drive", dest.display())))?;
    let cas = Cas::for_drive(dest, opts.shared_cas.as_deref());
    let mut known: HashMap<String, String> = index
        .entries
        .values()
        .filter(|e| !e.hash.is_empty())
        .map(|e| (e.etag.clone(), e.hash.clone()))
        .collect();
    let mut rep = HydrateReport::default();
    let ts = now_ms();
    let mounts = Mounts::settle(dest, &mut index);

    for rel in paths {
        if mounts.holding_now(rel) {
            continue;
        }
        let Some(mut entry) = index.entries.get(rel).cloned() else {
            rep.missing.push(rel.clone());
            continue;
        };
        if entry.placement != Placement::Virtual {
            entry.last_accessed_ms = ts;
            if pin {
                entry.placement = Placement::Pinned;
            }
            index.entries.insert(rel.clone(), entry);
            rep.already_hydrated += 1;
            continue;
        }
        if index.conflicts.contains_key(rel) {
            rep.skipped
                .push(Skipped::io(rel, "open conflict; resolve it first"));
            continue;
        }
        match hydrate_one(
            backend,
            dest,
            &cas,
            &index,
            &mounts,
            rel,
            entry,
            &mut known,
            opts.limits.max_file,
            super::links::SUPPORTED && opts.filter != super::Filter::Guarded,
            &mut rep,
        ) {
            Ok(mut placed) => {
                placed.placement = if pin {
                    Placement::Pinned
                } else {
                    Placement::Hydrated
                };
                placed.last_accessed_ms = ts;
                index.entries.insert(rel.clone(), placed);
                rep.hydrated.push(rel.clone());
                log_event(dest, if pin { "hydrate-pin" } else { "hydrate" }, rel);
            }
            Err(e) => rep.skipped.push(Skipped::io(rel, e)),
        }
    }
    mounts.remember(&mut index);
    rep.skipped.extend(mounts.report(&opts.rules(dest)?));
    index.save(dest)?;
    Ok(rep)
}

/// Fetch and place one `Virtual` entry. Refuses when a local file with other bytes is in the way.
#[allow(clippy::too_many_arguments)]
fn hydrate_one<B: ObjectBackend + ?Sized>(
    b: &B,
    dest: &Path,
    cas: &Cas,
    index: &Index,
    mounts: &Mounts,
    rel: &str,
    mut entry: Entry,
    known: &mut HashMap<String, String>,
    max_file: u64,
    links: bool,
    rep: &mut HydrateReport,
) -> Result<Entry> {
    // Refuse a symlinked parent before looking at (or writing) anything under it.
    crate::share::join_under(dest, rel).map_err(|e| DriveError::Invalid(e.to_string()))?;
    let key = index.key(rel);
    let meta = ObjectMeta {
        key: key.clone(),
        size: entry.size,
        etag: entry.etag.clone(),
    };
    let hash = if !entry.hash.is_empty() && cas.has(&entry.hash) {
        entry.hash.clone()
    } else {
        let (hash, n) = fetch_to_cas(b, &index.bucket, &meta, cas, known)?;
        if n > 0 {
            rep.fetched += 1;
            rep.bytes_fetched += n;
        }
        hash
    };
    known.insert(entry.etag.clone(), hash.clone());
    let attrs = attrs_of(b, &index.bucket, &key)?;
    if attrs.symlink && !links {
        return Err(DriveError::Invalid("a symlink this drive does not make".into()));
    }
    let same_kind = || std::fs::symlink_metadata(dest.join(rel)).is_ok_and(|m| m.is_symlink() == attrs.symlink);
    let seen = Seen::of(&dest.join(rel));
    match local_state(dest, rel, None, max_file, links)? {
        Local::Missing => {}
        Local::Untracked { hash: local } if local == hash && same_kind() => {}
        _ => {
            return Err(DriveError::Invalid(
                "a local file is in the way; not overwritten".into(),
            ));
        }
    }
    let (size, mtime_ns) = place_file(dest, cas, rel, &hash, attrs, mounts, seen)?;
    entry.size = size;
    entry.mtime_ns = mtime_ns;
    entry.hash = hash;
    entry.exec = attrs.executable && !attrs.symlink;
    entry.link = attrs.symlink;
    Ok(entry)
}
