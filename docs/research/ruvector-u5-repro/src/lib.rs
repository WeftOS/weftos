//! Minimal reproductions of three upstream `rvf-runtime` gaps (U5a, U5b, U5c).
//!
//! Each `observe_*` function drives only public `rvf-runtime` API and returns
//! what it saw, without asserting. `tests/repro.rs` asserts the defect is
//! present today; when upstream fixes one, that test fails and becomes the
//! gate for retiring the matching WeftOS workaround
//! (`docs/plans/rvf-workaround-retirement-matrix.md`).

use std::fmt::Debug;
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use ed25519_dalek::SigningKey;
use rvf_runtime::options::DistanceMetric;
use rvf_runtime::{
    Freshness, MetadataEntry, MetadataValue, QueryOptions, RvfOptions, RvfStore, VectorMetadata,
};
use rvf_types::SecurityPolicy;

/// Vector dimension used by every case.
pub const DIM: u16 = 8;

/// Result alias: failures carry the `Debug` form of the upstream error.
pub type Res<T> = Result<T, String>;

fn ctx<E: Debug>(what: &'static str) -> impl FnOnce(E) -> String {
    move |e| format!("{what}: {e:?}")
}

/// Deterministic, well-separated vector for `id` (splitmix64 per component).
fn vector_for(id: u64) -> Vec<f32> {
    (0..u64::from(DIM))
        .map(|j| {
            let mut z = id
                .wrapping_mul(0x9E37_79B9_7F4A_7C15)
                .wrapping_add(j.wrapping_mul(0xBF58_476D_1CE4_E5B9))
                .wrapping_add(0x1234_5678);
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^= z >> 31;
            (z >> 40) as f32 / (1u64 << 24) as f32
        })
        .collect()
}

fn base_options() -> RvfOptions {
    RvfOptions {
        dimension: DIM,
        metric: DistanceMetric::L2,
        ..RvfOptions::default()
    }
}

fn metadata_for(id: u64) -> VectorMetadata {
    VectorMetadata {
        vector_id: id,
        fields: vec![
            MetadataEntry {
                field_id: 1,
                value: MetadataValue::U64(id),
            },
            MetadataEntry {
                field_id: 2,
                value: MetadataValue::String(format!("path/to/entry-{id:08}")),
            },
            MetadataEntry {
                field_id: 3,
                value: MetadataValue::U64(id % 1000),
            },
        ],
        delete_record: false,
    }
}

/// Ingest `ids` (vector plus three metadata fields each) as one commit.
fn ingest_with_metadata(store: &mut RvfStore, ids: &[u64]) -> Res<()> {
    let vectors: Vec<Vec<f32>> = ids.iter().map(|&id| vector_for(id)).collect();
    let refs: Vec<&[f32]> = vectors.iter().map(Vec::as_slice).collect();
    let metadata: Vec<VectorMetadata> = ids.iter().map(|&id| metadata_for(id)).collect();
    store
        .ingest_batch_with_metadata(&refs, ids, &metadata)
        .map(drop)
        .map_err(ctx("ingest_batch_with_metadata"))
}

fn ingest_plain(store: &mut RvfStore, ids: &[u64]) -> Res<()> {
    let vectors: Vec<Vec<f32>> = ids.iter().map(|&id| vector_for(id)).collect();
    let refs: Vec<&[f32]> = vectors.iter().map(Vec::as_slice).collect();
    store
        .ingest_batch(&refs, ids, None)
        .map(drop)
        .map_err(ctx("ingest_batch"))
}

/// How many of `ids` come back as their own nearest neighbour from `store`.
fn self_recall(store: &RvfStore, ids: &[u64], options: &QueryOptions) -> Res<usize> {
    let mut hits = 0;
    for &id in ids {
        let found = store
            .query(&vector_for(id), 1, options)
            .map_err(ctx("query"))?;
        if found.first().is_some_and(|r| r.id == id) {
            hits += 1;
        }
    }
    Ok(hits)
}

fn exact_options() -> QueryOptions {
    QueryOptions {
        force_exact: true,
        ..QueryOptions::default()
    }
}

fn file_len(path: &Path) -> Res<u64> {
    fs::metadata(path)
        .map(|m| m.len())
        .map_err(ctx("file metadata"))
}

// ---------------------------------------------------------------------------
// (a) depth-2 branch() drops inherited records
// ---------------------------------------------------------------------------

/// What a `base -> child1 -> child2` COW chain looks like at each level.
#[derive(Debug)]
pub struct DepthReport {
    /// Ids ingested into the root store.
    pub base_ids: Vec<u64>,
    /// Ids ingested into the first branch.
    pub child1_ids: Vec<u64>,
    /// `member_count` of child1's membership filter (expected: base + child1).
    pub child1_filter_members: u64,
    /// `member_count` of child2's membership filter, right after `branch()`.
    pub child2_filter_members: u64,
    /// How many base ids child2's filter contains (expected: all of them).
    pub child2_filter_has_base: usize,
    /// How many child1-local ids child2's filter contains.
    pub child2_filter_has_child1: usize,
    /// Self-recall over all ids through child1 (default ANN-COW query).
    pub child1_recall: usize,
    /// Self-recall over all ids through child2 (default ANN-COW query).
    pub child2_recall: usize,
    /// Self-recall over all ids through child2 with `force_exact`.
    pub child2_recall_exact: usize,
    /// Reopening child2 read-only: its filter member count and self-recall,
    /// or the open error.
    pub child2_reopen: Res<(u64, usize)>,
}

/// Drive case (a) inside `dir`. Records carry metadata so reopen exercises
/// the metadata-versus-membership consistency check as well.
///
/// # Errors
///
/// Returns the first unexpected `rvf-runtime` failure while building the chain.
pub fn observe_depth2(dir: &Path) -> Res<DepthReport> {
    let base_ids: Vec<u64> = (1..=8).collect();
    let child1_ids: Vec<u64> = (101..=104).collect();
    let all: Vec<u64> = base_ids.iter().chain(&child1_ids).copied().collect();

    let base_path = dir.join("base.rvf");
    let child1_path = dir.join("child1.rvf");
    let child2_path = dir.join("child2.rvf");

    let mut base = RvfStore::create(&base_path, base_options()).map_err(ctx("create base"))?;
    ingest_with_metadata(&mut base, &base_ids)?;
    base.freeze().map_err(ctx("freeze base"))?;

    let mut child1 = base.branch(&child1_path).map_err(ctx("branch child1"))?;
    ingest_with_metadata(&mut child1, &child1_ids)?;
    child1.freeze().map_err(ctx("freeze child1"))?;
    let child1_filter = child1
        .membership_filter()
        .ok_or("child1 has no membership filter")?;
    let child1_filter_members = child1_filter.member_count();

    let child2 = child1.branch(&child2_path).map_err(ctx("branch child2"))?;
    let filter = child2
        .membership_filter()
        .ok_or("child2 has no membership filter")?;
    let child2_filter_members = filter.member_count();
    let child2_filter_has_base = base_ids.iter().filter(|&&id| filter.contains(id)).count();
    let child2_filter_has_child1 = child1_ids.iter().filter(|&&id| filter.contains(id)).count();

    let ann = QueryOptions::default();
    let child1_recall = self_recall(&child1, &all, &ann)?;
    let child2_recall = self_recall(&child2, &all, &ann)?;
    let child2_recall_exact = self_recall(&child2, &all, &exact_options())?;

    child2.close().map_err(ctx("close child2"))?;
    let child2_reopen = match RvfStore::open_readonly(&child2_path) {
        Ok(reopened) => {
            let members = reopened.membership_filter().map_or(0, |f| f.member_count());
            self_recall(&reopened, &all, &ann).map(|hits| (members, hits))
        }
        Err(e) => Err(format!("open_readonly child2: {e:?}")),
    };

    Ok(DepthReport {
        base_ids,
        child1_ids,
        child1_filter_members,
        child2_filter_members,
        child2_filter_has_base,
        child2_filter_has_child1,
        child1_recall,
        child2_recall,
        child2_recall_exact,
        child2_reopen,
    })
}

// ---------------------------------------------------------------------------
// (b) branched children of a signed parent are unsigned
// ---------------------------------------------------------------------------

/// Security observations for a signed parent and its branched child.
#[derive(Debug)]
pub struct SignedReport {
    /// Opening the signed parent under `Strict` with its signer trusted.
    pub parent_strict_open: Res<()>,
    /// Whether the parent file ends in a signed Level-0 root page.
    pub parent_has_signed_root_page: bool,
    /// Whether the branched child file ends in a signed Level-0 root page.
    pub child_has_signed_root_page: bool,
    /// Opening the branched child under `Strict` with the parent's signer
    /// trusted. A signed lineage should open; an unsigned child is refused.
    pub child_strict_open: Res<()>,
}

fn strict_options(trusted: [u8; 32]) -> RvfOptions {
    RvfOptions {
        trusted_signers: vec![trusted],
        freshness: Some(Freshness::Unchecked),
        security_policy: SecurityPolicy::Strict,
        ..base_options()
    }
}

/// Drive case (b) inside `dir`.
///
/// # Errors
///
/// Returns the first unexpected `rvf-runtime` failure while building the pair.
pub fn observe_signed_branch(dir: &Path) -> Res<SignedReport> {
    let seed = [7u8; 32];
    let trusted = SigningKey::from_bytes(&seed).verifying_key().to_bytes();
    let parent_path = dir.join("parent.rvf");
    let child_path = dir.join("child.rvf");

    let mut parent = RvfStore::create_signed(&parent_path, base_options(), &seed)
        .map_err(ctx("create_signed parent"))?;
    ingest_plain(&mut parent, &(1..=8).collect::<Vec<u64>>())?;
    parent.freeze().map_err(ctx("freeze parent"))?;

    let mut child = parent.branch(&child_path).map_err(ctx("branch child"))?;
    ingest_plain(&mut child, &[101, 102])?;
    child.close().map_err(ctx("close child"))?;
    parent.close().map_err(ctx("close parent"))?;

    let strict = strict_options(trusted);
    let parent_strict_open =
        RvfStore::open_with_policy(&parent_path, strict.clone(), SecurityPolicy::Strict)
            .map(drop)
            .map_err(|e| format!("{e:?}"));
    let child_strict_open = RvfStore::open_with_policy(&child_path, strict, SecurityPolicy::Strict)
        .map(drop)
        .map_err(|e| format!("{e:?}"));

    let parent_has_signed_root_page = RvfStore::open_readonly(&parent_path)
        .map_err(ctx("reopen parent"))?
        .has_signed_root_page();
    let child_has_signed_root_page = RvfStore::open_readonly(&child_path)
        .map_err(ctx("reopen child"))?
        .has_signed_root_page();

    Ok(SignedReport {
        parent_strict_open,
        parent_has_signed_root_page,
        child_has_signed_root_page,
        child_strict_open,
    })
}

// ---------------------------------------------------------------------------
// (c) first commit on a branched child copies the whole metadata map
// ---------------------------------------------------------------------------

/// Sizes and timings around the first commit on a branched child.
#[derive(Debug)]
pub struct MetadataCostReport {
    /// Records (with three metadata fields each) in the root store.
    pub records: u64,
    /// Root store file size once built and frozen.
    pub base_file_bytes: u64,
    /// Time for `branch()` itself.
    pub branch: Duration,
    /// Child file size straight after `branch()`.
    pub child_bytes_after_branch: u64,
    /// Time to commit the first 10-record batch on the child.
    pub child_first_commit: Duration,
    /// Child file growth caused by that first commit.
    pub child_first_commit_growth: u64,
    /// Time to commit a second 10-record batch on the child.
    pub child_second_commit: Duration,
    /// Child file growth caused by the second commit.
    pub child_second_commit_growth: u64,
    /// Control: time for a 10-record commit on a root store that already
    /// holds the same `records` records (not a branch).
    pub root_control_commit: Duration,
    /// Control: file growth caused by that commit.
    pub root_control_growth: u64,
}

const BUILD_BATCH: usize = 5_000;
const EDIT_BATCH: u64 = 10;

fn build_root(path: &Path, records: u64) -> Res<RvfStore> {
    let mut store = RvfStore::create(path, base_options()).map_err(ctx("create root"))?;
    let ids: Vec<u64> = (1..=records).collect();
    for chunk in ids.chunks(BUILD_BATCH) {
        ingest_with_metadata(&mut store, chunk)?;
    }
    Ok(store)
}

/// Time one 10-record commit and report the file growth it caused.
fn timed_commit(store: &mut RvfStore, path: &Path, first_id: u64) -> Res<(Duration, u64)> {
    let ids: Vec<u64> = (first_id..first_id + EDIT_BATCH).collect();
    let before = file_len(path)?;
    let started = Instant::now();
    ingest_with_metadata(store, &ids)?;
    let elapsed = started.elapsed();
    Ok((elapsed, file_len(path)?.saturating_sub(before)))
}

/// Drive case (c) inside `dir` with `records` records in the root store.
///
/// # Errors
///
/// Returns the first unexpected `rvf-runtime` failure.
pub fn observe_metadata_cost(dir: &Path, records: u64) -> Res<MetadataCostReport> {
    let base_path = dir.join("base.rvf");
    let child_path = dir.join("child.rvf");
    let control_path = dir.join("control.rvf");

    let mut base = build_root(&base_path, records)?;
    base.freeze().map_err(ctx("freeze base"))?;
    let base_file_bytes = file_len(&base_path)?;

    let started = Instant::now();
    let mut child = base.branch(&child_path).map_err(ctx("branch child"))?;
    let branch = started.elapsed();
    let child_bytes_after_branch = file_len(&child_path)?;

    let edit_base = records + 1_000_000;
    let (child_first_commit, child_first_commit_growth) =
        timed_commit(&mut child, &child_path, edit_base)?;
    let (child_second_commit, child_second_commit_growth) =
        timed_commit(&mut child, &child_path, edit_base + EDIT_BATCH)?;

    let mut control = build_root(&control_path, records)?;
    let (root_control_commit, root_control_growth) =
        timed_commit(&mut control, &control_path, edit_base)?;

    Ok(MetadataCostReport {
        records,
        base_file_bytes,
        branch,
        child_bytes_after_branch,
        child_first_commit,
        child_first_commit_growth,
        child_second_commit,
        child_second_commit_growth,
        root_control_commit,
        root_control_growth,
    })
}

// ---------------------------------------------------------------------------
// control: U2 (sparse 64-bit ids) through branch(), which shipped upstream
// ---------------------------------------------------------------------------

/// Observations for a depth-1 branch whose ids are far from dense.
#[derive(Debug)]
pub struct SparseReport {
    /// The ids used (digest-like, up to `u64::MAX - 42`).
    pub ids: Vec<u64>,
    /// `branch()` outcome (U2 shipped: this should be `Ok`).
    pub branch: Res<()>,
    /// How many ids the child's membership filter contains.
    pub child_filter_has: usize,
    /// Self-recall through the live child.
    pub child_recall: usize,
    /// Self-recall after closing and reopening the child read-only.
    pub reopen_recall: Res<usize>,
}

/// Drive the U2 control inside `dir`.
///
/// # Errors
///
/// Returns the first unexpected `rvf-runtime` failure before `branch()`.
pub fn observe_sparse_branch(dir: &Path) -> Res<SparseReport> {
    let ids: Vec<u64> = vec![1 << 40, (1 << 50) + 7, u64::MAX - 42];
    let base_path = dir.join("base.rvf");
    let child_path = dir.join("child.rvf");

    let mut base = RvfStore::create(&base_path, base_options()).map_err(ctx("create base"))?;
    ingest_plain(&mut base, &ids)?;
    base.freeze().map_err(ctx("freeze base"))?;

    let ann = QueryOptions::default();
    match base.branch(&child_path) {
        Err(e) => Ok(SparseReport {
            ids,
            branch: Err(format!("{e:?}")),
            child_filter_has: 0,
            child_recall: 0,
            reopen_recall: Err("not reached".to_owned()),
        }),
        Ok(child) => {
            let child_filter_has = child
                .membership_filter()
                .map_or(0, |f| ids.iter().filter(|&&id| f.contains(id)).count());
            let child_recall = self_recall(&child, &ids, &ann)?;
            child.close().map_err(ctx("close child"))?;
            let reopen_recall = match RvfStore::open_readonly(&child_path) {
                Ok(reopened) => self_recall(&reopened, &ids, &ann),
                Err(e) => Err(format!("open_readonly child: {e:?}")),
            };
            Ok(SparseReport {
                ids,
                branch: Ok(()),
                child_filter_has,
                child_recall,
                reopen_recall,
            })
        }
    }
}
