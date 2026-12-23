//! Cluster-wide [`GovernanceRule`] distribution (WEFT-146, ADR-092).
//!
//! Each node keeps, per rule id, the **set of records** it has seen. Peers
//! exchange [`RuleGossipEnvelope`] messages (JSON over any transport) and
//! merging is set union.
//!
//! # Tighten-only (finding F2)
//!
//! Every held record applies, next to the others, until it is superseded.
//! Adding a rule can never make [`GovernanceEngine`] less strict, so an
//! unsigned record can only tighten. It never replaces, edits or outranks what
//! a node holds, whatever version it claims and whichever field it changes.
//!
//! Loosening means superseding: a record may name others that stop applying,
//! and that [`LooseningClaim`] counts only when signed by a key in the
//! receiver's [`LooseningAuthority`]. A claim that does not verify is refused
//! with its record. The claim names records by content hash, so replaying an
//! old one cannot remove a tightening made since.
//!
//! Set union is commutative, associative and idempotent, so nodes with the
//! same authority converge in every delivery order. The proofs are in
//! `formal/WeftGov/Merge.lean`; what they leave out is in `formal/SPEC-GAPS.md`.
//!
//! [`GovernanceEngine`]: crate::governance::GovernanceEngine

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tracing::warn;

use crate::governance::{GovernanceDecision, GovernanceRule};

mod authority;
mod record;

#[cfg(any(feature = "exochain", feature = "mesh"))]
pub use authority::InvalidAuthorityKey;
pub use authority::LooseningAuthority;
pub use record::{LOOSENING_DOMAIN, LooseningClaim, RecordId, VersionedRule};

/// Gossip payload carrying a full or partial rule set.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuleGossipEnvelope {
    /// Sender node id. Unauthenticated.
    pub from_node: String,
    /// Rules being advertised / pushed.
    pub rules: Vec<VersionedRule>,
    /// Sender's [`RuleDistribution::set_version`], for a cheap "do I need a
    /// full sync?" check. A hint from the sender, never trusted by a merge.
    pub set_version: u64,
}

/// Outcome of a cross-node escalation attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EscalationOutcome {
    /// The local deny stands.
    LocalStand,
    /// Forward the decision request to `peer` which holds a newer rule.
    ///
    /// Not produced today, see [`RuleDistribution::escalate`].
    Forward {
        /// Peer node id.
        peer: String,
        /// Rule id that motivated the forward.
        rule_id: String,
        /// Peer's rule version.
        peer_version: u64,
    },
}

/// Audit trail entry for an escalation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EscalationRecord {
    /// Local node.
    pub local_node: String,
    /// Action that was denied.
    pub action: String,
    /// Agent that requested it.
    pub agent_id: String,
    /// Outcome summary.
    pub outcome: String,
    /// Unix seconds.
    pub at_unix: u64,
}

/// Every record seen for one rule id. Records are only ever added.
#[derive(Debug, Default)]
struct RuleRecords(BTreeMap<RecordId, VersionedRule>);

impl RuleRecords {
    fn superseded(&self) -> BTreeSet<RecordId> {
        self.0
            .values()
            .filter_map(|r| r.loosening.as_ref())
            .flat_map(|claim| claim.supersedes.iter().copied())
            .collect()
    }

    fn live(&self) -> impl Iterator<Item = (RecordId, &VersionedRule)> {
        let superseded = self.superseded();
        self.0
            .iter()
            .map(|(id, record)| (*id, record))
            .filter(move |(id, _)| !superseded.contains(id))
    }
}

/// In-memory cluster rule store with merge + escalation.
#[derive(Debug, Default)]
pub struct RuleDistribution {
    local_node: String,
    authority: LooseningAuthority,
    rules: BTreeMap<String, RuleRecords>,
    escalations: Vec<EscalationRecord>,
}

impl RuleDistribution {
    /// Create an empty store for `local_node` that accepts no loosening.
    pub fn new(local_node: impl Into<String>) -> Self {
        Self::with_authority(local_node, LooseningAuthority::default())
    }

    /// Create an empty store that accepts loosening signed by `authority`.
    pub fn with_authority(local_node: impl Into<String>, authority: LooseningAuthority) -> Self {
        Self {
            local_node: local_node.into(),
            authority,
            rules: BTreeMap::new(),
            escalations: Vec::new(),
        }
    }

    /// Add a locally authored record of a rule.
    ///
    /// Like any unsigned record it applies next to the ones already held. To
    /// loosen a rule, [merge](Self::merge) a record signed with
    /// `VersionedRule::superseding`.
    pub fn upsert_local(&mut self, rule: GovernanceRule, now_unix: u64) {
        let records = self.rules.entry(rule.id.clone()).or_default();
        let superseded = records.superseded();
        let mut record = VersionedRule::new(rule, self.local_node.clone(), now_unix);
        // Counted here, not read from peers' version numbers, which can be
        // u64::MAX. Skip a content id that is taken: reusing a superseded one
        // would silently drop this edit.
        record.version = records.0.len() as u64 + 1;
        let mut id = record.record_id();
        while records.0.contains_key(&id) || superseded.contains(&id) {
            record.version = record.version.wrapping_add(1);
            id = record.record_id();
        }
        records.0.insert(id, record);
    }

    /// The rules in force and active (for engine injection).
    ///
    /// One rule id can yield several bodies; they must all be loaded. Identical
    /// bodies are listed once.
    pub fn active_rules(&self) -> Vec<GovernanceRule> {
        let mut seen = BTreeSet::new();
        self.rules
            .values()
            .flat_map(RuleRecords::live)
            .map(|(_, record)| &record.rule)
            .filter(|rule| rule.active)
            .filter(|rule| {
                let mut body = Vec::new();
                record::encode_rule(&mut body, rule);
                seen.insert(body)
            })
            .cloned()
            .collect()
    }

    /// Records of `rule_id` in force: what a loosening has to supersede.
    pub fn live_records(&self, rule_id: &str) -> impl Iterator<Item = (RecordId, &VersionedRule)> {
        self.rules
            .get(rule_id)
            .into_iter()
            .flat_map(RuleRecords::live)
    }

    /// Fingerprint of the held record set. Equal sets give equal values.
    pub fn set_version(&self) -> u64 {
        let mut hash = Sha256::new();
        for id in self.rules.values().flat_map(|records| records.0.keys()) {
            hash.update(id.to_string());
        }
        let digest: [u8; 32] = hash.finalize().into();
        digest[..8]
            .iter()
            .fold(0, |acc, byte| (acc << 8) | u64::from(*byte))
    }

    /// Build a gossip envelope of the full local set, superseded records and
    /// their signed replacements included, so peers can verify for themselves.
    pub fn gossip_full(&self) -> RuleGossipEnvelope {
        RuleGossipEnvelope {
            from_node: self.local_node.clone(),
            rules: self
                .rules
                .values()
                .flat_map(|records| records.0.values().cloned())
                .collect(),
            set_version: self.set_version(),
        }
    }

    /// Merge a remote gossip envelope: add every record that is new.
    ///
    /// A record whose [`LooseningClaim`] is not signed by this store's
    /// authority is refused whole. Returns the number of records added.
    pub fn merge(&mut self, envelope: &RuleGossipEnvelope) -> usize {
        let mut added = 0usize;
        for remote in &envelope.rules {
            if let Some(claim) = &remote.loosening
                && !self.authority.authorises(remote, claim)
            {
                warn!(
                    rule_id = %remote.rule.id,
                    from_node = %envelope.from_node,
                    "refused a rule record: its loosening claim is not signed by an authorised key"
                );
                continue;
            }
            let records = self.rules.entry(remote.rule.id.clone()).or_default();
            match records.0.entry(remote.record_id()) {
                Entry::Vacant(slot) => {
                    slot.insert(remote.clone());
                    added += 1;
                }
                // Same content under two valid signatures: keep the greater
                // one, or stores would differ by which arrived first.
                Entry::Occupied(mut slot) => {
                    if remote.loosening > slot.get().loosening {
                        slot.insert(remote.clone());
                    }
                }
            }
        }
        added
    }

    /// Record a local Deny in the audit trail. The deny always stands.
    ///
    /// Forwarding to a peer that claims a newer rule would let an unsigned,
    /// looser or refused rule turn this node's Deny into the peer's Permit.
    /// Every record this node accepts already applies here, so no peer can hold
    /// a rule that should override it. Whether to keep cross-node forwarding at
    /// all is an open owner decision (F3 in
    /// `docs/governance/r9-g3-rule-order-review.md`).
    pub fn escalate(
        &mut self,
        agent_id: &str,
        action: &str,
        local_decision: &GovernanceDecision,
        now_unix: u64,
    ) -> EscalationOutcome {
        let outcome = EscalationOutcome::LocalStand;
        if matches!(local_decision, GovernanceDecision::Deny(_)) {
            self.escalations.push(EscalationRecord {
                local_node: self.local_node.clone(),
                action: action.into(),
                agent_id: agent_id.into(),
                outcome: format!("{outcome:?}"),
                at_unix: now_unix,
            });
        }
        outcome
    }

    /// Escalation audit trail.
    pub fn escalation_log(&self) -> &[EscalationRecord] {
        &self.escalations
    }

    /// Number of rule ids currently held.
    pub fn len(&self) -> usize {
        self.rules.len()
    }

    /// True when no rules are held.
    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }
}

#[cfg(all(test, any(feature = "exochain", feature = "mesh")))]
#[path = "rule_distribution_tests.rs"]
mod tests;
