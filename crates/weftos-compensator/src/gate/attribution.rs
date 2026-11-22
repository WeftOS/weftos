//! The attribution rule: which other sensors may act as rigs for a target.

use weftos_sensor_health::{EvidenceLevel, ItemTags, RigStatus};

use super::estimate::{QView, pair_reduced_chi2};
use crate::model::SensorDef;

/// Static facts about one sensor, resolved once in `Gate::new`.
#[derive(Debug, Clone)]
pub(super) struct SensorMeta {
    pub def: SensorDef,
    pub id: weftos_sensor_health::SensorId,
    pub tags: ItemTags,
    pub level: EvidenceLevel,
    pub is_csi: bool,
}

/// True when the two tag sets share any `(kind, group)` pair.
fn share_cause(a: &ItemTags, b: &ItemTags) -> bool {
    a.groups().iter().any(|g| b.groups().contains(g))
}

/// The independent rigs for `target`, one representative per group of rigs that share a tag.
///
/// A candidate must be in the target's zone and of its quantity, have a usable reading this tick
/// (`views[j]` is `Some`), be `Known`, non-synthetic and verified (non-empty trusted tags), have an
/// evidence level at least the target's, and share no common-cause pair with the target. Candidates
/// that share a pair with each other merge (transitively) into one rig whose representative is the
/// member with the smallest noise variance, lowest index on a tie.
pub(super) fn independent_rigs(
    target: usize,
    metas: &[SensorMeta],
    views: &[Option<QView>],
    status: &[RigStatus],
) -> Vec<usize> {
    let t = &metas[target];
    let candidates: Vec<usize> = (0..metas.len())
        .filter(|&j| {
            let m = &metas[j];
            j != target
                && m.def.zone == t.def.zone
                && m.def.quantity == t.def.quantity
                && views[j].is_some()
                && status[j] == RigStatus::Known
                && !m.def.synthetic
                && !m.tags.is_untagged()
                && m.level >= t.level
                && !share_cause(&m.tags, &t.tags)
        })
        .collect();
    let mut component: Vec<usize> = (0..candidates.len()).collect();
    for a in 0..candidates.len() {
        for b in (a + 1)..candidates.len() {
            if share_cause(&metas[candidates[a]].tags, &metas[candidates[b]].tags) {
                let (keep, drop) = (component[a], component[b]);
                for c in &mut component {
                    if *c == drop {
                        *c = keep;
                    }
                }
            }
        }
    }
    let mut reps: Vec<usize> = Vec::new();
    for id in 0..candidates.len() {
        if component[id] != id {
            continue;
        }
        let best = (0..candidates.len())
            .filter(|&a| component[a] == id)
            .map(|a| candidates[a])
            .min_by(|&x, &y| var_of(views, x).total_cmp(&var_of(views, y)));
        reps.extend(best);
    }
    reps
}

fn var_of(views: &[Option<QView>], j: usize) -> f64 {
    views[j].as_ref().map_or(f64::INFINITY, QView::total_var)
}

/// The largest pairwise reduced chi2 of the difference between rigs; 0.0 for fewer than two.
pub(super) fn max_pair_agreement(rigs: &[usize], views: &[Option<QView>]) -> f64 {
    let mut worst = 0.0_f64;
    for (n, &a) in rigs.iter().enumerate() {
        for &b in &rigs[n + 1..] {
            if let (Some(va), Some(vb)) = (&views[a], &views[b]) {
                worst = worst.max(pair_reduced_chi2(va, vb));
            }
        }
    }
    worst
}
