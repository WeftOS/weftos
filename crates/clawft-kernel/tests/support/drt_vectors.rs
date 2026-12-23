//! The vector file written by `formal/tools/DrtGen.lean` and the helpers the
//! engine and gate differential tests share.

use std::collections::HashMap;

use clawft_kernel::{GovernanceDecision, GovernanceEngine, GovernanceRule};

use super::drt_cases::{Case, THRESHOLD, case_at};

const G0_GROUPS: usize = 40;
const MIN_RANDOM_CASES: u64 = 1_000_000;
pub const G0_EVALUATIONS: usize = 554_400;

/// Verdict digit used by the vector file.
pub fn code(d: &GovernanceDecision) -> u8 {
    match d {
        GovernanceDecision::Permit => 0,
        GovernanceDecision::PermitWithWarning(_) => 1,
        GovernanceDecision::EscalateToHuman(_) => 2,
        GovernanceDecision::Deny(_) => 3,
        other => panic!("decision kind the model does not know: {other:?}"),
    }
}

#[derive(Debug, Default)]
pub struct Vectors {
    pub seed: u64,
    pub cases: u64,
    pub block_size: u64,
    /// (rule set, human approval, request) -> [engine, gate with the action exempted].
    pub g0: HashMap<(String, bool, String), [u8; 2]>,
    /// Case index, encoding, [engine, gate].
    pub gold: Vec<(u64, String, [u8; 2])>,
    /// [engine, gate] digests.
    pub blocks: Vec<[u64; 2]>,
}

/// Strict: an unknown or short line refuses, so a damaged file cannot pass as
/// a smaller one.
pub fn parse(text: &str) -> Result<Vectors, String> {
    let mut v = Vectors::default();
    for (n, line) in text.lines().enumerate() {
        if line.starts_with('#') {
            continue;
        }
        let bad = || format!("bad vector line {}: {line:?}", n + 1);
        let words: Vec<&str> = line.split(' ').collect();
        let int = |s: &str| s.parse::<u64>().map_err(|_| bad());
        let hex = |s: &str| u64::from_str_radix(s, 16).map_err(|_| bad());
        let verdict = |s: &str| match s {
            "0" => Ok(0),
            "1" => Ok(1),
            "2" => Ok(2),
            "3" => Ok(3),
            _ => Err(bad()),
        };
        match words.as_slice() {
            ["SEED", s] => v.seed = hex(s)?,
            ["CASES", s] => v.cases = int(s)?,
            ["BLOCK_SIZE", s] => v.block_size = int(s)?,
            ["G0", set, human, req, d, g] => {
                let human = match *human {
                    "0" => false,
                    "1" => true,
                    _ => return Err(bad()),
                };
                let key = ((*set).to_owned(), human, (*req).to_owned());
                if v.g0.insert(key, [verdict(d)?, verdict(g)?]).is_some() {
                    return Err(bad());
                }
            }
            ["GOLD", i, enc, d, g] => {
                v.gold
                    .push((int(i)?, (*enc).to_owned(), [verdict(d)?, verdict(g)?]));
            }
            ["BLOCK", i, h, g] => {
                if int(i)? != v.blocks.len() as u64 {
                    return Err(bad());
                }
                v.blocks.push([hex(h)?, hex(g)?]);
            }
            _ => return Err(bad()),
        }
    }
    if v.block_size == 0 || v.cases != v.block_size * v.blocks.len() as u64 {
        return Err(format!(
            "incomplete vectors: {} cases, {} blocks of {}",
            v.cases,
            v.blocks.len(),
            v.block_size
        ));
    }
    if v.g0.len() != G0_GROUPS || v.gold.is_empty() || v.cases < MIN_RANDOM_CASES {
        return Err(format!(
            "vectors too small: {} G0 groups, {} gold, {} cases",
            v.g0.len(),
            v.gold.len(),
            v.cases
        ));
    }
    Ok(v)
}

pub fn vectors() -> Vectors {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/data/governance_drt_v1.txt"
    );
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("read {path}: {e}"));
    parse(&text).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// A fresh engine per evaluation, so the rate limit never bleeds between cases.
pub fn engine_verdict<'a>(
    human: bool,
    rules: impl IntoIterator<Item = &'a GovernanceRule>,
    request: &clawft_kernel::GovernanceRequest,
) -> u8 {
    let mut engine = GovernanceEngine::new(THRESHOLD, human);
    for r in rules {
        engine.add_rule(r.clone());
    }
    code(&engine.evaluate(request).decision)
}

/// Blocks whose digest differs from the model's. `column` 0 is the engine,
/// 1 the gate.
pub fn bad_blocks(
    v: &Vectors,
    column: usize,
    blocks: usize,
    eval: impl Fn(&Case) -> u8,
) -> Vec<usize> {
    (0..blocks)
        .filter(|&b| {
            let start = b as u64 * v.block_size;
            let digest = (start..start + v.block_size).fold(0xCBF2_9CE4_8422_2325_u64, |h, i| {
                (h ^ u64::from(eval(&case_at(v.seed, i)))).wrapping_mul(0x100_0000_01B3)
            });
            digest != v.blocks[b][column]
        })
        .collect()
}
