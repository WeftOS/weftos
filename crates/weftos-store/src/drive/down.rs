//! Bring a tree up to a listing: compare each object with the index, move bytes and attributes
//! [`Options::jobs`](super::Options) at a time, record each result on the calling thread, then
//! apply remote deletes.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use super::cas::{Cas, write_atomic};
use super::conflict::{ConflictKind, RemoteBytes, record};
use super::index::{Entry, Index, Local, Placement, is_exec, local_state, mtime_ns};
use super::links;
use super::materialise::place_file;
use super::mounts::Mounts;
use super::remote::{self, Listing, attrs_of, fetch_to_cas};
use super::seen::{self, Seen};
use super::xfer::{Checkpoint, run_jobs};
use super::{DownReport, DriveError, Options, Result, Rules, SkipWhy, Skipped, doubt, log_event};
use crate::backend::{BackendError, ObjectAttrs, ObjectBackend, ObjectMeta};
use crate::fsmode::observed_exec;

mod deletes;
use deletes::{apply_deletes, in_the_way};

/// One piece of work that needs the store.
enum Job {
    /// Fetch one content, which one or more paths hold, and read each path's attributes.
    Fetch(Vec<String>),
    /// Same bytes, new modification stamp: read the attributes.
    Mode(String),
}

enum Done {
    /// The object is no longer the one that was listed.
    Changed,
    Fetched { hash: String, bytes: u64, attrs: Vec<ObjectAttrs> },
    /// `None`: the object is gone.
    Mode(Option<ObjectAttrs>),
}

/// What the apply steps share.
struct Ctx<'a> {
    dest: &'a Path,
    cas: Cas,
    listing: Listing,
    rules: Rules,
    max: u64,
    /// Links in the store become links here: not in a scoped view, nor where there are none.
    links: bool,
    /// Folders nothing is done under.
    mounts: &'a Mounts,
}

pub(crate) fn apply_remote<B: ObjectBackend + ?Sized>(
    b: &B,
    dest: &Path,
    index: &mut Index,
    opts: &Options,
    mounts: &Mounts,
    rep: &mut DownReport,
) -> Result<()> {
    let bucket = index.bucket.clone();
    let prefix = index.prefix.clone();
    let rules = opts.rules(dest)?;
    let listing = remote::list(b, &bucket, &prefix, &opts.limits, &rules)?;
    let gone = index.entries.keys().filter(|k| !listing.seen.contains(*k)).cloned().collect();
    apply_listing(b, dest, index, opts, rules, listing, gone, mounts, rep)
}

/// Apply what `listing` says about the paths in it, and delete `gone`: paths in the index that the
/// store no longer has.
#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_listing<B: ObjectBackend + ?Sized>(
    b: &B,
    dest: &Path,
    index: &mut Index,
    opts: &Options,
    rules: Rules,
    mut listing: Listing,
    gone: Vec<String>,
    mounts: &Mounts,
    rep: &mut DownReport,
) -> Result<()> {
    rep.skipped.append(&mut listing.skipped);
    let ctx = Ctx { dest, cas: Cas::for_drive(dest, opts.shared_cas.as_deref()), listing, links: links::SUPPORTED && !rules.is_guarded(), rules, max: opts.limits.max_file, mounts };
    let applied = apply_to(b, &ctx, index, opts, gone, rep);
    // Whether or not the run got through: what it came across is remembered and said.
    ctx.mounts.remember(index);
    rep.skipped.extend(ctx.mounts.report(&ctx.rules));
    applied
}

fn apply_to<B: ObjectBackend + ?Sized>(b: &B, ctx: &Ctx<'_>, index: &mut Index, opts: &Options, gone: Vec<String>, rep: &mut DownReport) -> Result<()> {
    let dest = ctx.dest;
    let bucket = index.bucket.clone();
    let prefix = index.prefix.clone();
    let known: HashMap<String, String> =
        index.entries.values().filter(|e| !e.hash.is_empty()).map(|e| (e.etag.clone(), e.hash.clone())).collect();

    // A delete whose name is in the way of an arriving one (renamed by case only, or a file that
    // became a folder or the other way round) goes first, or it would take the new file with it.
    // Written down before the first removal: a run stopped before it saves the index must not
    // leave a file that is gone to be sent as a delete.
    let placed = |rel: &&String| index.entries.get(*rel).is_some_and(|e| e.placement != Placement::Virtual);
    doubt::plan_pull(dest, gone.iter().filter(placed).map(String::as_str))?;
    let (first, late) = in_the_way(ctx, index, gone)?;
    apply_deletes(b, ctx, index, first, rep)?;
    let jobs = plan(ctx, index, rep);
    let mut checkpoint = Checkpoint::new();
    run_jobs(
        jobs,
        opts.jobs,
        |job: &Job| -> Result<Done> {
            match job {
                Job::Fetch(rels) => {
                    let meta = &ctx.listing.objects[&rels[0]];
                    let (hash, bytes) = match fetch_to_cas(b, &bucket, meta, &ctx.cas, &known) {
                        // Rewritten or removed since the listing: the next run takes what is there then.
                        Err(DriveError::Backend(BackendError::Stale(_) | BackendError::NoObject(_))) => return Ok(Done::Changed),
                        r => r?,
                    };
                    // One HEAD per placed path for its attributes, not for the unchanged ones.
                    let attrs = rels.iter().map(|rel| attrs_of(b, &bucket, &format!("{prefix}{rel}"))).collect::<Result<_>>()?;
                    Ok(Done::Fetched { hash, bytes, attrs })
                }
                Job::Mode(rel) => match b.attrs(&bucket, &format!("{prefix}{rel}")) {
                    Ok(a) => Ok(Done::Mode(Some(a))),
                    // Gone between the listing and now: the next refresh sees the delete.
                    Err(BackendError::NoObject(_)) => Ok(Done::Mode(None)),
                    Err(e) => Err(e.into()),
                },
            }
        },
        |job, done| {
            match (job, done?) {
                (Job::Fetch(rels), Done::Fetched { hash, bytes, attrs }) => {
                    if bytes > 0 {
                        rep.fetched += 1;
                        rep.bytes_fetched += bytes;
                    }
                    for (rel, attrs) in rels.iter().zip(attrs) {
                        fetched(ctx, index, rel, &hash, attrs, rep)?;
                    }
                }
                (Job::Mode(rel), Done::Mode(Some(attrs))) => mode_apply(ctx, index, &rel, attrs, rep)?,
                (Job::Mode(_), Done::Mode(None)) => rep.unchanged += 1,
                (Job::Fetch(rels), Done::Changed) => rep.skipped.extend(rels.iter().map(|rel| Skipped::new(rel, SkipWhy::Changed))),
                _ => return Err(DriveError::Invalid("a transfer answered the wrong job".into())),
            }
            checkpoint.tick(|| index.save(dest))
        },
    )?;
    apply_deletes(b, ctx, index, late, rep)
}

/// Everything that can be settled from the listing, the index and a `stat`; the rest becomes jobs.
fn plan(ctx: &Ctx<'_>, index: &mut Index, rep: &mut DownReport) -> Vec<Job> {
    let dest = ctx.dest;
    let mut modes = Vec::new();
    // Paths with the same etag and size hold the same bytes: one fetch serves them all.
    let mut groups: BTreeMap<(String, u64), Vec<String>> = BTreeMap::new();
    for (rel, meta) in &ctx.listing.objects {
        if index.conflicts.contains_key(rel) {
            rep.open_conflicts += 1;
            continue;
        }
        if ctx.mounts.holding(rel) {
            continue;
        }
        let entry = index.entries.get(rel);
        let stamp = ctx.listing.stamps.get(rel).map_or("", String::as_str);
        if let Some(e) = entry.filter(|e| e.placement == Placement::Virtual && !present(dest, rel)) {
            // Virtual entry: keep metadata fresh in place with zero GETs and do not place bytes.
            if e.etag == meta.etag && e.size == meta.size {
                if !stamp.is_empty() && e.stamp != stamp {
                    let mut next = e.clone();
                    next.stamp = stamp.to_owned();
                    index.entries.insert(rel.clone(), next);
                }
                rep.unchanged += 1;
            } else {
                let next = virtual_entry(meta, stamp, e.exec, e.last_accessed_ms);
                index.entries.insert(rel.clone(), next);
                rep.updated.push(rel.clone());
                rep.not_placed.push(rel.clone());
                log_event(dest, "virtual-update", rel);
            }
            continue;
        }
        if entry.is_none()
            && !index.sparse_selectors.is_empty()
            && !super::sparse::path_matches_selectors(rel, &index.sparse_selectors)
            && !present(dest, rel)
        {
            index.entries.insert(rel.clone(), virtual_entry(meta, stamp, false, 0));
            rep.not_placed.push(rel.clone());
            continue;
        }
        if let Some(e) = entry.filter(|e| e.etag == meta.etag && e.size == meta.size) {
            // Same bytes. A mode-only change on the store (a put of the same bytes with another
            // execute attribute) keeps the etag and size, and shows only in the listing's stamp:
            // ask for the object's attributes only where the stamp moved (or is not known yet),
            // never one HEAD per object on every refresh.
            let settled = stamp.is_empty() || e.stamp == stamp;
            if settled {
                rep.unchanged += 1;
            } else {
                modes.push(Job::Mode(rel.clone()));
            }
            continue;
        }
        if let Ok(md) = std::fs::symlink_metadata(dest.join(rel))
            && !(md.is_file() || ctx.links && md.is_symlink())
        {
            // A folder where the file goes may itself be a mount point.
            if !(md.is_dir() && ctx.mounts.holding_dir(rel)) {
                rep.skipped.push(Skipped::io(rel, IN_THE_WAY));
            }
            continue;
        }
        groups.entry((meta.etag.clone(), meta.size)).or_default().push(rel.clone());
    }
    // In path order of each group's first member, so a run works through the tree in order.
    let mut fetches: Vec<Vec<String>> = groups.into_values().collect();
    fetches.sort();
    modes.extend(fetches.into_iter().map(Job::Fetch));
    modes
}

const UNDER_A_LINK: &str = "a folder above it is now a symlink";
const IN_THE_WAY: &str = "a directory, symlink or oversized file is in the way";

fn virtual_entry(meta: &ObjectMeta, stamp: &str, exec: bool, last_accessed_ms: u64) -> Entry {
    Entry {
        size: meta.size,
        mtime_ns: 0,
        hash: String::new(),
        etag: meta.etag.clone(),
        exec,
        link: false,
        stamp: stamp.to_owned(),
        placement: Placement::Virtual,
        last_accessed_ms,
    }
}

/// The index entry for a local file that already holds the store's bytes.
fn adopted(before: Option<&std::fs::Metadata>, index: &Index, rel: &str, hash: &str, etag: &str) -> Result<Entry> {
    let md = before.ok_or_else(|| DriveError::Io(format!("{rel}: it appeared while being read")))?;
    Ok(Entry {
        size: md.len(),
        mtime_ns: mtime_ns(md),
        hash: hash.to_owned(),
        etag: etag.to_owned(),
        exec: !md.is_symlink() && is_exec(md),
        link: md.is_symlink(),
        stamp: String::new(),
        placement: index.placement_after_write(rel),
        last_accessed_ms: super::now_ms(),
    })
}

/// `rel`'s remote bytes are in the CAS: place them, adopt the local file, or record a conflict.
/// The tree is looked at now, not when the run was planned: hours may lie between.
fn fetched(ctx: &Ctx<'_>, index: &mut Index, rel: &str, hash: &str, attrs: ObjectAttrs, rep: &mut DownReport) -> Result<()> {
    let dest = ctx.dest;
    if attrs.symlink && !ctx.links {
        rep.skipped.push(Skipped::new(rel, SkipWhy::Symlink));
        return Ok(());
    }
    if ctx.mounts.holding_now(rel) {
        return Ok(());
    }
    // Neither read nor written through a link: what is behind it may not be in this drive.
    if crate::share::join_under(dest, rel).is_err() {
        rep.skipped.push(Skipped::io(rel, UNDER_A_LINK));
        return Ok(());
    }
    let meta = &ctx.listing.objects[rel];
    let stamp = ctx.listing.stamps.get(rel).map_or("", String::as_str);
    let entry = index.entries.get(rel).cloned();
    let before = std::fs::symlink_metadata(dest.join(rel)).ok();
    // The same bytes as a file and as a link are two different things.
    let same_kind = before.as_ref().is_some_and(|m| m.is_symlink() == attrs.symlink);
    let local = match local_state(dest, rel, entry.as_ref(), ctx.max, ctx.links) {
        Ok(l) => l,
        Err(e) => {
            rep.skipped.push(Skipped::io(rel, e));
            return Ok(());
        }
    };
    // Looking can take long: what is here now may be a mount that appeared during it.
    if ctx.mounts.holding_now(rel) {
        return Ok(());
    }
    let (kind, local_hash) = match (entry.is_some(), local) {
        (_, Local::NotFile) => {
            rep.skipped.push(Skipped::io(rel, IN_THE_WAY));
            return Ok(());
        }
        (true, Local::Unchanged) | (false, Local::Missing) => {
            let seen = before.as_ref().map(Seen::from_md);
            place(ctx, index, rel, hash, meta, stamp, entry.is_none(), attrs, seen, rep);
            return Ok(());
        }
        (true, Local::Missing) => (ConflictKind::RemoteModifiedLocalDeleted, None),
        // Both sides hold the same bytes: a pull that placed this file and died before saving the
        // index, or the same edit made twice. Adopt, as the create case does.
        (true, Local::Modified { hash: lh }) if lh == hash && same_kind => {
            let next = adopted(before.as_ref(), index, rel, hash, &meta.etag)?;
            index.entries.insert(rel.to_owned(), next);
            rep.unchanged += 1;
            return Ok(());
        }
        (true, Local::Modified { hash: lh }) => (ConflictKind::BothModified, Some(lh)),
        // Same bytes on both sides: adopt the file, no conflict.
        (false, Local::Untracked { hash: lh }) if lh == hash && same_kind => {
            let next = adopted(before.as_ref(), index, rel, hash, &meta.etag)?;
            index.entries.insert(rel.to_owned(), next);
            return Ok(());
        }
        (false, Local::Untracked { hash: lh }) => (ConflictKind::BothCreated, Some(lh)),
        _ => return Ok(()),
    };
    let blob = ctx.cas.blob(hash)?;
    let remote = RemoteBytes { etag: &meta.etag, file: &blob, hash, attrs };
    record(dest, index, rel, kind, Some(remote), local_hash.as_deref(), "")?;
    rep.conflicts.push(rel.to_owned());
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn place(ctx: &Ctx<'_>, index: &mut Index, rel: &str, hash: &str, meta: &ObjectMeta, stamp: &str, created: bool, attrs: ObjectAttrs, seen: Option<Seen>, rep: &mut DownReport) {
    let dest = ctx.dest;
    match place_file(dest, &ctx.cas, rel, hash, attrs, ctx.mounts, seen) {
        Ok((size, mt)) => {
            let placement = index.placement_after_write(rel);
            index.entries.insert(
                rel.to_owned(),
                Entry {
                    size,
                    mtime_ns: mt,
                    hash: hash.to_owned(),
                    etag: meta.etag.clone(),
                    exec: attrs.executable && !attrs.symlink,
                    link: attrs.symlink,
                    stamp: stamp.to_owned(),
                    placement,
                    last_accessed_ms: super::now_ms(),
                },
            );
            if created {
                rep.created.push(rel.to_owned());
                log_event(dest, "place", rel);
            } else {
                rep.updated.push(rel.to_owned());
                log_event(dest, "update", rel);
            }
        }
        Err(e) => rep.skipped.push(Skipped::io(rel, e)),
    }
}

/// The listing says this object has the bytes the index holds but a different modification stamp:
/// its attributes say whether the execute bit changed, or whether it became a link or a file, and
/// if so that is applied here. A file the user has edited, deleted or chmod-ed since the last sync
/// is left alone (the stamp is still recorded, so there is no HEAD on the next refresh); a local
/// mode change then goes out with the next `sync_up`, last writer wins.
fn mode_apply(ctx: &Ctx<'_>, index: &mut Index, rel: &str, remote: ObjectAttrs, rep: &mut DownReport) -> Result<()> {
    let dest = ctx.dest;
    let stamp = ctx.listing.stamps.get(rel).map_or("", String::as_str);
    let Some(e) = index.entries.get(rel).cloned() else { return Ok(()) };
    if ctx.mounts.holding_now(rel) {
        return Ok(());
    }
    // A look by key has no stamp: the old one stays, and the next listing compares against it.
    let stamp = if stamp.is_empty() { e.stamp.as_str() } else { stamp };
    let mut next = Entry { stamp: stamp.to_owned(), ..e.clone() };
    if e.placement == Placement::Virtual {
        next.exec = remote.executable;
        index.entries.insert(rel.to_owned(), next);
        rep.unchanged += 1;
        return Ok(());
    }
    if remote.symlink != e.link {
        return retype(ctx, index, rel, &e, next, remote, rep);
    }
    let remote_exec = remote.executable;
    if remote_exec == e.exec || e.link {
        index.entries.insert(rel.to_owned(), next);
        rep.unchanged += 1;
        return Ok(());
    }
    let Ok(path) = crate::share::join_under(dest, rel) else {
        rep.skipped.push(Skipped::io(rel, UNDER_A_LINK));
        return Ok(());
    };
    match (local_state(dest, rel, Some(&e), ctx.max, ctx.links), std::fs::symlink_metadata(&path)) {
        (Ok(Local::Unchanged), Ok(md)) if md.is_file() => {
            if observed_exec(&md, e.exec) == e.exec {
                // Untouched locally: apply the store's attribute in place (same inode, so a
                // hard-linked view base follows). Where the platform has no execute bit this
                // only records the store's value; the file is not touched.
                crate::fsmode::apply_exec(&path, &md, remote_exec)?;
                next.exec = remote_exec;
                index.entries.insert(rel.to_owned(), next);
                if !crate::fsmode::EXEC_BIT_SUPPORTED {
                    // Nothing on disk changed: the attribute is only recorded, so no update is reported.
                    rep.unchanged += 1;
                    return Ok(());
                }
                rep.updated.push(rel.to_owned());
                rep.mode_updated.push(rel.to_owned());
                log_event(dest, "mode", rel);
                return Ok(());
            }
            // The local mode was changed too: the same value is adopted, a different one stays
            // pending and is pushed by the next sync_up.
            if observed_exec(&md, e.exec) == remote_exec {
                next.exec = remote_exec;
            }
            index.entries.insert(rel.to_owned(), next);
            rep.unchanged += 1;
        }
        (Ok(Local::NotFile), _) | (Err(_), _) => {
            rep.skipped.push(Skipped::io(rel, "cannot apply the store's execute attribute: not a regular file here"));
        }
        // Edited or deleted locally: leave it; the local change is pushed (or conflicts) later.
        _ => {
            index.entries.insert(rel.to_owned(), next);
            rep.unchanged += 1;
        }
    }
    Ok(())
}

/// The store now holds a link where it held a file with the same bytes, or the other way round.
/// An untouched local one is replaced from its own bytes, which are the store's.
fn retype(ctx: &Ctx<'_>, index: &mut Index, rel: &str, was: &Entry, mut next: Entry, remote: ObjectAttrs, rep: &mut DownReport) -> Result<()> {
    let dest = ctx.dest;
    if remote.symlink && !ctx.links {
        rep.skipped.push(Skipped::new(rel, SkipWhy::Symlink));
        return Ok(());
    }
    let Ok(path) = crate::share::join_under(dest, rel) else {
        rep.skipped.push(Skipped::io(rel, UNDER_A_LINK));
        return Ok(());
    };
    let seen = Seen::of(&path);
    if !matches!(local_state(dest, rel, Some(was), ctx.max, ctx.links), Ok(Local::Unchanged)) {
        // Edited or deleted locally: that change is pushed (or conflicts) later.
        index.entries.insert(rel.to_owned(), next);
        rep.unchanged += 1;
        return Ok(());
    }
    let target = if remote.symlink { std::fs::read(&path)? } else { links::target_of(&path)? };
    if !seen::unchanged(&path, seen) {
        rep.skipped.push(Skipped::new(rel, SkipWhy::Changed));
        return Ok(());
    }
    if remote.symlink {
        links::place_link(&path, &target)?;
    } else {
        write_atomic(&path, &target)?;
        if remote.executable {
            crate::fsmode::make_executable(&path)?;
        }
    }
    let md = std::fs::symlink_metadata(&path)?;
    next.size = md.len();
    next.mtime_ns = mtime_ns(&md);
    next.link = remote.symlink;
    next.exec = remote.executable && !remote.symlink;
    index.entries.insert(rel.to_owned(), next);
    rep.updated.push(rel.to_owned());
    log_event(dest, "retype", rel);
    Ok(())
}

/// Whether anything at all (file, directory, link) is at `rel` in the working tree.
fn present(dest: &Path, rel: &str) -> bool {
    std::fs::symlink_metadata(dest.join(rel)).is_ok()
}
