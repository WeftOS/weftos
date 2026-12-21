//! Tests for the operator-facing reports of `weaver identity cutover`: every
//! path is a temp dir (the run's `TMPDIR`), never a real home, runtime
//! directory or identity. The node daemon is stood in for by the same
//! single-instance lock the real one takes.

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use chrono::TimeZone;
use clawft_kernel::chain_pq::pq_key_path_for;
use clawft_types::config::chain_paths::user_key_path;

use super::*;
use crate::instance_lock::InstanceLock;

const NOW: u64 = 1_800_000_000;
const GRACE: u64 = 86_400;

fn ml(n: u8) -> weftos_pq_sign::mldsa65::SigningKey {
    weftos_pq_sign::mldsa65::SigningKey::from_seed(&[n; 32])
}

fn secret(path: &Path, bytes: &[u8]) {
    std::fs::write(path, bytes).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
}

/// Every file under `root` with its mode and bytes.
fn snapshot(root: &Path) -> BTreeMap<PathBuf, (u32, Vec<u8>)> {
    fn walk(dir: &Path, root: &Path, out: &mut BTreeMap<PathBuf, (u32, Vec<u8>)>) {
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            let rel = p.strip_prefix(root).unwrap().to_path_buf();
            if p.is_dir() {
                out.insert(rel, (0, Vec::new()));
                walk(&p, root, out);
            } else {
                out.insert(rel, (std::fs::metadata(&p).unwrap().permissions().mode(), std::fs::read(&p).unwrap()));
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

struct Node {
    tmp: tempfile::TempDir,
    paths: RuntimePaths,
}

fn node() -> Node {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("runtime");
    std::fs::create_dir_all(root.join("chain")).unwrap();
    let paths = RuntimePaths::at(&root);
    secret(&paths.node_key(), &[1u8; 32]);
    weftos_pq_sign::keyfile::save_new(&pq_key_path_for(&paths.node_key()), &ml(7)).unwrap();
    Node { tmp, paths }
}

fn report(n: &Node, confirm: Confirm) -> anyhow::Result<Report> {
    node_report(&n.paths, confirm, GRACE, NOW)
}

#[test]
fn a_confirmed_node_cutover_is_refused_while_the_node_daemon_runs() {
    let n = node();
    let daemon = InstanceLock::acquire(&n.paths).unwrap();
    let before = snapshot(n.tmp.path());
    let err = report(&n, Confirm::Yes).unwrap_err().to_string();
    assert!(err.contains("node daemon is running"), "{err}");
    assert!(err.contains(&format!("pid {}", std::process::id())), "{err}");
    assert!(err.contains("weaver kernel stop"), "{err}");
    assert!(!err.contains("DaemonRunning") && !err.contains("{ "), "debug form leaked: {err}");
    assert_eq!(snapshot(n.tmp.path()), before, "nothing staged, written or moved");

    // With the daemon stopped the same command goes through.
    drop(daemon);
    let done = report(&n, Confirm::Yes).unwrap();
    assert!(done.text.starts_with("cut the node key over"), "{}", done.text);
    assert!(done.text.contains("weaver kernel start"), "{}", done.text);
}

#[test]
fn a_node_dry_run_warns_that_yes_will_refuse_while_the_daemon_runs() {
    let n = node();
    let quiet = report(&n, Confirm::DryRun).unwrap();
    assert!(quiet.warnings.is_empty(), "no daemon, no warning: {:?}", quiet.warnings);

    let _daemon = InstanceLock::acquire(&n.paths).unwrap();
    let before = snapshot(n.tmp.path());
    let loud = report(&n, Confirm::DryRun).unwrap();
    assert!(loud.text.starts_with("dry run"), "{}", loud.text);
    assert_eq!(loud.warnings.len(), 1, "{:?}", loud.warnings);
    assert!(loud.warnings[0].starts_with("WARNING") && loud.warnings[0].contains("--yes"), "{}", loud.warnings[0]);
    assert!(loud.warnings[0].contains("node daemon is running"), "{}", loud.warnings[0]);
    assert_eq!(snapshot(n.tmp.path()), before, "a dry run writes nothing");
}

#[test]
fn a_node_that_already_cut_over_says_so_even_with_the_daemon_running() {
    let n = node();
    report(&n, Confirm::Yes).unwrap();
    let _daemon = InstanceLock::acquire(&n.paths).unwrap();
    let before = snapshot(n.tmp.path());
    for confirm in [Confirm::Yes, Confirm::DryRun] {
        let r = report(&n, confirm).unwrap();
        assert!(r.text.starts_with("already cut over"), "{confirm:?}: {}", r.text);
        assert!(r.warnings.is_empty(), "nothing to change, nothing to warn about");
    }
    assert_eq!(snapshot(n.tmp.path()), before);
}

#[test]
fn a_lock_that_cannot_be_probed_refuses_a_confirmed_run() {
    let n = node();
    let lock = n.paths.lock();
    secret(&lock, b"");
    let before = snapshot(n.tmp.path());
    std::fs::set_permissions(&lock, std::fs::Permissions::from_mode(0o000)).unwrap();
    let readable = std::fs::File::open(&lock).is_ok();
    let result = report(&n, Confirm::Yes);
    std::fs::set_permissions(&lock, std::fs::Permissions::from_mode(0o600)).unwrap();
    if readable {
        return; // running as a user that ignores file modes: nothing to prove
    }
    let err = result.unwrap_err().to_string();
    assert!(err.contains("cannot tell whether the node daemon is running"), "{err}");
    assert_eq!(snapshot(n.tmp.path()), before);
}

#[test]
fn the_dry_run_of_an_interrupted_node_cutover_says_it_only_finishes_the_swap() {
    let n = node();
    let key = n.paths.node_key();
    let next = key.with_file_name("node.key.next");
    let retired = key.with_file_name(format!("node.key.retired-{NOW}"));
    report(&n, Confirm::Yes).unwrap();
    // Crash window: the event is saved and the new key staged, node.key is still the old one.
    std::fs::rename(&key, &next).unwrap();
    std::fs::rename(&retired, &key).unwrap();
    let before = snapshot(n.tmp.path());

    let text = report(&n, Confirm::DryRun).unwrap().text;
    assert!(text.contains("interrupted") && text.contains("only finish"), "{text}");
    assert!(text.contains("already in") && text.contains("append no second event"), "{text}");
    assert!(!text.contains("would:\n- retire node") && !text.contains("would:\n- append"), "describes a fresh cutover: {text}");
    assert_eq!(snapshot(n.tmp.path()), before);

    // And that is what a confirmed run does.
    let done = report(&n, Confirm::Yes).unwrap();
    assert!(done.text.starts_with("cut the node key over"), "{}", done.text);
}

#[test]
fn a_fresh_node_dry_run_still_describes_the_event_it_would_append() {
    let text = report(&node(), Confirm::DryRun).unwrap().text;
    assert!(text.contains("append an identity.key_rotation event") && !text.contains("interrupted"), "{text}");
}

fn user_home(journal: bool) -> (tempfile::TempDir, PathBuf, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let manifests = home.join(".weftos").join("projects");
    std::fs::create_dir_all(home.join(".weftos").join("chain")).unwrap();
    secret(&user_key_path(&home), &[1u8; 32]);
    weftos_pq_sign::keyfile::save_new(&pq_key_path_for(&user_key_path(&home)), &ml(7)).unwrap();
    if journal {
        std::fs::create_dir_all(&manifests).unwrap();
        std::fs::write(manifests.join(clawft_kernel::project_identity::JOURNAL_FILE), b"").unwrap();
    }
    (tmp, home, manifests)
}

#[test]
fn a_missing_identity_journal_is_warned_about_before_and_after_the_user_verb_without_stopping_it() {
    let at = chrono::Utc.timestamp_opt(1_800_000_000, 0).unwrap();
    let (tmp, home, manifests) = user_home(false);
    let before = snapshot(tmp.path());
    let dry = user_report(&home, &manifests, Confirm::DryRun, at).unwrap();
    assert_eq!(dry.warnings.len(), 1, "{:?}", dry.warnings);
    assert!(dry.warnings[0].starts_with("WARNING") && dry.warnings[0].contains("identity.journal.jsonl"), "{}", dry.warnings[0]);
    assert_eq!(snapshot(tmp.path()), before, "the dry run still writes nothing");
    let yes = user_report(&home, &manifests, Confirm::Yes, at).unwrap();
    assert_eq!(yes.warnings.len(), 1, "a confirmed run repeats it");
    assert!(yes.text.starts_with("cut the user key over"), "{}", yes.text);
    let again = user_report(&home, &manifests, Confirm::Yes, at).unwrap();
    assert!(again.warnings.is_empty() && again.text.starts_with("already cut over"), "{again:?}");

    let (_tmp, home, manifests) = user_home(true);
    assert!(user_report(&home, &manifests, Confirm::DryRun, at).unwrap().warnings.is_empty(), "journal present");
}
