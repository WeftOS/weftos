//! Re-signing a chain checkpoint for a key rotation: the result restores
//! under the new key only, and nothing the old key cannot verify is signed.

use super::*;
use crate::chain_boot_verify::restore_verified;
use crate::chain_boot_verify::tests::{Keys, chain_bytes, placeholder_footer, splice};
use weftos_pq_sign::PqStatus;

const INTERVAL: u64 = 1000;

struct Chain {
    _dir: tempfile::TempDir,
    path: std::path::PathBuf,
    backup: std::path::PathBuf,
}

impl Chain {
    fn with(bytes: &[u8]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("chain.rvf");
        std::fs::write(&path, bytes).unwrap();
        let backup = dir.path().join("chain.rvf.pre-rotate-1");
        Self {
            _dir: dir,
            path,
            backup,
        }
    }

    /// Record the cutover the file contains, as the node does.
    fn record_cutover(&self) {
        let data = std::fs::read(&self.path).unwrap();
        let c = crate::chain_pq::cutover_in_file(&data)
            .unwrap()
            .expect("a cutover event");
        crate::chain_pq::write_cutover_record(&self.path, &c).unwrap();
    }

    fn bytes(&self) -> Vec<u8> {
        std::fs::read(&self.path).unwrap()
    }

    fn restore(
        &self,
        ed: &VerifyingKey,
        ml: Option<&mldsa65::VerifyingKey>,
    ) -> Result<RestoredCheckpoint, RestoreError> {
        restore_verified(
            &self.path,
            INTERVAL,
            NodeChainKeys {
                ed25519: Some(ed),
                ml_dsa_65: ml,
            },
        )
        .map(|(_, how)| how)
    }

    /// Plan and commit; returns how the checkpoint is signed.
    fn resign(&self, keys: ResignKeys<'_>) -> Result<RestoredCheckpoint, RestoreError> {
        match plan_resign(&self.path, INTERVAL, keys)? {
            ResignPlan::AlreadyResigned(how) => Ok(how),
            ResignPlan::Rewrite {
                original,
                resigned,
                signed,
            } => {
                commit_resign(&self.path, &self.backup, &original, &resigned).unwrap();
                Ok(signed)
            }
        }
    }
}

fn keys<'k>(
    old: &'k VerifyingKey,
    new: &'k SigningKey,
    ml: Option<&'k mldsa65::SigningKey>,
) -> ResignKeys<'k> {
    ResignKeys {
        old_ed25519: old,
        new_ed25519: new,
        ml_dsa_65: ml,
    }
}

fn new_key() -> SigningKey {
    SigningKey::generate(&mut rand::rngs::OsRng)
}

#[test]
fn a_post_quantum_chain_rotated_to_a_new_key_restores_under_it_and_not_the_old() {
    let a = Keys::new();
    let b = new_key();
    let original = chain_bytes(&a, "boot.ready", true);
    let c = Chain::with(&original);
    c.record_cutover();
    let ml_vk = a.ml.verifying_key();

    assert_eq!(
        c.resign(keys(&a.ed.verifying_key(), &b, Some(&a.ml))),
        Ok(RestoredCheckpoint::PostQuantum)
    );
    assert_eq!(
        c.restore(&b.verifying_key(), Some(ml_vk)),
        Ok(RestoredCheckpoint::PostQuantum)
    );
    assert!(
        matches!(
            c.restore(&a.ed.verifying_key(), Some(ml_vk)),
            Err(RestoreError::Refused(_))
        ),
        "old key must no longer verify"
    );
    // Only the footers changed; the old file is kept beside it.
    let cp_end = crate::chain_pq::locate_checkpoint(&original)
        .unwrap()
        .cp_end;
    assert_eq!(c.bytes()[..cp_end], original[..cp_end]);
    assert_eq!(std::fs::read(&c.backup).unwrap(), original);

    // Running it again finds the work done and writes nothing.
    let before = c.bytes();
    assert!(matches!(
        plan_resign(
            &c.path,
            INTERVAL,
            keys(&a.ed.verifying_key(), &b, Some(&a.ml))
        ),
        Ok(ResignPlan::AlreadyResigned(RestoredCheckpoint::PostQuantum))
    ));
    assert_eq!(c.bytes(), before);
}

#[test]
fn a_legacy_chain_stays_exactly_as_legacy_under_the_new_key() {
    let a = Keys::new();
    let b = new_key();
    let bare = chain_bytes(&a, "boot.ready", false);
    let mut with_placeholder = bare.clone();
    with_placeholder.extend_from_slice(&placeholder_footer());
    for (bytes, status) in [
        (bare, PqStatus::Absent),
        (with_placeholder, PqStatus::LegacyPlaceholder),
    ] {
        // Before the cutover the ML-DSA-65 key is optional.
        for ml in [None, Some(&a.ml)] {
            let case = format!("{status:?} ml={}", ml.is_some());
            let c = Chain::with(&bytes);
            assert_eq!(
                c.resign(keys(&a.ed.verifying_key(), &b, ml)),
                Ok(RestoredCheckpoint::Legacy(status)),
                "{case}"
            );
            let ml_vk = ml.map(mldsa65::SigningKey::verifying_key);
            assert_eq!(
                c.restore(&b.verifying_key(), ml_vk),
                Ok(RestoredCheckpoint::Legacy(status)),
                "{case}"
            );
            assert!(
                c.restore(&a.ed.verifying_key(), ml_vk).is_err(),
                "{case}: old key must no longer verify"
            );
            assert_eq!(c.bytes().len(), bytes.len(), "{case}: no footer added or dropped");
            assert!(
                crate::chain_pq::cutover_in_file(&c.bytes())
                    .unwrap()
                    .is_none(),
                "{case}: the re-sign does not cut over"
            );
        }
    }
}

#[test]
fn a_tampered_chain_is_refused_and_left_byte_identical() {
    let a = Keys::new();
    let b = new_key();
    let good = chain_bytes(&a, "boot.ready", true);
    let forged = chain_bytes(&Keys::new(), "boot.forged", true);
    for (case, bytes, record) in [
        ("spliced past cutover", splice(&forged, &good), true),
        (
            "spliced legacy",
            splice(
                &chain_bytes(&a, "boot.forged", false),
                &chain_bytes(&a, "boot.ready", false),
            ),
            false,
        ),
        ("foreign chain", forged.clone(), false),
    ] {
        let c = Chain::with(&bytes);
        if record {
            crate::chain_pq::write_cutover_record(
                &c.path,
                &crate::chain_pq::cutover_in_file(&good).unwrap().unwrap(),
            )
            .unwrap();
        }
        let r = plan_resign(
            &c.path,
            INTERVAL,
            keys(&a.ed.verifying_key(), &b, Some(&a.ml)),
        );
        assert!(r.is_err(), "{case}: {r:?}");
        assert_eq!(c.bytes(), bytes, "{case}: untouched");
        assert!(!c.backup.exists(), "{case}: no backup written");
    }
}

#[test]
fn the_wrong_old_key_is_refused() {
    let a = Keys::new();
    let wrong = Keys::new();
    let b = new_key();
    for dual in [true, false] {
        let c = Chain::with(&chain_bytes(&a, "boot.ready", dual));
        let r = plan_resign(
            &c.path,
            INTERVAL,
            keys(&wrong.ed.verifying_key(), &b, Some(&a.ml)),
        );
        assert!(
            matches!(r, Err(RestoreError::Refused(_))),
            "dual={dual}: {r:?}"
        );
    }
}

#[test]
fn past_the_cutover_a_missing_ml_dsa_key_is_refused() {
    let a = Keys::new();
    let b = new_key();
    let c = Chain::with(&chain_bytes(&a, "boot.ready", true));
    c.record_cutover();
    let before = c.bytes();
    let r = plan_resign(&c.path, INTERVAL, keys(&a.ed.verifying_key(), &b, None));
    assert!(matches!(r, Err(RestoreError::Refused(_))), "{r:?}");
    // Another ML-DSA-65 key is no better: the checkpoint is not re-signed under it.
    let stranger = mldsa65::SigningKey::generate();
    let r = plan_resign(
        &c.path,
        INTERVAL,
        keys(&a.ed.verifying_key(), &b, Some(&stranger)),
    );
    assert!(matches!(r, Err(RestoreError::Refused(_))), "{r:?}");
    assert_eq!(c.bytes(), before);
}

#[test]
fn commit_never_overwrites_another_backup_or_a_changed_file() {
    let a = Keys::new();
    let b = new_key();
    let c = Chain::with(&chain_bytes(&a, "boot.ready", false));
    let ResignPlan::Rewrite {
        original, resigned, ..
    } = plan_resign(&c.path, INTERVAL, keys(&a.ed.verifying_key(), &b, None)).unwrap()
    else {
        panic!("expected a rewrite")
    };
    std::fs::write(&c.backup, b"someone else's backup").unwrap();
    let e = commit_resign(&c.path, &c.backup, &original, &resigned).unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::AlreadyExists);
    assert_eq!(c.bytes(), original);
    assert_eq!(std::fs::read(&c.backup).unwrap(), b"someone else's backup");

    std::fs::remove_file(&c.backup).unwrap();
    std::fs::write(&c.path, b"changed").unwrap();
    let e = commit_resign(&c.path, &c.backup, &original, &resigned).unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::InvalidData);
    assert_eq!(c.bytes(), b"changed");
}
