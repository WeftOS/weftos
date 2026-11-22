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

/// The number of independent common-cause groups among `sensors`: sensors that share a
/// `(kind, group)` tag are one group (transitively), and all untagged sensors together are one
/// group (fail-safe, the same rule as the tracker).
fn group_count(sensors: impl Iterator<Item = usize>, metas: &[SensorMeta]) -> usize {
    let members: Vec<usize> = sensors.collect();
    let mut component: Vec<usize> = (0..members.len()).collect();
    for a in 0..members.len() {
        for b in (a + 1)..members.len() {
            let (ma, mb) = (&metas[members[a]], &metas[members[b]]);
            let linked =
                (ma.tags.is_untagged() && mb.tags.is_untagged()) || share_cause(&ma.tags, &mb.tags);
            if linked {
                let (keep, drop) = (component[a], component[b]);
                for c in &mut component {
                    if *c == drop {
                        *c = keep;
                    }
                }
            }
        }
    }
    (0..members.len()).filter(|&i| component[i] == i).count()
}

/// The rigs that may vote, and how well they agree.
///
/// Returns a subset of `rigs` (at least two) whose members all agree pairwise (reduced
/// chi2 of the difference at most `edge`), with the worst pairwise value inside it. One
/// disagreeing rig therefore cannot block the others. Candidate subsets are grown greedily from
/// each rig in order. The subset spanning the most independent common-cause groups wins (three
/// links on one clock are one cause and cannot outvote two independent sources), then the most
/// sensors, then the lowest worst agreement, then the earliest seed, so the result is deterministic. When no agreeing pair exists, returns all of `rigs` with the
/// largest pairwise value over all of them (above `edge`), or 0.0 when there are fewer than two.
pub(super) fn agreeing_rigs(
    rigs: &[usize],
    metas: &[SensorMeta],
    views: &[Option<QView>],
    edge: f64,
) -> (Vec<usize>, f64) {
    let n = rigs.len();
    let pair = |a: usize, b: usize| match (&views[rigs[a]], &views[rigs[b]]) {
        (Some(va), Some(vb)) => pair_reduced_chi2(va, vb),
        _ => f64::INFINITY,
    };
    let worst_of = |members: &[usize]| {
        let mut worst = 0.0_f64;
        for (x, &a) in members.iter().enumerate() {
            for &b in &members[x + 1..] {
                worst = worst.max(pair(a, b));
            }
        }
        worst
    };
    let mut best: Option<(Vec<usize>, usize, f64)> = None;
    for seed in 0..n {
        let mut members = vec![seed];
        for cand in (0..n).filter(|&c| c != seed) {
            if members.iter().all(|&m| pair(m, cand) <= edge) {
                members.push(cand);
            }
        }
        members.sort_unstable();
        let worst = worst_of(&members);
        let groups = group_count(members.iter().map(|&m| rigs[m]), metas);
        let better = best.as_ref().is_none_or(|(b, g, w)| {
            (groups, members.len(), std::cmp::Reverse(worst)).partial_cmp(&(
                *g,
                b.len(),
                std::cmp::Reverse(*w),
            )) == Some(std::cmp::Ordering::Greater)
        });
        if better {
            best = Some((members, groups, worst));
        }
    }
    match best {
        Some((members, _, worst)) if members.len() >= 2 => {
            (members.iter().map(|&m| rigs[m]).collect(), worst)
        }
        _ => {
            let all: Vec<usize> = (0..n).collect();
            (rigs.to_vec(), worst_of(&all))
        }
    }
}
