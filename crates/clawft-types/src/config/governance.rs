//! Kernel governance configuration (ADR-103 D12).

use serde::{Deserialize, Serialize};

/// What the daemon allows a request that is "outside any project".
///
/// Outside a project means: no claimed project and the daemon is not bound
/// to one, or a claimed project that does not verify against the daemon's
/// binding or the manifest registry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutsideProjectPolicy {
    /// Only an explicit allow-list of read methods; everything else is
    /// denied with `error_kind = "project_required"`. The default for the
    /// user-profile daemon only (see [`default_outside_policy`]).
    ReadOnly,
    /// Only `kernel.status`, `kernel.handshake` and `project.*`.
    DenyAll,
    /// No scope restriction (the pre-ADR-103 behaviour).
    AllowAll,
}

/// `[kernel.governance]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct GovernanceConfig {
    /// Policy for requests outside any project. `None` (unset) resolves to
    /// [`default_outside_policy`]; an explicit value always wins.
    #[serde(default, alias = "outsideProject", skip_serializing_if = "Option::is_none")]
    pub outside_project: Option<OutsideProjectPolicy>,
    /// Aggregate `governance.check` ceiling per socket peer uid, in
    /// evaluations per second across every connection and process that uid
    /// holds. Unset: [`DEFAULT_PEER_EVAL_RATE_PER_SEC`] (1024). Must be in
    /// `1..=`[`MAX_PEER_EVAL_RATE_PER_SEC`]; anything else is refused at
    /// boot, never clamped.
    #[serde(default, alias = "peerEvalRatePerSec", skip_serializing_if = "Option::is_none")]
    pub peer_eval_rate_per_sec: Option<u32>,
}

/// Default per-uid `governance.check` ceiling (evaluations per second).
pub const DEFAULT_PEER_EVAL_RATE_PER_SEC: u32 = 1024;
/// Largest accepted per-uid ceiling: a typo such as `1e9` must not turn the
/// ceiling into no ceiling.
pub const MAX_PEER_EVAL_RATE_PER_SEC: u32 = 1_000_000;

impl GovernanceConfig {
    /// The effective per-uid ceiling, or why the configured value is refused.
    pub fn effective_peer_eval_rate_per_sec(&self) -> Result<u32, String> {
        match self.peer_eval_rate_per_sec {
            None => Ok(DEFAULT_PEER_EVAL_RATE_PER_SEC),
            Some(n) if (1..=MAX_PEER_EVAL_RATE_PER_SEC).contains(&n) => Ok(n),
            Some(n) => Err(format!(
                "kernel.governance.peer_eval_rate_per_sec = {n} is out of range: \
                 must be between 1 and {MAX_PEER_EVAL_RATE_PER_SEC} evaluations per second"
            )),
        }
    }

    /// The effective policy for a daemon (`is_user_profile`: it runs the
    /// `--profile user` root).
    pub fn effective_outside_project(&self, is_user_profile: bool) -> OutsideProjectPolicy {
        self.outside_project
            .unwrap_or_else(|| default_outside_policy(is_user_profile))
    }
}

/// Default outside-project policy when none is configured.
///
/// ADR-103 D12 (amendment pending): only the user-profile daemon, which
/// serves many projects and has no project of its own, defaults to
/// `read_only`. Every other root (project-bound, legacy `~/.clawft`,
/// env-isolated) defaults to `allow_all`, preserving pre-ADR-103 behaviour
/// until those installs migrate to the user profile.
pub fn default_outside_policy(is_user_profile: bool) -> OutsideProjectPolicy {
    if is_user_profile {
        OutsideProjectPolicy::ReadOnly
    } else {
        OutsideProjectPolicy::AllowAll
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::KernelConfig;

    #[test]
    fn default_is_profile_keyed() {
        let g = KernelConfig::default().governance;
        assert_eq!(g.outside_project, None);
        assert_eq!(g.effective_outside_project(true), OutsideProjectPolicy::ReadOnly);
        assert_eq!(g.effective_outside_project(false), OutsideProjectPolicy::AllowAll);
        let k: KernelConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(k.governance, g);
    }

    #[test]
    fn explicit_policy_wins_on_every_profile() {
        let g = GovernanceConfig { outside_project: Some(OutsideProjectPolicy::DenyAll), ..Default::default() };
        assert_eq!(g.effective_outside_project(true), OutsideProjectPolicy::DenyAll);
        assert_eq!(g.effective_outside_project(false), OutsideProjectPolicy::DenyAll);
    }

    #[test]
    fn parses_each_named_policy() {
        for (s, want) in [
            ("read_only", OutsideProjectPolicy::ReadOnly),
            ("deny_all", OutsideProjectPolicy::DenyAll),
            ("allow_all", OutsideProjectPolicy::AllowAll),
        ] {
            let k: KernelConfig =
                serde_json::from_str(&format!(r#"{{"governance":{{"outside_project":"{s}"}}}}"#))
                    .unwrap();
            assert_eq!(k.governance.outside_project, Some(want));
        }
        assert!(
            serde_json::from_str::<KernelConfig>(r#"{"governance":{"outside_project":"x"}}"#)
                .is_err()
        );
    }

    #[test]
    fn peer_eval_rate_defaults_to_1024() {
        let g = GovernanceConfig::default();
        assert_eq!(g.peer_eval_rate_per_sec, None);
        assert_eq!(g.effective_peer_eval_rate_per_sec(), Ok(1024));
    }

    #[test]
    fn peer_eval_rate_configured_value_parses_and_applies() {
        let k: KernelConfig =
            serde_json::from_str(r#"{"governance":{"peer_eval_rate_per_sec":4096}}"#).unwrap();
        assert_eq!(k.governance.effective_peer_eval_rate_per_sec(), Ok(4096));
        let k: KernelConfig =
            serde_json::from_str(r#"{"governance":{"peerEvalRatePerSec":1}}"#).unwrap();
        assert_eq!(k.governance.effective_peer_eval_rate_per_sec(), Ok(1));
        let k: KernelConfig = serde_json::from_str(&format!(
            r#"{{"governance":{{"peer_eval_rate_per_sec":{MAX_PEER_EVAL_RATE_PER_SEC}}}}}"#
        ))
        .unwrap();
        assert_eq!(
            k.governance.effective_peer_eval_rate_per_sec(),
            Ok(MAX_PEER_EVAL_RATE_PER_SEC)
        );
    }

    #[test]
    fn peer_eval_rate_zero_and_over_max_are_refused_with_a_clear_error() {
        for bad in [0, MAX_PEER_EVAL_RATE_PER_SEC + 1, u32::MAX] {
            let g = GovernanceConfig { peer_eval_rate_per_sec: Some(bad), ..Default::default() };
            let e = g.effective_peer_eval_rate_per_sec().unwrap_err();
            assert!(e.contains("kernel.governance.peer_eval_rate_per_sec"), "{e}");
            assert!(e.contains("out of range"), "{e}");
        }
    }
}
