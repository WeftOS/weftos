//! Random DRT cases: the Rust mirror of `formal/tools/DrtGen.lean`.
//!
//! The PRNG, the draw order and the text encoding must match the Lean side; the
//! `GOLD` lines of the vector file check that. This module only builds inputs.
//! Expected verdicts come from the Lean model, never from here.

use clawft_kernel::{GovernanceRequest, GovernanceRule};

use super::drt_rules::{Drawn, SplitMix, request};

#[derive(Debug, Clone)]
pub struct Case {
    pub human: u64,
    pub effect: u64,
    pub exempt: u64,
    pub rules: Vec<Drawn>,
}

pub fn case_at(seed: u64, index: u64) -> Case {
    let mut g = SplitMix::for_case(seed, index);
    let human = g.draw(2);
    let effect = g.draw(3);
    let exempt = g.draw(2);
    let n = g.draw(9);
    let rules = (0..n).map(|_| Drawn::draw(&mut g)).collect();
    Case {
        human,
        effect,
        exempt,
        rules,
    }
}

impl Case {
    pub fn encode(&self) -> String {
        let rules: Vec<String> = self.rules.iter().map(Drawn::encode).collect();
        format!(
            "{}{}{}:{}",
            self.human,
            self.effect,
            self.exempt,
            rules.join(",")
        )
    }

    pub fn request(&self) -> GovernanceRequest {
        request(self.effect)
    }

    pub fn rules(&self) -> Vec<GovernanceRule> {
        self.rules
            .iter()
            .enumerate()
            .map(|(i, d)| d.rule(i))
            .collect()
    }
}
