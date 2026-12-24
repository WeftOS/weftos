//! Cases of the chain replication differential test, drawn exactly as
//! `formal/tools/ChainDrtGen.lean` draws them. A change on either side needs the
//! same change on the other, and new vectors.

use chrono::DateTime;
use clawft_kernel::ChainEvent;
use clawft_kernel::chain_replica::ReplicaProof;
use serde_json::{Value, json};

use crate::chain_events::{genesis, next_event, payload_hash, peer, rehash, stranger};
use crate::drt_rules::SplitMix;

pub const CHAIN: u32 = 7;
const BASE_TIME: i64 = 1_700_000_000;
const PADS: [&str; 8] = [
    "", " ", "\t\n", "\u{a0}", "\u{3000}", "\u{85}", "\u{2028}", "\u{200b}",
];
const SOURCES: [&str; 4] = ["mesh", "kernel", "governance", "chain"];
const KINDS: [&str; 4] = ["peer.join", "boot", "gate.deny", "config.set"];
pub const RESERVED_SOURCES: [&str; 3] = ["user.projects", "project.anchor", "auth.token"];
pub const RESERVED_KINDS: [&str; 3] =
    ["governance.overlay.applied", "workload.journal", "pq.cutover"];
pub const LOCAL_ONLY_SOURCES: [&str; 2] = ["store.client", "spatial_bvh"];
pub const LOCAL_ONLY_KINDS: [&str; 2] = ["identity.key_rotation", "project.genesis"];
pub const LOCAL_ONLY_PAIRS: [(&str, &str); 3] = [
    ("tree", "tree.checkpoint"),
    ("tree", "checkpoint"),
    ("placement", "config.set"),
];
/// What defect 22 names: every folded source, kind and pair, then two near
/// misses. An empty side keeps the drawn one.
const FOLDED_NAMES: [(&str, &str); 9] = [
    ("store.client", ""),
    ("spatial_bvh", ""),
    ("", "identity.key_rotation"),
    ("", "project.genesis"),
    ("tree", "tree.checkpoint"),
    ("tree", "checkpoint"),
    ("placement", "config.set"),
    ("placement", "peer.join"),
    ("tree", "boot"),
];

/// One drawn delivery; the fields and defect numbers are documented on
/// `Delivery` in `ChainDrtGen.lean`.
#[derive(Debug, Clone, Copy)]
pub struct Delivery {
    defect: u64,
    proof: u64,
    source: u64,
    kind: u64,
    payload: u64,
    secs: u64,
    rule: u64,
    pad: u64,
    pick: u64,
}

impl Delivery {
    fn draw(g: &mut SplitMix) -> Self {
        Self {
            defect: g.draw(24),
            proof: g.draw(16),
            source: g.draw(4),
            kind: g.draw(4),
            payload: g.draw(6),
            secs: g.draw(100_000),
            rule: g.draw(3),
            pad: g.draw(8),
            pick: g.draw(60),
        }
    }

    pub fn encode(&self) -> String {
        [
            self.defect,
            self.proof,
            self.source,
            self.kind,
            self.payload,
            self.secs,
            self.rule,
            self.pad,
            self.pick,
        ]
        .map(|n| n.to_string())
        .join(".")
    }

    fn honest(&self, tip: &ChainEvent) -> ChainEvent {
        let payload = (self.payload != 0).then(|| match self.payload {
            5 => Value::Null,
            n => json!({ "n": n }),
        });
        let mut e = next_event(
            tip,
            SOURCES[self.source as usize],
            KINDS[self.kind as usize],
            payload,
        );
        e.chain_id = CHAIN;
        e.timestamp = DateTime::from_timestamp(BASE_TIME + self.secs as i64, 0).expect("in range");
        e.rule_hash = (self.rule == 0).then_some([self.pick as u8; 32]);
        e.idempotency_key = self.pick.is_multiple_of(5).then_some([self.pick as u8; 32]);
        rehash(e)
    }

    /// The event this delivery sends when `log` (oldest first) is what it builds on.
    pub fn event(&self, log: &[ChainEvent]) -> ChainEvent {
        let mut e = self.honest(log.last().expect("log holds a genesis event"));
        let pick = self.pick as usize;
        let mut old = log[pick % log.len()].clone();
        let pad = PADS[self.pad as usize];
        match self.defect {
            7 => {
                e.source = "chain".into();
                e.kind = "pq.cutover".into();
            }
            8 => e.sequence += 1,
            9 => e.chain_id += 1,
            10 => e.prev_hash[0] ^= 1,
            11 => {
                e.hash[0] ^= 1;
                return e;
            }
            12 => e.payload_hash[0] ^= 1,
            13 => {
                e.payload = Some(json!({ "n": 99 }));
                return e;
            }
            14 => e.source = format!("{pad}{}{pad}", RESERVED_SOURCES[pick % 3]),
            15 => e.kind = format!("{pad}{}{pad}", RESERVED_KINDS[pick % 3]),
            16 => {
                old.kind = "forked".into();
                old.timestamp += chrono::TimeDelta::seconds(1);
                return rehash(old);
            }
            17 => return old,
            18 => {
                old.timestamp += chrono::TimeDelta::nanoseconds(5);
                old.idempotency_key = Some([0; 32]);
                return old;
            }
            19 => {
                e.source = "forged".into();
                return e;
            }
            20 => e.source.push_str("\0x"),
            21 => e.kind.push_str("\0x"),
            22 => {
                let (source, kind) = FOLDED_NAMES[pick % 9];
                if !source.is_empty() {
                    e.source = format!("{pad}{source}{pad}");
                }
                if !kind.is_empty() {
                    e.kind = format!("{pad}{kind}{pad}");
                }
            }
            23 => {
                e.payload = Some(json!({ "tree_root_hash": "ff" }));
                e.payload_hash = payload_hash(e.payload.as_ref());
            }
            _ => return e,
        }
        rehash(e)
    }

    pub fn sign(&self, e: &ChainEvent) -> ReplicaProof {
        let signer = if self.proof == 12 { stranger() } else { peer() };
        let chain = e.chain_id + u32::from(self.proof == 15);
        let sequence = e.sequence + u64::from(self.proof == 14);
        let mut signed_hash = e.hash;
        signed_hash[0] ^= u8::from(self.proof == 13);
        let mut proof = signer
            .sign_head(chain, sequence, signed_hash)
            .expect("ed25519 signs");
        proof.head_hash = e.hash;
        proof
    }
}

pub fn case_at(seed: u64, index: u64) -> Vec<Delivery> {
    let mut g = SplitMix::for_case(seed, index);
    let n = g.draw(10) + 1;
    (0..n).map(|_| Delivery::draw(&mut g)).collect()
}

/// The events of a batch case, oldest first (`asBatch` in the generator).
pub fn batch_events(case: &[Delivery]) -> Vec<ChainEvent> {
    let mut log = vec![start()];
    for d in case {
        let mut d = *d;
        let softened = matches!(d.defect, 7..=13 | 19..) && d.pick % 4 != 0;
        if softened || matches!(d.defect, 16..=18) {
            d.defect = 0;
        }
        log.push(d.event(&log));
    }
    let overlap = case.last().is_some_and(|d| d.pick % 2 == 0);
    log.split_off(usize::from(!overlap))
}

pub fn start() -> ChainEvent {
    genesis(
        CHAIN,
        DateTime::from_timestamp(BASE_TIME, 0).expect("in range"),
    )
}
