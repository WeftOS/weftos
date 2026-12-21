//! `weaver identity` subcommands: operator verbs on the node and user
//! identity keys.
//!
//! `weaver identity cutover user|node` performs the one-time ML-DSA-65
//! cutover of a key (audit F6, ADR-103 A13, WEFT-107). Without flags it is a
//! dry run: it prints what would be signed and changed and writes nothing.
//! `--yes` performs it. After the cutover an Ed25519-only rotation of that
//! key is refused as a downgrade, and verifiers older than this release
//! reject the cutover record, so run it only once the fleet is current.

use std::path::Path;

use clap::{Args, Parser, Subcommand};
use clawft_kernel::DEFAULT_GRACE_PERIOD_SECS;
use clawft_types::runtime_paths::{RuntimePaths, home_dir};

use crate::node_key_cutover::{
    NodeCutoverPlan, NodeOutcome, NodePaths, cutover_node_key, refuse_if_node_running, running_daemon_warning,
};
use crate::user_key_cutover::{Confirm, CutoverPlan, cutover_user_key, journal_warning};
use crate::user_key_rotate::RotateOutcome;

/// Identity subcommand.
#[derive(Parser)]
#[command(about = "Operate on the node and user identity keys")]
pub struct IdentityArgs {
    /// What to do.
    #[command(subcommand)]
    pub action: IdentityAction,
}

/// Identity verbs.
#[derive(Subcommand)]
pub enum IdentityAction {
    /// Cut a key over to ML-DSA-65 (one time; dry run unless `--yes`).
    ///
    /// Records a handover that binds the ML-DSA-65 key the identity already
    /// holds, signed by the old and new Ed25519 keys and by that ML-DSA-65
    /// key. Refuses when the ML-DSA-65 key is missing (it is never generated
    /// here); a second run reports that the key already cut over.
    Cutover {
        /// Which identity to cut over.
        #[command(subcommand)]
        target: CutoverTarget,
    },
}

/// The identity a cutover applies to.
#[derive(Subcommand)]
pub enum CutoverTarget {
    /// The user key (`~/.weftos/user.key`). Stop the user daemon first.
    User(CutoverFlags),
    /// The node key (`<runtime>/node.key`). Stop the node daemon first (a
    /// confirmed run refuses while it runs); start it again afterwards.
    Node {
        /// Dry run or confirmation.
        #[command(flatten)]
        flags: CutoverFlags,
        /// Seconds during which the old node key stays trusted after the cutover.
        #[arg(long, default_value_t = DEFAULT_GRACE_PERIOD_SECS)]
        grace_period_secs: u64,
    },
}

/// Dry run or confirmation. With neither flag the verb is a dry run.
#[derive(Args, Clone, Copy)]
pub struct CutoverFlags {
    /// Print what would be signed and changed and write nothing (the default).
    #[arg(long, conflicts_with = "yes")]
    dry_run: bool,
    /// Perform the cutover. Never implied.
    #[arg(long)]
    yes: bool,
}

impl CutoverFlags {
    /// The confirmation these flags express.
    fn confirm(self) -> Confirm {
        if self.yes { Confirm::Yes } else { Confirm::DryRun }
    }
}

/// What a cutover verb prints: warnings (to stderr, first), then the text.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Report {
    /// Checks the operator should read before `--yes`; none stops the run.
    pub warnings: Vec<String>,
    /// What was done, or what a confirmed run would do.
    pub text: String,
}

impl Report {
    fn print(&self) {
        for w in &self.warnings {
            eprintln!("{w}");
        }
        println!("{}", self.text);
    }
}

/// Run the identity subcommand.
pub fn run(args: IdentityArgs) -> anyhow::Result<()> {
    let now = chrono::Utc::now();
    let report = match args.action {
        IdentityAction::Cutover { target: CutoverTarget::User(flags) } => {
            let home = home_dir().ok_or_else(|| anyhow::anyhow!("cannot determine the home directory"))?;
            let manifests = crate::user_daemon::manifests_dir(&home);
            user_report(&home, &manifests, flags.confirm(), now)?
        }
        IdentityAction::Cutover { target: CutoverTarget::Node { flags, grace_period_secs } } => {
            let grace = if grace_period_secs == 0 { DEFAULT_GRACE_PERIOD_SECS } else { grace_period_secs };
            node_report(&crate::protocol::runtime_paths(), flags.confirm(), grace, u64::try_from(now.timestamp()).unwrap_or(0))?
        }
    };
    report.print();
    Ok(())
}

/// The user cutover: the outcome, and a warning when the identity journal is missing.
pub(crate) fn user_report(
    home: &Path,
    manifests: &Path,
    confirm: Confirm,
    now: chrono::DateTime<chrono::Utc>,
) -> anyhow::Result<Report> {
    let outcome = cutover_user_key(home, manifests, confirm, now)?;
    let warnings = match outcome {
        RotateOutcome::AlreadyCutOver { .. } => Vec::new(),
        _ => journal_warning(manifests).into_iter().collect(),
    };
    Ok(Report { warnings, text: describe_user_cutover(&outcome) })
}

/// The node cutover. A confirmed run that would change something is refused
/// while the node daemon runs; a dry run says so in a warning. An identity
/// that already cut over is reported as such either way (nothing to change).
pub(crate) fn node_report(paths: &RuntimePaths, confirm: Confirm, grace_period_secs: u64, now_unix: u64) -> anyhow::Result<Report> {
    let node = NodePaths { node_key: paths.node_key(), export: paths.chain_dir().join("local.jsonl") };
    // Decided from the files alone; a dry run writes nothing.
    let planned = cutover_node_key(&node, Confirm::DryRun, grace_period_secs, now_unix)?;
    if matches!(planned, NodeOutcome::AlreadyCutOver { .. }) {
        return Ok(Report { warnings: Vec::new(), text: describe_node_cutover(&planned) });
    }
    if confirm == Confirm::DryRun {
        return Ok(Report { warnings: running_daemon_warning(paths).into_iter().collect(), text: describe_node_cutover(&planned) });
    }
    refuse_if_node_running(paths)?;
    let done = cutover_node_key(&node, confirm, grace_period_secs, now_unix)?;
    Ok(Report { warnings: Vec::new(), text: describe_node_cutover(&done) })
}

const AFTER: &str = "After the cutover an Ed25519-only rotation of this key is refused as a downgrade, \
and verifiers older than this release reject the record: cut over only once every peer runs this release.";

fn describe_plan(p: &CutoverPlan) -> String {
    let mut out = format!(
        "dry run: nothing was written or changed. A confirmed run (--yes) would:\n\
         - retire user key {} and generate a new Ed25519 key, staged at {} (0600)\n\
         - append record {} (version 2, rotated_at {}) to {}\n\
         - sign it with the old Ed25519 key, the new Ed25519 key and the ML-DSA-65 key {} \
           (read from {}; its public half is bound inside the Ed25519-signed body)\n",
        p.old_key_id,
        p.staged_key.display(),
        p.seq,
        p.rotated_at.format("%Y-%m-%dT%H:%M:%SZ"),
        p.log_file.display(),
        p.mldsa65_fingerprint,
        p.mldsa65_key_file.display(),
    );
    match &p.retire_to {
        Some(to) => out.push_str(&format!("- keep the retired user.key at {} (never deleted by code)\n", to.display())),
        None => out.push_str("- write the new key as user.key (the old one lives in chain.key, which is left untouched)\n"),
    }
    if let Some((rvf, backup)) = &p.chain_resign {
        out.push_str(&format!("- re-sign {} under the new key, keeping the original at {}\n", rvf.display(), backup.display()));
    }
    out.push_str(AFTER);
    out.push_str("\nRe-run with --yes to perform it.");
    out
}

/// Text for a user cutover outcome.
pub(crate) fn describe_user_cutover(outcome: &RotateOutcome) -> String {
    match outcome {
        RotateOutcome::WouldCutOver(plan) => describe_plan(plan),
        RotateOutcome::AlreadyCutOver { key_id, cutover_at, mldsa65_fingerprint } => format!(
            "already cut over: user key {key_id} carries an ML-DSA-65 cutover record dated {}, binding the ML-DSA-65 key {mldsa65_fingerprint} that is held; nothing to do",
            cutover_at.format("%Y-%m-%dT%H:%M:%SZ")
        ),
        RotateOutcome::Rotated { seq, old_key_id, new_key_id, retired, .. } => format!(
            "cut the user key over to ML-DSA-65 (record {seq}): {old_key_id} -> {new_key_id}.{} Next: start the user daemon \
             (it chains the handover), restart each project kernel, and run `weaver mesh bind rebind` if the machine mesh \
             service is installed. {AFTER}",
            retired.as_ref().map_or(String::new(), |p| format!(" The old private key is kept at {}.", p.display())),
        ),
        RotateOutcome::WouldRotate { .. } => "dry run: nothing was written".to_owned(),
    }
}

fn describe_node_plan(p: &NodeCutoverPlan) -> String {
    let steps = if p.resume {
        format!(
            "dry run: nothing was written or changed. An earlier run was interrupted: the identity.key_rotation event \
             (rotated_at {}) is already in {} and the new key is staged at {}. A confirmed run (--yes) would only finish it:\n\
             - keep the retired node.key ({}) at {} (never deleted by code)\n\
             - move the staged key into place as node.key\n\
             - append no second event and generate no new key\n",
            p.rotated_at_unix,
            p.export.display(),
            p.staged_key.display(),
            p.old_node_id,
            p.retire_to.display(),
        )
    } else {
        format!(
            "dry run: nothing was written or changed. A confirmed run (--yes) would:\n\
             - retire node {} and generate a new Ed25519 key, staged at {} (0600)\n\
             - append an identity.key_rotation event (rotated_at {}, grace {}s) to {}\n\
             - sign it with the old Ed25519 key, the new Ed25519 key and the ML-DSA-65 key {} \
               (read from {}; its public half is bound inside the Ed25519-signed message)\n\
             - keep the retired node.key at {} (never deleted by code)\n",
            p.old_node_id,
            p.staged_key.display(),
            p.rotated_at_unix,
            p.grace_period_secs,
            p.export.display(),
            p.mldsa65_fingerprint,
            p.mldsa65_key_file.display(),
            p.retire_to.display(),
        )
    };
    format!("{steps}{AFTER}\nRe-run with --yes to perform it.")
}

fn describe_node_cutover(outcome: &NodeOutcome) -> String {
    match outcome {
        NodeOutcome::WouldCutOver(plan) => describe_node_plan(plan),
        NodeOutcome::AlreadyCutOver { node_id, rotated_at_unix, mldsa65_fingerprint } => format!(
            "already cut over: node {node_id} carries an ML-DSA-65 cutover event (rotated_at {rotated_at_unix}) binding the ML-DSA-65 key {mldsa65_fingerprint} that is held; nothing to do"
        ),
        NodeOutcome::CutOver { old_node_id, new_node_id, retired, export } => format!(
            "cut the node key over to ML-DSA-65: {old_node_id} -> {new_node_id}. The event is in {}.{} \
             Start the node daemon (`weaver kernel start`) so peers pick up the new identity. {AFTER}",
            export.display(),
            retired.as_ref().map_or(String::new(), |p| format!(" The old private key is kept at {}.", p.display())),
        ),
    }
}

#[cfg(all(test, unix))]
#[path = "identity_cmd_tests.rs"]
mod verb_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<CutoverFlags, clap::Error> {
        let a = IdentityArgs::try_parse_from(std::iter::once("identity").chain(args.iter().copied()))?;
        Ok(match a.action {
            IdentityAction::Cutover { target: CutoverTarget::User(f) } | IdentityAction::Cutover { target: CutoverTarget::Node { flags: f, .. } } => f,
        })
    }

    #[test]
    fn a_cutover_is_a_dry_run_unless_yes_is_given() {
        for target in ["user", "node"] {
            assert_eq!(parse(&["cutover", target]).unwrap().confirm(), Confirm::DryRun);
            assert_eq!(parse(&["cutover", target, "--dry-run"]).unwrap().confirm(), Confirm::DryRun);
            assert_eq!(parse(&["cutover", target, "--yes"]).unwrap().confirm(), Confirm::Yes);
            assert!(parse(&["cutover", target, "--yes", "--dry-run"]).is_err(), "contradictory flags are refused");
        }
        assert!(parse(&["cutover"]).is_err(), "a target is required");
    }
}
