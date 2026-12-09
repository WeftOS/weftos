//! ADR-131 verifier trust policy, option A (ported from the drive write-up / mesh-mock ad8e0ce into the drive crate, which
//! builds on the mock's public `sc::Ver`): a pinned fingerprint is required, and head state (rollback protection) is always on.
//!
//! A drive that joins or refreshes from a store builds its verifier here and passes `Some(&ver)` to
//! `gcsflow::join_verified` (or the fast cold join). There is no way to get `None` except the explicit lab escape `SEEDDRIVE_VERIFY=off`, which is
//! never the default and is announced on stderr every time it is used.
//!
//! Config (environment, so a service unit can carry it):
//!   SEEDDRIVE_VERIFY_PIN   one or more signer fingerprints (SHA-256 of the public key, 64 hex), comma separated. Required.
//!   SEEDDRIVE_VERIFY       unset or `on`: strict (default). `off`: lab only, no verification. Anything else is an error.
//!   SEEDDRIVE_REQUIRE_PQ   unset or `off`: the mock's own rule (the cutover to ed25519+ml-dsa-65/v2 latches, in the head state, the first time a
//!                          v2 head is accepted; after that v1 heads, v1 manifest signatures and rollbacks are refused). `on`: cut over now,
//!                          out of band: refuse Ed25519-only heads and manifest signatures from the first join (pin both fingerprints).
//!                          Anything else is an error.
//! State: `<state_dir>/head-state.json` records the last accepted head seq and manifest; a head with a lower seq is refused.
use weftos_seed_store::common::Res;
use weftos_seed_store::gcs::Gcs;
use weftos_seed_store::sc::Ver;
use std::path::{Path, PathBuf};

pub const ENV_PIN: &str = "SEEDDRIVE_VERIFY_PIN";
pub const ENV_MODE: &str = "SEEDDRIVE_VERIFY";
pub const ENV_PQ: &str = "SEEDDRIVE_REQUIRE_PQ";
pub const STATE_FILE: &str = "head-state.json";

#[derive(Debug, Clone)]
pub struct VerifyPolicy {
    pins: Vec<String>,
    lab_off: bool,
    state: PathBuf,
    require_pq: bool,
}

fn valid_pin(p: &str) -> bool {
    p.len() == 64 && p.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

impl VerifyPolicy {
    /// Strict: `pins` is a comma-separated list of fingerprints, at least one, each 64 lowercase hex characters.
    pub fn new(pins: &str, state_dir: &Path) -> Res<VerifyPolicy> {
        let list: Vec<String> = pins.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        if list.is_empty() {
            return Err(format!("refusing to join without a pinned signer: set {ENV_PIN} to the signer fingerprint (or {ENV_MODE}=off in a lab)").into());
        }
        if let Some(bad) = list.iter().find(|p| !valid_pin(p)) {
            return Err(format!("{ENV_PIN}: {bad:?} is not a fingerprint (64 lowercase hex characters)").into());
        }
        Ok(VerifyPolicy { pins: list, lab_off: false, state: state_dir.join(STATE_FILE), require_pq: false })
    }

    /// The lab escape, by name. Joined manifests come back `sig_verified: false`.
    pub fn lab_off(state_dir: &Path) -> VerifyPolicy {
        VerifyPolicy { pins: vec![], lab_off: true, state: state_dir.join(STATE_FILE), require_pq: false }
    }

    /// Cut over to ed25519+ml-dsa-65 on this reader: refuse Ed25519-only heads and manifest signatures.
    pub fn require_pq(mut self, on: bool) -> VerifyPolicy {
        self.require_pq = on;
        self
    }

    pub fn from_env(state_dir: &Path) -> Res<VerifyPolicy> {
        let pq = match std::env::var(ENV_PQ).unwrap_or_default().as_str() {
            "" | "off" => false,
            "on" => true,
            other => return Err(format!("{ENV_PQ}={other:?}: expected `on` or `off`").into()),
        };
        let mode = std::env::var(ENV_MODE).unwrap_or_default();
        match mode.as_str() {
            "" | "on" => Ok(VerifyPolicy::new(&std::env::var(ENV_PIN).unwrap_or_default(), state_dir)?.require_pq(pq)),
            "off" => Ok(VerifyPolicy::lab_off(state_dir)),
            other => Err(format!("{ENV_MODE}={other:?}: expected `on` or `off`").into()),
        }
    }

    pub fn requires_pq(&self) -> bool {
        self.require_pq
    }

    pub fn is_verifying(&self) -> bool {
        !self.lab_off
    }
    pub fn state_path(&self) -> &Path {
        &self.state
    }

    /// The verifier for this store: keys fetched from `keys/` and kept only if pinned, head state attached.
    /// `None` only in the lab escape.
    pub fn ver(&self, g: &Gcs) -> Res<Option<Ver>> {
        if self.lab_off {
            eprintln!("WARNING: {ENV_MODE}=off: joining WITHOUT verifying the head or any manifest (lab only)");
            return Ok(None);
        }
        if let Some(d) = self.state.parent() {
            std::fs::create_dir_all(d)?;
        }
        let mut v = Ver::from_bucket(g, &self.pins.join(","))?.with_state(self.state.clone());
        v.require_pq = self.require_pq;
        Ok(Some(v))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    const GOOD: &str = "73ef3184be114bbe9340c30fb01320a92791e1d6774154ea08755437f95b9eaf";
    pub(crate) static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(()); // the tests below edit the process environment
    fn sd() -> PathBuf { PathBuf::from("/nonexistent-state-dir") }

    #[test]
    fn good_pin_and_list() {
        let p = VerifyPolicy::new(GOOD, &sd()).unwrap();
        assert!(p.is_verifying());
        assert_eq!(p.state_path(), sd().join(STATE_FILE));
        assert!(VerifyPolicy::new(&format!("{GOOD}, {GOOD}"), &sd()).is_ok());
    }
    #[test]
    fn missing_blank_or_bad_pin_is_refused() {
        for bad in ["", "  ", ",", "abc", &GOOD.to_uppercase(), &format!("{GOOD}x"), &GOOD[..63]] {
            assert!(VerifyPolicy::new(bad, &sd()).is_err(), "{bad:?}");
        }
    }
    #[test]
    fn lab_escape_is_exactly_off() {
        let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        std::env::remove_var(ENV_PQ);
        // from_env reads the process environment: run the cases serially inside one test
        std::env::remove_var(ENV_PIN);
        std::env::remove_var(ENV_MODE);
        assert!(VerifyPolicy::from_env(&sd()).is_err(), "default with no pin refuses");
        std::env::set_var(ENV_MODE, "on");
        assert!(VerifyPolicy::from_env(&sd()).is_err(), "on with no pin refuses");
        for other in ["0", "false", "OFF", "no", "off ", "Off"] {
            std::env::set_var(ENV_MODE, other);
            assert!(VerifyPolicy::from_env(&sd()).is_err(), "{other:?} must be an error");
        }
        std::env::set_var(ENV_MODE, "off");
        let p = VerifyPolicy::from_env(&sd()).unwrap();
        assert!(!p.is_verifying());
        std::env::set_var(ENV_MODE, "on");
        std::env::set_var(ENV_PIN, GOOD);
        assert!(VerifyPolicy::from_env(&sd()).unwrap().is_verifying());
        std::env::remove_var(ENV_PIN);
        std::env::remove_var(ENV_MODE);
    }

    #[test]
    fn require_pq_is_strictly_parsed() {
        let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        std::env::set_var(ENV_PIN, GOOD);
        std::env::remove_var(ENV_MODE);
        std::env::remove_var(ENV_PQ);
        assert!(!VerifyPolicy::from_env(&sd()).unwrap().requires_pq(), "default follows the mock's latch rule");
        std::env::set_var(ENV_PQ, "off");
        assert!(!VerifyPolicy::from_env(&sd()).unwrap().requires_pq());
        std::env::set_var(ENV_PQ, "on");
        assert!(VerifyPolicy::from_env(&sd()).unwrap().requires_pq());
        for bad in ["1", "true", "ON", "yes", "on "] {
            std::env::set_var(ENV_PQ, bad);
            assert!(VerifyPolicy::from_env(&sd()).is_err(), "{bad:?}");
        }
        std::env::remove_var(ENV_PQ);
        std::env::remove_var(ENV_PIN);
    }
}
