//! Tests for [`super`]: every path is injected under a temp dir (the run's
//! `TMPDIR`), never `HOME` or the real owner identity.

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;

use chrono::TimeZone;
use clawft_kernel::chain_pq::pq_key_path_for;
use clawft_kernel::project_identity::{RotationError, RotationLog, RotationRecord, UserKeyHistory};
use clawft_types::config::chain_paths::user_key_path;
use ed25519_dalek::SigningKey;
use weftos_pq_sign::mldsa65;

use super::*;
use crate::user_key::{chain_key_path, read_seed};
use crate::user_key_rotate::rotate_user_key;

fn t() -> DateTime<Utc> {
    Utc.timestamp_opt(1_800_000_000, 0).unwrap()
}

fn ml(n: u8) -> mldsa65::SigningKey {
    mldsa65::SigningKey::from_seed(&[n; 32])
}

struct Env {
    _tmp: tempfile::TempDir,
    home: PathBuf,
    manifests: PathBuf,
}

/// A user key (as `user.key`, or as `chain.key` when `as_user_key` is false)
/// with an ML-DSA-65 key beside it when `pq` is given.
fn env(seed: [u8; 32], as_user_key: bool, pq: Option<u8>) -> Env {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let dir = home.join(".weftos");
    std::fs::create_dir_all(dir.join("chain")).unwrap();
    let key = if as_user_key { user_key_path(&home) } else { chain_key_path(&home) };
    std::fs::write(&key, seed).unwrap();
    std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600)).unwrap();
    if let Some(n) = pq {
        weftos_pq_sign::keyfile::save_new(&pq_key_path_for(&key), &ml(n)).unwrap();
    }
    Env { manifests: dir.join("projects"), home, _tmp: tmp }
}

/// Every file under `root` with its mode and bytes: equal snapshots mean
/// nothing was created, removed or changed.
fn snapshot(root: &Path) -> BTreeMap<PathBuf, (u32, Vec<u8>)> {
    fn walk(dir: &Path, root: &Path, out: &mut BTreeMap<PathBuf, (u32, Vec<u8>)>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd {
            let p = e.unwrap().path();
            let rel = p.strip_prefix(root).unwrap().to_path_buf();
            if p.is_dir() {
                out.insert(rel.clone(), (0, Vec::new()));
                walk(&p, root, out);
            } else {
                let mode = std::fs::metadata(&p).unwrap().permissions().mode();
                out.insert(rel, (mode, std::fs::read(&p).unwrap()));
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

fn pk(seed: &[u8; 32]) -> [u8; 32] {
    SigningKey::from_bytes(seed).verifying_key().to_bytes()
}

#[test]
fn a_dry_run_names_what_it_would_sign_and_touches_nothing() {
    let e = env([1u8; 32], true, Some(7));
    let before = snapshot(e._tmp.path());
    let out = cutover_user_key(&e.home, &e.manifests, Confirm::DryRun, t()).unwrap();
    let RotateOutcome::WouldCutOver(plan) = out else { panic!("expected a plan, got {out:?}") };
    assert_eq!(plan.seq, 1);
    assert_eq!(plan.rotated_at, t());
    assert_eq!(plan.old_key_id, clawft_types::project::cert::key_id(&pk(&[1u8; 32])));
    assert_eq!(plan.mldsa65_fingerprint, clawft_kernel::user_key_rotation::mldsa65_fingerprint(ml(7).verifying_key()));
    assert_eq!(plan.mldsa65_key_file, pq_key_path_for(&user_key_path(&e.home)));
    assert_eq!(plan.log_file, e.manifests.join(clawft_kernel::project_identity::ROTATION_FILE));
    assert_eq!(plan.retire_to, Some(user_key_path(&e.home).with_file_name("user.key.retired-1")));
    assert_eq!(snapshot(e._tmp.path()), before, "a dry run writes, moves and creates nothing");
}

#[test]
fn it_refuses_without_the_ml_dsa_key_and_never_generates_one() {
    let e = env([1u8; 32], true, None);
    let before = snapshot(e._tmp.path());
    for confirm in [Confirm::DryRun, Confirm::Yes] {
        let err = cutover_user_key(&e.home, &e.manifests, confirm, t()).unwrap_err();
        assert!(matches!(err, RotateError::NoPqKey(_)), "{confirm:?}: {err}");
    }
    assert_eq!(snapshot(e._tmp.path()), before);
    assert!(!pq_key_path_for(&user_key_path(&e.home)).exists());
}

#[test]
fn the_cutover_record_verifies_and_after_it_an_ed25519_only_rotation_is_a_downgrade() {
    let e = env([1u8; 32], true, Some(7));
    let RotateOutcome::Rotated { seq, retired, .. } = cutover_user_key(&e.home, &e.manifests, Confirm::Yes, t()).unwrap() else {
        panic!("expected the cutover")
    };
    assert_eq!(seq, 1);
    assert_eq!(read_seed(&retired.expect("old user.key kept")).unwrap(), [1u8; 32]);
    let new_seed = read_seed(&user_key_path(&e.home)).unwrap();
    assert_ne!(new_seed, [1u8; 32]);

    // The existing verifier accepts the record and binds the held key.
    let log = RotationLog::new(&e.manifests);
    let records = log.read().unwrap();
    assert_eq!(records.len(), 1);
    assert!(records[0].is_pq() && records[0].sig_pq_old.is_none(), "version 2, no previous ML-DSA-65 key");
    records[0].verify().unwrap();
    let h = log.history(&pk(&new_seed)).unwrap();
    assert_eq!(h.cutover_at(), Some(t()));
    assert_eq!(h.current_mldsa65(), Some(ml(7).verifying_key()));
    h.check_held_mldsa65(ml(7).verifying_key()).unwrap();
    assert!(h.accepts(&pk(&[1u8; 32]), t()), "the retired key counts up to the cutover");

    // An Ed25519-only rotation is refused at the verb, before anything is
    // staged, and by the log and the history if one is forced in.
    let snap = snapshot(e._tmp.path());
    let err = rotate_user_key(&e.home, &e.manifests, false, t() + chrono::Duration::seconds(60)).unwrap_err();
    assert!(matches!(err, RotateError::Log(RotationError::Downgrade { seq: 2 })), "{err}");
    assert!(rotate_user_key(&e.home, &e.manifests, true, t()).is_err(), "a dry run of it is refused too");
    assert_eq!(snapshot(e._tmp.path()), snap, "no staged key, no record");
    let forced = RotationRecord::sign(&SigningKey::from_bytes(&new_seed), &SigningKey::from_bytes(&[9u8; 32]), records.last(), t());
    assert!(matches!(log.append(&forced), Err(RotationError::Downgrade { .. })));
    assert!(matches!(
        UserKeyHistory::from_records(&pk(&[9u8; 32]), &[records[0].clone(), forced]),
        Err(RotationError::Downgrade { seq: 2 })
    ));
}

#[test]
fn running_it_twice_does_not_cut_over_twice() {
    let e = env([1u8; 32], true, Some(7));
    assert!(matches!(cutover_user_key(&e.home, &e.manifests, Confirm::Yes, t()).unwrap(), RotateOutcome::Rotated { .. }));
    let after_first = snapshot(e._tmp.path());
    for confirm in [Confirm::Yes, Confirm::DryRun] {
        let out = cutover_user_key(&e.home, &e.manifests, confirm, t() + chrono::Duration::seconds(5)).unwrap();
        let RotateOutcome::AlreadyCutOver { cutover_at, mldsa65_fingerprint, .. } = out else { panic!("{confirm:?}: {out:?}") };
        assert_eq!(cutover_at, t());
        assert_eq!(mldsa65_fingerprint, clawft_kernel::user_key_rotation::mldsa65_fingerprint(ml(7).verifying_key()));
    }
    assert_eq!(snapshot(e._tmp.path()), after_first, "the second run writes nothing");
    assert_eq!(RotationLog::new(&e.manifests).read().unwrap().len(), 1);
}

#[test]
fn an_identity_that_cut_over_refuses_a_different_held_key() {
    let e = env([1u8; 32], true, Some(7));
    cutover_user_key(&e.home, &e.manifests, Confirm::Yes, t()).unwrap();
    // The daemon now holds some other ML-DSA-65 key than the history binds.
    let pq = pq_key_path_for(&user_key_path(&e.home));
    std::fs::remove_file(&pq).unwrap();
    weftos_pq_sign::keyfile::save_new(&pq, &ml(8)).unwrap();
    let snap = snapshot(e._tmp.path());
    let err = cutover_user_key(&e.home, &e.manifests, Confirm::Yes, t()).unwrap_err();
    assert!(matches!(err, RotateError::Log(RotationError::PqKeyMismatch { .. })), "{err}");
    assert_eq!(snapshot(e._tmp.path()), snap);
}

#[test]
fn a_chain_key_identity_cuts_over_and_its_ml_dsa_key_follows_user_key() {
    let e = env([4u8; 32], false, Some(7));
    let RotateOutcome::Rotated { retired, .. } = cutover_user_key(&e.home, &e.manifests, Confirm::Yes, t()).unwrap() else { panic!() };
    assert!(retired.is_none(), "there was no user.key to retire");
    // The daemon looks for the ML-DSA-65 key beside user.key from now on: the same key.
    let copied = weftos_pq_sign::keyfile::load(&pq_key_path_for(&user_key_path(&e.home))).unwrap();
    assert_eq!(copied.verifying_key(), ml(7).verifying_key());
    let h = RotationLog::new(&e.manifests).history(&pk(&read_seed(&user_key_path(&e.home)).unwrap())).unwrap();
    h.check_held_mldsa65(copied.verifying_key()).unwrap();
}

#[test]
fn a_cutover_crash_before_the_swap_is_finished_not_repeated() {
    let e = env([1u8; 32], true, Some(7));
    cutover_user_key(&e.home, &e.manifests, Confirm::Yes, t()).unwrap();
    // Crash window: the old key moved aside, `next` not yet renamed to user.key.
    let user = user_key_path(&e.home);
    std::fs::rename(&user, user.with_file_name("user.key.next")).unwrap();
    let out = cutover_user_key(&e.home, &e.manifests, Confirm::Yes, t() + chrono::Duration::seconds(5)).unwrap();
    assert!(matches!(out, RotateOutcome::Rotated { seq: 1, .. }), "{out:?}");
    assert!(user.exists());
    assert_eq!(RotationLog::new(&e.manifests).read().unwrap().len(), 1);
}

#[test]
fn a_dry_run_and_a_refusal_leave_a_running_daemons_chain_alone() {
    let e = env([1u8; 32], true, Some(7));
    let ckpt = clawft_types::runtime_paths::user_chain_checkpoint(&e.home);
    let _held = clawft_kernel::chain_storage::ChainLock::acquire(&ckpt).unwrap();
    let before = snapshot(e._tmp.path());
    let err = cutover_user_key(&e.home, &e.manifests, Confirm::Yes, t()).unwrap_err();
    assert!(matches!(err, RotateError::DaemonRunning(_)), "{err}");
    assert_eq!(snapshot(e._tmp.path()), before);
}

/// Name a pid in the chain lock that no live process holds, so a run that
/// takes the lock (and rewrites the pid) shows up in a snapshot.
fn plant_stale_lock_pid(home: &Path) {
    let lock = clawft_kernel::chain_storage::ChainLock::lock_path(&clawft_types::runtime_paths::user_chain_checkpoint(home));
    assert!(lock.exists(), "the first run left a lock file behind");
    std::fs::write(lock, "424242").unwrap();
}

#[test]
fn a_second_confirmed_run_changes_nothing_not_even_the_chain_lock() {
    let e = env([1u8; 32], true, Some(7));
    cutover_user_key(&e.home, &e.manifests, Confirm::Yes, t()).unwrap();
    plant_stale_lock_pid(&e.home);
    let after_first = snapshot(e._tmp.path());
    let out = cutover_user_key(&e.home, &e.manifests, Confirm::Yes, t() + chrono::Duration::seconds(5)).unwrap();
    assert!(matches!(out, RotateOutcome::AlreadyCutOver { .. }), "{out:?}");
    assert_eq!(snapshot(e._tmp.path()), after_first, "the pid in chain.lock is not rewritten");
}

#[test]
fn refusals_that_follow_from_the_files_do_not_take_the_chain_lock() {
    let e = env([1u8; 32], true, Some(7));
    cutover_user_key(&e.home, &e.manifests, Confirm::Yes, t()).unwrap();
    plant_stale_lock_pid(&e.home);
    let snap = snapshot(e._tmp.path());

    // An Ed25519-only rotation after the cutover is a downgrade.
    let err = rotate_user_key(&e.home, &e.manifests, false, t()).unwrap_err();
    assert!(matches!(err, RotateError::Log(RotationError::Downgrade { .. })), "{err}");
    assert_eq!(snapshot(e._tmp.path()), snap, "downgrade refusal");

    // A held ML-DSA-65 key other than the one the history binds.
    let pq = pq_key_path_for(&user_key_path(&e.home));
    std::fs::remove_file(&pq).unwrap();
    weftos_pq_sign::keyfile::save_new(&pq, &ml(8)).unwrap();
    let snap = snapshot(e._tmp.path());
    let err = cutover_user_key(&e.home, &e.manifests, Confirm::Yes, t()).unwrap_err();
    assert!(matches!(err, RotateError::Log(RotationError::PqKeyMismatch { .. })), "{err}");
    assert_eq!(snapshot(e._tmp.path()), snap, "mismatch refusal");
}

#[test]
fn a_running_user_daemon_is_refused_in_words_not_as_a_rust_enum() {
    let e = env([1u8; 32], true, Some(7));
    let ckpt = clawft_types::runtime_paths::user_chain_checkpoint(&e.home);
    let _held = clawft_kernel::chain_storage::ChainLock::acquire(&ckpt).unwrap();
    let before = snapshot(e._tmp.path());
    let err = cutover_user_key(&e.home, &e.manifests, Confirm::Yes, t()).unwrap_err().to_string();
    assert!(!err.contains("InUse(") && !err.contains("\\\""), "debug form leaked: {err}");
    assert!(err.contains("in use by another kernel") && err.contains(&format!("pid {}", std::process::id())), "{err}");
    assert!(err.contains("stop the user daemon first"), "{err}");
    assert!(!err.contains("--new-chain"), "advice meant for starting a kernel: {err}");
    assert_eq!(snapshot(e._tmp.path()), before);
}

#[test]
fn a_lock_lost_to_a_daemon_after_the_probe_is_reported_readably_too() {
    use clawft_kernel::chain_storage::ChainLockError;
    let e = env([1u8; 32], true, Some(7));
    let ckpt = clawft_types::runtime_paths::user_chain_checkpoint(&e.home);
    let _held = clawft_kernel::chain_storage::ChainLock::acquire(&ckpt).unwrap();
    let raw = ChainLockError::InUse("chain x is in use by another kernel (pid 1); give this kernel its own: start with --new-chain".into());
    let text = lock_refusal(&ckpt)(raw).to_string();
    assert!(!text.contains("InUse") && !text.contains("--new-chain"), "{text}");
    assert!(text.contains(&format!("pid {}", std::process::id())) && text.contains("stop the user daemon first"), "{text}");
    let other = lock_refusal(&ckpt)(ChainLockError::Other("cannot lock x: disk".into())).to_string();
    assert!(other.contains("cannot lock x: disk") && !other.contains("stop the user daemon"), "{other}");
}

#[test]
fn a_missing_identity_journal_is_a_warning_not_a_refusal() {
    let e = env([1u8; 32], true, Some(7));
    let journal = e.manifests.join(clawft_kernel::project_identity::JOURNAL_FILE);
    let warning = journal_warning(&e.manifests).expect("no journal yet");
    assert!(warning.starts_with("WARNING") && warning.contains(&journal.display().to_string()), "{warning}");
    // The verb itself still runs: it is a runbook check, not a precondition.
    assert!(matches!(cutover_user_key(&e.home, &e.manifests, Confirm::DryRun, t()).unwrap(), RotateOutcome::WouldCutOver(_)));
    std::fs::create_dir_all(&e.manifests).unwrap();
    std::fs::write(&journal, b"").unwrap();
    assert_eq!(journal_warning(&e.manifests), None, "present: nothing to say");
}
