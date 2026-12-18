//! ADR-128 T3 bars for `ComposedMemory`:
//!
//! 1. `view_name()` is bit-identical across three independent processes in
//!    three different temp directories, built from identical layer bytes;
//! 2. query, tombstone, shadowing and reopen behaviour matches a bottom-up
//!    reference overlay model over randomly generated stacks and tip histories.
//!
//! The process test re-runs this test binary as a child (the T6 test does the
//! same), selected by environment variables; without them the child entry
//! point is a no-op.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

use clawft_cow_memory::{
    CheckpointId, ComposedMemory, EmbedderSpec, LayerRole, SealedLayerSpec, VectorItem, VectorTags,
    seal_layer,
};
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};

const DIM: u16 = 6;
const EMB: &str = "determinism-emb";

/// Directions with distinct pairwise distances; identical indices give exact
/// ties, which is what exercises the (layer, id) tie-break.
fn palette(i: usize) -> Vec<f32> {
    const P: [[f32; 6]; 7] = [
        [1.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        [1.0, 1.0, 0.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 1.0, 0.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 1.0, 1.0, 0.0],
        [1.0, 0.0, 0.0, 0.0, 0.0, 1.0],
        [0.0, 0.0, 0.0, 1.0, 0.0, 0.0],
        [1.0, 1.0, 1.0, 1.0, 1.0, 1.0],
    ];
    P[i % P.len()].to_vec()
}

fn spec() -> EmbedderSpec {
    EmbedderSpec::new(EMB, DIM).expect("embedder spec")
}

fn hex(d: &[u8; 32]) -> String {
    d.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(s: &str) -> [u8; 32] {
    let mut out = [0u8; 32];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).expect("hex");
    }
    out
}

// ---------------------------------------------------------------------------
// 1. Cross-process determinism
// ---------------------------------------------------------------------------

/// Build the layer files once; returns `(file name, digest)` per layer, top
/// first.
fn build_layers(dir: &Path) -> Vec<(String, [u8; 32])> {
    let mut tags = VectorTags::new();
    tags.insert("src".into(), "worktree".into());
    tags.insert("kind".into(), "note".into());
    let upper: Vec<VectorItem> = (0..6u64)
        .map(|i| {
            VectorItem::new(palette(i as usize))
                .with_id(100 + i)
                .with_text(format!("upper fact {i}"))
                .with_tags(tags.clone())
        })
        .collect();
    let lower: Vec<VectorItem> = (0..9u64)
        .map(|i| {
            VectorItem::new(palette(i as usize + 3))
                .with_id(100 + 2 * i)
                .with_text(format!("lower fact {i}"))
        })
        .collect();
    let mut out = Vec::new();
    for (file, items, tombs) in [
        ("upper.rvf", upper, vec![1u64, 2, 3]),
        ("lower.rvf", lower, vec![200, 201]),
    ] {
        let digest = seal_layer(dir.join(file), &spec(), &items, &tombs).expect("seal");
        out.push((file.to_string(), digest));
    }
    out
}

/// What each process does with the layers: open a composition over them in
/// its own tip directory, commit a fixed tip history, return the view name.
fn name_in(dir: &Path, layers: &[(String, [u8; 32])], variant: bool) -> String {
    let specs: Vec<SealedLayerSpec> = layers
        .iter()
        .map(|(file, name)| SealedLayerSpec {
            name: *name,
            path: dir.join(file),
            role: LayerRole::Custom(file.clone()),
        })
        .collect();
    let mut view = ComposedMemory::open(dir.join("tip"), &specs, EMB, DIM).expect("open");
    let mut tags = VectorTags::new();
    tags.insert("b".into(), "2".into());
    tags.insert("a".into(), "1".into());
    view.ingest(&[
        VectorItem::new(palette(1))
            .with_id(7)
            .with_text("tip seven")
            .with_tags(tags),
        VectorItem::new(palette(4)).with_id(8),
    ])
    .expect("ingest");
    view.checkpoint("mid").expect("checkpoint");
    view.delete(&[8, 100]).expect("delete");
    if variant {
        view.ingest(&[VectorItem::new(palette(2)).with_id(9)])
            .expect("ingest variant");
    }
    view.promote_tip().expect("promote");
    view.view_name_hex()
}

const CHILD_DIR: &str = "CCM_DET_DIR";
const CHILD_OUT: &str = "CCM_DET_OUT";
const CHILD_LAYERS: &str = "CCM_DET_LAYERS";
const CHILD_VARIANT: &str = "CCM_DET_VARIANT";

/// Child entry point. Does nothing unless the parent set the environment.
#[test]
fn determinism_child() {
    let (Ok(dir), Ok(out), Ok(layers)) = (
        std::env::var(CHILD_DIR),
        std::env::var(CHILD_OUT),
        std::env::var(CHILD_LAYERS),
    ) else {
        return;
    };
    let layers: Vec<(String, [u8; 32])> = layers
        .split(',')
        .map(|kv| {
            let (file, h) = kv.split_once('=').expect("file=hex");
            (file.to_string(), unhex(h))
        })
        .collect();
    let name = name_in(
        Path::new(&dir),
        &layers,
        std::env::var(CHILD_VARIANT).is_ok(),
    );
    std::fs::write(out, name).expect("write result");
}

fn run_child(dir: &Path, layers: &[(String, [u8; 32])], variant: bool) -> String {
    let out = dir.join("result.txt");
    let arg: Vec<String> = layers
        .iter()
        .map(|(f, h)| format!("{f}={}", hex(h)))
        .collect();
    let mut cmd = Command::new(std::env::current_exe().expect("exe"));
    cmd.args(["--exact", "determinism_child", "--test-threads=1"])
        .env(CHILD_DIR, dir)
        .env(CHILD_OUT, &out)
        .env(CHILD_LAYERS, arg.join(","));
    if variant {
        cmd.env(CHILD_VARIANT, "1");
    }
    let status = cmd.status().expect("spawn child");
    assert!(status.success(), "child failed in {}", dir.display());
    std::fs::read_to_string(&out).expect("child result")
}

#[test]
fn view_name_is_bit_identical_across_three_processes_and_directories() {
    let build = tempfile::tempdir().expect("tempdir");
    let layers = build_layers(build.path());

    // Copy the exact bytes into three independent directories.
    let dirs: Vec<tempfile::TempDir> = (0..3)
        .map(|_| {
            let d = tempfile::tempdir().expect("tempdir");
            for (file, _) in &layers {
                std::fs::copy(build.path().join(file), d.path().join(file)).expect("copy");
            }
            d
        })
        .collect();

    let names: Vec<String> = dirs
        .iter()
        .map(|d| run_child(d.path(), &layers, false))
        .collect();
    assert_eq!(names[0].len(), 64, "a 32-byte digest in hex");
    assert_eq!(names[0], names[1], "process 1 vs 2");
    assert_eq!(names[1], names[2], "process 2 vs 3");

    // The parent, in a fourth directory, agrees with its children.
    let here = tempfile::tempdir().expect("tempdir");
    for (file, _) in &layers {
        std::fs::copy(build.path().join(file), here.path().join(file)).expect("copy");
    }
    assert_eq!(name_in(here.path(), &layers, false), names[0]);

    // Negative control: different committed tip content gives a different
    // name, so the agreement above is not a constant.
    let other = tempfile::tempdir().expect("tempdir");
    for (file, _) in &layers {
        std::fs::copy(build.path().join(file), other.path().join(file)).expect("copy");
    }
    let changed = run_child(other.path(), &layers, true);
    assert_ne!(changed, names[0], "the tip content is part of the name");
}

// ---------------------------------------------------------------------------
// 2. Property tests against a bottom-up reference overlay
// ---------------------------------------------------------------------------

/// Ids are drawn from `1..=id_space`. A small space forces collisions between
/// layers; a large one makes layers bigger than the first query width, which
/// is what forces `ComposedMemory::query` to widen.
const SMALL_ID_SPACE: u64 = 12;
const LARGE_ID_SPACE: u64 = 300;

/// id -> palette index, or `None` for a tombstone.
type Overlay = BTreeMap<u64, Option<usize>>;

struct SealedModel {
    items: BTreeMap<u64, usize>,
    tombstones: BTreeSet<u64>,
}

#[derive(Debug)]
enum Op {
    Ingest(Vec<(u64, usize)>),
    Delete(Vec<u64>),
    Checkpoint,
    Promote,
    RollbackBase,
    RollbackTo(usize),
    Reopen,
}

fn gen_sealed(rng: &mut StdRng, id_space: u64) -> SealedModel {
    let mut items = BTreeMap::new();
    let mut tombstones = BTreeSet::new();
    for id in 1..=id_space {
        let roll: f64 = rng.gen_range(0.0..1.0);
        if roll < 0.35 {
            items.insert(id, rng.gen_range(0..7));
        } else if roll < 0.5 {
            tombstones.insert(id);
        }
    }
    SealedModel { items, tombstones }
}

fn gen_ops(rng: &mut StdRng, id_space: u64) -> Vec<Op> {
    (0..rng.gen_range(0..12))
        .map(|_| match rng.gen_range(0..10) {
            0..=3 => Op::Ingest(
                (0..rng.gen_range(1..(id_space / 3).max(4)))
                    .map(|_| (rng.gen_range(1..=id_space), rng.gen_range(0..7)))
                    .collect(),
            ),
            4..=5 => Op::Delete(
                (0..rng.gen_range(1..(id_space / 3).max(4)))
                    .map(|_| rng.gen_range(1..=id_space))
                    .collect(),
            ),
            6 => Op::Checkpoint,
            7 => Op::Promote,
            8 => {
                if rng.gen_bool(0.5) {
                    Op::RollbackBase
                } else {
                    Op::RollbackTo(rng.gen_range(0..3))
                }
            }
            _ => Op::Reopen,
        })
        .collect()
}

/// The reference: apply sealed layers bottom up, then the tip overlay. Value is
/// `(owning layer index, palette index)`, layer 0 being the tip.
fn reference_view(
    sealed_top_first: &[SealedModel],
    tip: &Overlay,
) -> BTreeMap<u64, (usize, usize)> {
    let mut view: BTreeMap<u64, (usize, usize)> = BTreeMap::new();
    for (i, layer) in sealed_top_first.iter().enumerate().rev() {
        for id in &layer.tombstones {
            view.remove(id);
        }
        for (id, p) in &layer.items {
            view.insert(*id, (i + 1, *p));
        }
    }
    for (id, entry) in tip {
        match entry {
            Some(p) => {
                view.insert(*id, (0, *p));
            }
            None => {
                view.remove(id);
            }
        }
    }
    view
}

fn unit(v: &[f32]) -> Vec<f64> {
    let n: f64 = v.iter().map(|x| f64::from(*x).powi(2)).sum::<f64>().sqrt();
    v.iter().map(|x| f64::from(*x) / n).collect()
}

fn sq_dist(a: &[f32], b: &[f32]) -> f64 {
    unit(a)
        .iter()
        .zip(unit(b))
        .map(|(x, y)| (x - y).powi(2))
        .sum()
}

fn check(
    case: u64,
    step: &str,
    view: &ComposedMemory,
    reference: &BTreeMap<u64, (usize, usize)>,
    query: &[f32],
    k: usize,
) {
    let ctx = format!("case {case} after {step}, k={k}");
    let hits = view.query(query, k).expect("query");
    assert_eq!(hits.len(), k.min(reference.len()), "{ctx}: result count");
    let mut seen = BTreeSet::new();
    for h in &hits {
        assert!(seen.insert(h.id), "{ctx}: id {} returned twice", h.id);
        let (layer, p) = reference
            .get(&h.id)
            .unwrap_or_else(|| panic!("{ctx}: id {} is not visible in the reference", h.id));
        assert_eq!(h.layer, *layer, "{ctx}: owner of id {}", h.id);
        let want = sq_dist(query, &palette(*p));
        assert!(
            (f64::from(h.distance) - want).abs() < 1e-4,
            "{ctx}: distance of id {}: got {}, want {want}",
            h.id,
            h.distance
        );
    }
    for pair in hits.windows(2) {
        let (a, b) = (&pair[0], &pair[1]);
        let order = a
            .distance
            .total_cmp(&b.distance)
            .then(a.layer.cmp(&b.layer))
            .then(a.id.cmp(&b.id));
        assert!(
            order.is_le(),
            "{ctx}: not ordered by (distance, layer, id): {a:?} then {b:?}"
        );
    }
    // Nothing visible and clearly nearer than the last returned hit is missing.
    if hits.len() == k
        && let Some(last) = hits.last()
    {
        for (id, (_, p)) in reference {
            if !seen.contains(id) {
                assert!(
                    sq_dist(query, &palette(*p)) >= f64::from(last.distance) - 1e-4,
                    "{ctx}: visible id {id} is nearer than the k-th hit but missing"
                );
            }
        }
    }
}

fn queries(rng: &mut StdRng) -> Vec<Vec<f32>> {
    let mut qs: Vec<Vec<f32>> = (0..3).map(|_| palette(rng.gen_range(0..7))).collect();
    qs.push((0..6).map(|_| rng.gen_range(-1.0f32..1.0)).collect());
    qs
}

fn run_case(case: u64, id_space: u64) {
    let mut rng = StdRng::seed_from_u64(0xC0FFEE ^ case);
    let dir = tempfile::tempdir().expect("tempdir");

    let sealed: Vec<SealedModel> = (0..rng.gen_range(0..5))
        .map(|_| gen_sealed(&mut rng, id_space))
        .collect();
    let specs: Vec<SealedLayerSpec> = sealed
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let items: Vec<VectorItem> = m
                .items
                .iter()
                .map(|(id, p)| VectorItem::new(palette(*p)).with_id(*id))
                .collect();
            let tombs: Vec<u64> = m.tombstones.iter().copied().collect();
            let path: PathBuf = dir.path().join(format!("layer{i}.rvf"));
            let name = seal_layer(&path, &spec(), &items, &tombs).expect("seal");
            SealedLayerSpec {
                name,
                path,
                role: LayerRole::Custom(format!("l{i}")),
            }
        })
        .collect();

    for (i, m) in sealed.iter().enumerate() {
        eprintln!(
            "case {case} sealed {i}: items {:?} tombstones {:?}",
            m.items, m.tombstones
        );
    }
    let tip_dir = dir.path().join("tip");
    let mut view = ComposedMemory::open(&tip_dir, &specs, EMB, DIM).expect("open");

    // Tip model: the working overlay, the overlay committed by the last
    // promote, and one overlay per live checkpoint (oldest first).
    let mut cur = Overlay::new();
    let mut committed = Overlay::new();
    let mut checkpoints: Vec<(CheckpointId, Overlay)> = Vec::new();

    check(
        case,
        "open",
        &view,
        &reference_view(&sealed, &cur),
        &palette(0),
        5,
    );

    for (n, op) in gen_ops(&mut rng, id_space).into_iter().enumerate() {
        let step = format!("op {n}");
        eprintln!("case {case} {step}: {op:?}");
        match op {
            Op::Ingest(items) => {
                let batch: Vec<VectorItem> = items
                    .iter()
                    .map(|(id, p)| VectorItem::new(palette(*p)).with_id(*id))
                    .collect();
                // A repeated id in one batch: the later entry wins in both.
                view.ingest(&batch).expect("ingest");
                for (id, p) in items {
                    cur.insert(id, Some(p));
                }
            }
            Op::Delete(ids) => {
                view.delete(&ids).expect("delete");
                for id in ids {
                    cur.insert(id, None);
                }
            }
            Op::Checkpoint => {
                let id = view.checkpoint(format!("c{n}")).expect("checkpoint");
                checkpoints.push((id, cur.clone()));
            }
            Op::Promote => {
                view.promote_tip().expect("promote");
                committed = cur.clone();
                checkpoints.clear();
            }
            Op::RollbackBase => {
                view.rollback(None).expect("rollback to base");
                cur = committed.clone();
                checkpoints.clear();
            }
            Op::RollbackTo(i) => {
                if checkpoints.is_empty() {
                    continue;
                }
                let i = i % checkpoints.len();
                view.rollback(Some(checkpoints[i].0)).expect("rollback");
                cur = checkpoints[i].1.clone();
                checkpoints.truncate(i + 1);
            }
            Op::Reopen => {
                let before = view.view_name();
                drop(view);
                view = ComposedMemory::open(&tip_dir, &specs, EMB, DIM).expect("reopen");
                assert_eq!(view.view_name(), before, "case {case}: name across reopen");
                // Uncommitted working edits are not durable; checkpoints are.
                cur = checkpoints
                    .last()
                    .map_or_else(|| committed.clone(), |(_, o)| o.clone());
                // Checkpoint ids are reissued on reopen; read them back
                // (lineage is newest first, working excluded).
                let ids: Vec<CheckpointId> = view
                    .tip()
                    .lineage()
                    .iter()
                    .filter(|e| e.role == clawft_cow_memory::NodeRole::Checkpoint)
                    .map(|e| e.id)
                    .collect();
                assert_eq!(
                    ids.len(),
                    checkpoints.len(),
                    "case {case}: checkpoint count"
                );
                for ((slot, _), id) in checkpoints.iter_mut().zip(ids.iter().rev()) {
                    *slot = *id;
                }
            }
        }
        let reference = reference_view(&sealed, &cur);
        for q in queries(&mut rng) {
            for k in [1, 5, 20, 60, 400] {
                check(case, &step, &view, &reference, &q, k);
            }
        }
    }
}

fn run_cases(default_cases: u64, id_space: u64, seed_offset: u64) {
    let case_offset = seed_offset;
    if let Some(only) = std::env::var("CCM_PROP_ONLY")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
    {
        run_case(only, id_space);
        return;
    }
    let cases: u64 = std::env::var("CCM_PROP_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default_cases);
    for case in 0..cases {
        run_case(case_offset + case, id_space);
    }
}

#[test]
fn composed_view_matches_the_bottom_up_reference_model() {
    run_cases(40, SMALL_ID_SPACE, 0);
}

/// Layers hold more vectors than the first query width, so hits hidden by the
/// layers above must be made up for by widening.
#[test]
fn composed_view_matches_the_reference_when_layers_outgrow_the_first_query_width() {
    run_cases(12, LARGE_ID_SPACE, 1_000_000);
}
