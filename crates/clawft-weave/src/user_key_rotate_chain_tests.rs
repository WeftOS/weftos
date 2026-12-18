//! Rotation and the user chain: the next boot restores the chain under the
//! new key, a chain the old key does not verify is never re-signed, and every
//! crash point leaves a chain one of the two keys verifies.

use std::os::unix::fs::PermissionsExt;

use chrono::TimeZone;
use clawft_kernel::chain::ChainManager;
use clawft_kernel::chain_boot_verify::{NodeChainKeys, RestoreError, RestoredCheckpoint, restore_verified};
use clawft_kernel::chain_pq::pq_key_path_for;
use clawft_types::config::chain_paths::chain_key_for_checkpoint;
use clawft_types::runtime_paths::user_chain_checkpoint;

use super::*;

fn t() -> DateTime<Utc> {
    Utc.timestamp_opt(1_800_000_000, 0).unwrap()
}

struct Home {
    _tmp: tempfile::TempDir,
    home: PathBuf,
    manifests: PathBuf,
}

impl Home {
    /// A user whose key `seed` sits at `user.key` (or only at `chain.key`).
    fn new(seed: [u8; 32], as_user_key: bool) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        std::fs::create_dir_all(home.join(".weftos").join("chain")).unwrap();
        let p = if as_user_key { user_key_path(&home) } else { chain_key_path(&home) };
        std::fs::write(&p, seed).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
        let manifests = home.join(".weftos").join("projects");
        Self { _tmp: tmp, home, manifests }
    }

    fn rvf(&self) -> PathBuf {
        user_chain_checkpoint(&self.home).with_extension("rvf")
    }

    /// The key file the daemon signs the user chain with.
    fn key_path(&self) -> PathBuf {
        chain_key_for_checkpoint(&user_chain_checkpoint(&self.home))
    }

    /// Write the user chain as the daemon would, signed by `seed`; past the
    /// ML-DSA-65 cutover (with the node's key beside the key file) when `pq`.
    fn write_chain(&self, seed: [u8; 32], pq: bool) -> Vec<u8> {
        let mut cm = ChainManager::new(0, CHECKPOINT_INTERVAL).with_signing_key(SigningKey::from_bytes(&seed));
        if pq {
            let (k, _) = weftos_pq_sign::keyfile::load_or_create(&pq_key_path_for(&self.key_path())).unwrap();
            cm.set_ml_dsa_key(k);
        }
        cm.append("kernel", "boot.ready", Some(serde_json::json!({ "n": 1 })));
        cm.save_to_rvf(&self.rvf()).unwrap();
        if pq {
            cm.record_cutover(&self.rvf()).unwrap();
        }
        self.chain()
    }

    fn chain(&self) -> Vec<u8> {
        std::fs::read(self.rvf()).unwrap()
    }

    /// What the next boot does: verify the chain with the key file it signs
    /// with and the ML-DSA-65 key beside it (never generated here).
    fn boot(&self) -> Result<RestoredCheckpoint, RestoreError> {
        let key_path = self.key_path();
        let seed = read_seed(&key_path).map_err(|e| RestoreError::Refused(e.to_string()))?;
        self.verify(seed, &[pq_key_path_for(&key_path)])
    }

    /// Verify the chain with `seed` and the node's ML-DSA-65 key wherever it
    /// is (beside `user.key`, else beside `chain.key`).
    fn verify_with(&self, seed: [u8; 32]) -> Result<RestoredCheckpoint, RestoreError> {
        self.verify(
            seed,
            &[pq_key_path_for(&user_key_path(&self.home)), pq_key_path_for(&chain_key_path(&self.home))],
        )
    }

    fn verify(&self, seed: [u8; 32], ml_paths: &[PathBuf]) -> Result<RestoredCheckpoint, RestoreError> {
        let ed = SigningKey::from_bytes(&seed).verifying_key();
        let ml = ml_paths.iter().find_map(|p| weftos_pq_sign::keyfile::load(p).ok());
        let keys = NodeChainKeys { ed25519: Some(&ed), ml_dsa_65: ml.as_ref().map(mldsa65::SigningKey::verifying_key) };
        restore_verified(&self.rvf(), CHECKPOINT_INTERVAL, keys).map(|(_, how)| how)
    }

    fn rotate(&self) -> Result<RotateOutcome, RotateError> {
        rotate_user_key(&self.home, &self.manifests, false, t())
    }

    fn current_seed(&self) -> [u8; 32] {
        read_seed(&user_key_path(&self.home)).unwrap()
    }

    fn next(&self) -> PathBuf {
        user_key_path(&self.home).with_file_name("user.key.next")
    }

    fn log_len(&self) -> usize {
        RotationLog::new(&self.manifests).read().unwrap().len()
    }
}

const A: [u8; 32] = [1u8; 32];

#[test]
fn after_rotation_the_chain_boots_under_the_new_key_and_not_the_old() {
    for pq in [true, false] {
        let h = Home::new(A, true);
        let original = h.write_chain(A, pq);
        assert!(h.boot().is_ok(), "pq={pq}: boots before the rotation");

        let RotateOutcome::Rotated { chain_backup, .. } = h.rotate().unwrap() else { panic!() };
        let want = if pq { RestoredCheckpoint::PostQuantum } else { RestoredCheckpoint::Legacy(weftos_pq_sign::PqStatus::Absent) };
        assert_eq!(h.boot(), Ok(want), "pq={pq}: the next boot restores the chain under the new key");
        assert_ne!(h.current_seed(), A);
        assert!(matches!(h.verify_with(A), Err(RestoreError::Refused(_))), "pq={pq}: the old key no longer verifies it");

        let backup = chain_backup.expect("the old chain is kept");
        assert_eq!(backup.file_name().unwrap(), "chain.rvf.pre-rotate-1");
        assert_eq!(std::fs::read(&backup).unwrap(), original);
    }
}

#[test]
fn a_chain_key_identity_past_the_cutover_carries_its_ml_dsa_key_to_user_key() {
    let h = Home::new(A, false);
    h.write_chain(A, true);
    let chain_pq = pq_key_path_for(&chain_key_path(&h.home));
    let before = std::fs::read(&chain_pq).unwrap();
    h.rotate().unwrap();
    // The daemon now signs with user.key and looks for user.mldsa65.
    assert_eq!(h.key_path(), user_key_path(&h.home));
    assert_eq!(
        weftos_pq_sign::keyfile::load(&pq_key_path_for(&user_key_path(&h.home))).unwrap().to_keypair_bytes(),
        weftos_pq_sign::keyfile::load(&chain_pq).unwrap().to_keypair_bytes()
    );
    assert_eq!(std::fs::read(&chain_pq).unwrap(), before, "the chain.key side is untouched");
    assert_eq!(h.boot(), Ok(RestoredCheckpoint::PostQuantum));
}

/// A refused rotation wrote nothing: same chain, same key, no record, no
/// staged key, no backup.
fn assert_untouched(h: &Home, chain: &[u8], case: &str) {
    assert_eq!(h.chain(), chain, "{case}: chain byte-identical");
    assert_eq!(h.current_seed(), A, "{case}: key unchanged");
    assert!(!h.next().exists(), "{case}: nothing staged");
    assert!(!h.manifests.join(clawft_kernel::project_identity::ROTATION_FILE).exists(), "{case}: no record");
    assert!(!h.rvf().with_file_name("chain.rvf.pre-rotate-1").exists(), "{case}: no backup");
}

#[test]
fn a_tampered_chain_is_refused_and_left_byte_identical() {
    let h = Home::new(A, true);
    let good = h.write_chain(A, true);
    let at = good.windows(10).position(|w| w == b"boot.ready").expect("event in the file");
    let mut bad = good.clone();
    bad[at + 5] ^= 0x20;
    std::fs::write(h.rvf(), &bad).unwrap();
    for dry_run in [true, false] {
        let e = rotate_user_key(&h.home, &h.manifests, dry_run, t()).unwrap_err();
        assert!(matches!(e, RotateError::Chain(_)), "{e}");
        assert_untouched(&h, &bad, "tampered");
    }
}

#[test]
fn a_chain_signed_by_another_key_is_refused() {
    for pq in [true, false] {
        let h = Home::new(A, true);
        let foreign = h.write_chain([9u8; 32], pq);
        let e = h.rotate().unwrap_err();
        assert!(matches!(e, RotateError::Chain(_)), "pq={pq}: {e}");
        assert_untouched(&h, &foreign, "foreign");
    }
}

#[test]
fn past_the_cutover_a_missing_ml_dsa_key_is_refused() {
    let h = Home::new(A, true);
    let chain = h.write_chain(A, true);
    std::fs::remove_file(pq_key_path_for(&user_key_path(&h.home))).unwrap();
    let e = h.rotate().unwrap_err();
    assert!(matches!(e, RotateError::Chain(_)), "{e}");
    assert_untouched(&h, &chain, "no ML-DSA-65 key");
}

#[test]
fn a_dry_run_verifies_the_chain_and_writes_nothing() {
    let h = Home::new(A, true);
    let chain = h.write_chain(A, true);
    let out = rotate_user_key(&h.home, &h.manifests, true, t()).unwrap();
    assert!(matches!(out, RotateOutcome::WouldRotate { .. }));
    assert_untouched(&h, &chain, "dry run");
}

/// Exactly one of the old key `A` and the staged key verifies the chain.
fn one_key_verifies(h: &Home, step: Step) {
    let staged = read_seed(&h.next()).unwrap();
    let (old, new) = (h.verify_with(A).is_ok(), h.verify_with(staged).is_ok());
    assert!(old ^ new, "{step:?}: old verifies {old}, staged verifies {new}");
}

#[test]
fn every_crash_point_is_finished_by_running_the_rotation_again() {
    for (as_user_key, pq) in [(true, true), (true, false), (false, true)] {
        for step in [Step::Logged, Step::Resigned, Step::Retired] {
            let h = Home::new(A, as_user_key);
            let original = h.write_chain(A, pq);
            FAIL_AT.with(|f| f.set(Some(step)));
            let crashed = h.rotate();
            FAIL_AT.with(|f| f.set(None));
            let e = crashed.unwrap_err();
            assert!(matches!(e, RotateError::Io { .. }), "{step:?}: {e}");
            one_key_verifies(&h, step);
            match step {
                // The chain is still the old key's: the daemon boots as before.
                Step::Logged => {
                    assert_eq!(h.chain(), original);
                    assert!(h.boot().is_ok(), "{step:?}: boots under the old key");
                }
                // Re-signed, key not swapped: boot refuses until it is run again.
                Step::Resigned | Step::Retired => assert!(h.boot().is_err(), "{step:?}"),
            }

            let RotateOutcome::Rotated { seq, chain_backup, .. } = h.rotate().unwrap() else { panic!() };
            assert_eq!(seq, 1, "{step:?}: same record");
            assert_eq!(h.log_len(), 1, "{step:?}: no second record");
            assert!(!h.next().exists());
            assert!(h.boot().is_ok(), "{step:?} user_key={as_user_key} pq={pq}: boots after the re-run");
            assert!(h.verify_with(A).is_err(), "{step:?}: the old key no longer verifies");
            assert_eq!(std::fs::read(chain_backup.expect("backup")).unwrap(), original, "{step:?}");
        }
    }
}
