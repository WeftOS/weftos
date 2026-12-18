//! Boot-time checkpoint verification (audit F9): legitimate files restore,
//! forged, stripped, spliced or rewritten ones are refused.

use super::*;
use crate::chain_pq::{Cutover, ml_dsa_checkpoint_footer, write_cutover_record};
use ed25519_dalek::SigningKey;
use rand::rngs::OsRng;
use rvf_crypto::encode_signature_footer;
use rvf_types::{SEGMENT_HEADER_SIZE, SignatureFooter};
use rvf_wire::read_segment;
use rvf_wire::writer::calculate_padded_size;

const INTERVAL: u64 = 1000;

/// The node's throwaway keys for one test.
pub(crate) struct Keys {
    pub(crate) ed: SigningKey,
    pub(crate) ml: mldsa65::SigningKey,
}

impl Keys {
    pub(crate) fn new() -> Self {
        Self {
            ed: SigningKey::generate(&mut OsRng),
            ml: mldsa65::SigningKey::generate(),
        }
    }

    fn ed_vk(&self) -> VerifyingKey {
        self.ed.verifying_key()
    }
}

fn node_keys<'k>(ed: &'k VerifyingKey, ml: &'k mldsa65::VerifyingKey) -> NodeChainKeys<'k> {
    NodeChainKeys {
        ed25519: Some(ed),
        ml_dsa_65: Some(ml),
    }
}

/// A chain with one `kernel`/`kind` event, dual-signed when `dual`.
pub(crate) fn chain_bytes(keys: &Keys, kind: &str, dual: bool) -> Vec<u8> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("chain.rvf");
    let mut cm = ChainManager::new(0, INTERVAL).with_signing_key(keys.ed.clone());
    if dual {
        cm.set_ml_dsa_key(
            mldsa65::SigningKey::from_keypair_bytes(&keys.ml.to_keypair_bytes()).unwrap(),
        );
    }
    cm.append("kernel", kind, Some(serde_json::json!({ "n": 1 })));
    cm.save_to_rvf(&path).unwrap();
    std::fs::read(&path).unwrap()
}

/// Start and end of the checkpoint segment; the footers follow `end`.
pub(crate) fn checkpoint_bounds(data: &[u8]) -> (usize, usize) {
    let (mut offset, mut start) = (0usize, 0usize);
    while data.len() - offset >= SEGMENT_HEADER_SIZE {
        let Ok((h, _)) = read_segment(&data[offset..]) else {
            break;
        };
        start = offset;
        offset += calculate_padded_size(SEGMENT_HEADER_SIZE, h.payload_length as usize);
    }
    (start, offset)
}

/// A footer of `len` signature bytes, all `fill`.
fn junk_footer(sig_algo: u16, len: u16, fill: u8) -> Vec<u8> {
    let mut signature = [0u8; SignatureFooter::MAX_SIG_LEN];
    signature[..len as usize].fill(fill);
    encode_signature_footer(&SignatureFooter {
        sig_algo,
        sig_length: len,
        signature,
        footer_length: SignatureFooter::compute_footer_length(len),
    })
}

/// The legacy HMAC-placeholder second footer (sig_algo 1, not ML-DSA-65).
pub(crate) fn placeholder_footer() -> Vec<u8> {
    junk_footer(1, 3309, 0x5a)
}

/// An Ed25519 footer and an ML-DSA-65 footer full of junk.
pub(crate) fn junk_footers() -> Vec<u8> {
    let mut out = junk_footer(0, 64, 0xa5);
    out.extend_from_slice(&placeholder_footer());
    out
}

/// The events of `forged` under the checkpoint and footers of `signed`: a
/// tampered event whose hash chain was recomputed, keeping a real signature.
pub(crate) fn splice(forged: &[u8], signed: &[u8]) -> Vec<u8> {
    let mut out = forged[..checkpoint_bounds(forged).0].to_vec();
    out.extend_from_slice(&signed[checkpoint_bounds(signed).0..]);
    out
}

struct Fixture {
    _dir: tempfile::TempDir,
    path: std::path::PathBuf,
}

impl Fixture {
    fn with(bytes: &[u8]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("chain.rvf");
        std::fs::write(&path, bytes).unwrap();
        Self { _dir: dir, path }
    }

    fn restore(&self, keys: NodeChainKeys<'_>) -> Result<RestoredCheckpoint, RestoreError> {
        restore_verified(&self.path, INTERVAL, keys).map(|(_, how)| how)
    }

    fn record(&self, bytes: &[u8]) {
        let c = crate::chain_pq::cutover_in_file(bytes)
            .unwrap()
            .expect("a cutover event");
        write_cutover_record(&self.path, &c).unwrap();
    }
}

fn refused(r: Result<RestoredCheckpoint, RestoreError>, case: &str) {
    assert!(
        matches!(r, Err(RestoreError::Refused(_))),
        "{case}: expected a refusal, got {r:?}"
    );
}

#[test]
fn a_legitimate_post_cutover_file_restores_as_post_quantum() {
    let k = Keys::new();
    let bytes = chain_bytes(&k, "boot.ready", true);
    let f = Fixture::with(&bytes);
    f.record(&bytes);
    let (cm, how) = restore_verified(
        &f.path,
        INTERVAL,
        node_keys(&k.ed_vk(), k.ml.verifying_key()),
    )
    .unwrap();
    assert_eq!(how, RestoredCheckpoint::PostQuantum);
    assert!(cm.tail(0).iter().any(|e| e.kind == "boot.ready"));
}

#[test]
fn a_legitimate_pre_cutover_legacy_file_restores_and_is_flagged() {
    let k = Keys::new();
    let bytes = chain_bytes(&k, "boot.ready", false);
    let ed = k.ed_vk();
    let f = Fixture::with(&bytes);
    assert_eq!(
        f.restore(node_keys(&ed, k.ml.verifying_key())),
        Ok(RestoredCheckpoint::Legacy(PqStatus::Absent))
    );
    // The node's ML-DSA-65 key need not be readable for a legacy file.
    let ed_only = NodeChainKeys {
        ed25519: Some(&ed),
        ml_dsa_65: None,
    };
    assert_eq!(
        f.restore(ed_only),
        Ok(RestoredCheckpoint::Legacy(PqStatus::Absent))
    );

    // The pre-ADR-129 HMAC placeholder as a second footer: still legacy.
    let mut with_placeholder = bytes.clone();
    with_placeholder.extend_from_slice(&placeholder_footer());
    let f = Fixture::with(&with_placeholder);
    assert_eq!(
        f.restore(node_keys(&ed, k.ml.verifying_key())),
        Ok(RestoredCheckpoint::Legacy(PqStatus::LegacyPlaceholder))
    );
}

#[test]
fn a_tampered_event_with_junk_footers_is_refused() {
    let k = Keys::new();
    let good = chain_bytes(&k, "boot.ready", true);
    let forged = chain_bytes(&Keys::new(), "boot.forged", true);
    let (ed, ml) = (k.ed_vk(), k.ml.verifying_key());

    // The forged history with junk where the signatures belong.
    let mut junk = forged[..checkpoint_bounds(&forged).1].to_vec();
    junk.extend_from_slice(&junk_footers());
    refused(
        Fixture::with(&junk).restore(node_keys(&ed, ml)),
        "forged events, junk footers",
    );

    // The same with the node's cutover record beside it.
    let f = Fixture::with(&junk);
    f.record(&good);
    refused(f.restore(node_keys(&ed, ml)), "junk footers, record");

    // Tampered events under the node's real, valid checkpoint signatures:
    // the signed head no longer matches the events.
    let spliced = splice(&forged, &good);
    refused(
        Fixture::with(&spliced).restore(node_keys(&ed, ml)),
        "spliced past cutover",
    );
    let legacy_good = chain_bytes(&k, "boot.ready", false);
    let legacy_forged = chain_bytes(&k, "boot.forged", false);
    let r = Fixture::with(&splice(&legacy_forged, &legacy_good)).restore(node_keys(&ed, ml));
    assert!(r.is_err(), "spliced legacy file must not restore: {r:?}");
}

#[test]
fn a_flipped_byte_in_an_event_is_refused_once_cut_over() {
    let k = Keys::new();
    let good = chain_bytes(&k, "boot.ready", true);
    let at = good
        .windows(10)
        .position(|w| w == b"boot.ready")
        .expect("event kind in the file");
    let mut bad = good.clone();
    bad[at + 5] ^= 0x20;
    let f = Fixture::with(&bad);
    f.record(&good);
    refused(
        f.restore(node_keys(&k.ed_vk(), k.ml.verifying_key())),
        "flipped byte",
    );
}

#[test]
fn a_forged_ed25519_signature_is_refused_before_and_after_the_cutover() {
    let k = Keys::new();
    let other = SigningKey::generate(&mut OsRng).verifying_key();
    let ml = k.ml.verifying_key();
    refused(
        Fixture::with(&chain_bytes(&k, "boot.ready", true)).restore(node_keys(&other, ml)),
        "post-cutover",
    );
    refused(
        Fixture::with(&chain_bytes(&k, "boot.ready", false)).restore(node_keys(&other, ml)),
        "pre-cutover",
    );
    let no_ed = NodeChainKeys {
        ed25519: None,
        ml_dsa_65: Some(ml),
    };
    refused(
        Fixture::with(&chain_bytes(&k, "boot.ready", false)).restore(no_ed),
        "no node Ed25519 key",
    );
}

#[test]
fn a_forged_ml_dsa_signature_is_refused() {
    let k = Keys::new();
    let good = chain_bytes(&k, "boot.ready", true);
    let ed = k.ed_vk();

    // The node's real file checked against another ML-DSA-65 key.
    let stranger = mldsa65::SigningKey::generate();
    refused(
        Fixture::with(&good).restore(node_keys(&ed, stranger.verifying_key())),
        "wrong node key",
    );

    // The ML-DSA-65 footer replaced by one an attacker signed.
    let (start, end) = checkpoint_bounds(&good);
    let ed_footer_len = SignatureFooter::compute_footer_length(64) as usize;
    let mut forged = good[..end + ed_footer_len].to_vec();
    forged.extend_from_slice(&encode_signature_footer(
        &ml_dsa_checkpoint_footer(&good[start..end], &stranger).unwrap(),
    ));
    refused(
        Fixture::with(&forged).restore(node_keys(&ed, k.ml.verifying_key())),
        "attacker footer",
    );

    // Past the cutover, an unavailable ML-DSA-65 key is a refusal, not a skip.
    let ed_only = NodeChainKeys {
        ed25519: Some(&ed),
        ml_dsa_65: None,
    };
    refused(
        Fixture::with(&good).restore(ed_only),
        "no node ML-DSA-65 key",
    );
}

#[test]
fn a_stripped_ml_dsa_footer_is_refused_after_the_cutover() {
    let k = Keys::new();
    let good = chain_bytes(&k, "boot.ready", true);
    let (_, end) = checkpoint_bounds(&good);
    let stripped = &good[..end + SignatureFooter::compute_footer_length(64) as usize];
    refused(
        Fixture::with(stripped).restore(node_keys(&k.ed_vk(), k.ml.verifying_key())),
        "stripped",
    );
}

#[test]
fn a_rewritten_pre_cutover_chain_is_refused_while_a_cutover_record_exists() {
    let k = Keys::new();
    let dual = chain_bytes(&k, "boot.ready", true);
    // A valid, node-signed legacy file: the history from before the cutover.
    let f = Fixture::with(&chain_bytes(&k, "boot.ready", false));
    f.record(&dual);
    refused(
        f.restore(node_keys(&k.ed_vk(), k.ml.verifying_key())),
        "rewritten history",
    );

    // An unparseable record is not "no record".
    std::fs::write(crate::chain_pq::cutover_record_path_for(&f.path), b"{").unwrap();
    refused(
        f.restore(node_keys(&k.ed_vk(), k.ml.verifying_key())),
        "corrupt record",
    );
    let c = Cutover {
        chain_id: 0,
        sequence: 1,
        hash: "00".into(),
    };
    write_cutover_record(&f.path, &c).unwrap();
    std::fs::write(&f.path, b"not an rvf chain").unwrap();
    refused(
        f.restore(node_keys(&k.ed_vk(), k.ml.verifying_key())),
        "garbage with record",
    );
}

#[test]
fn an_unparseable_pre_cutover_file_is_unreadable_not_refused() {
    let k = Keys::new();
    let f = Fixture::with(b"not an rvf chain");
    let r = f.restore(node_keys(&k.ed_vk(), k.ml.verifying_key()));
    assert!(matches!(r, Err(RestoreError::Unreadable(_))), "{r:?}");
}

#[test]
fn past_the_cutover_only_a_post_quantum_verdict_is_accepted() {
    use weftos_pq_sign::RejectReason;
    for status in [
        PqStatus::LegacyPlaceholder,
        PqStatus::Absent,
        PqStatus::NotChecked,
    ] {
        assert!(
            accept(Verdict::Valid(status), true).is_err(),
            "{status:?} past cutover"
        );
        assert_eq!(
            accept(Verdict::Valid(status), false),
            Ok(RestoredCheckpoint::Legacy(status))
        );
    }
    for reason in [
        RejectReason::Ed25519,
        RejectReason::MlDsa65,
        RejectReason::Downgrade,
    ] {
        assert!(
            accept(Verdict::Rejected(reason), true).is_err(),
            "{reason:?} past cutover"
        );
        assert!(
            accept(Verdict::Rejected(reason), false).is_err(),
            "{reason:?} before cutover"
        );
    }
    assert_eq!(
        accept(Verdict::Valid(PqStatus::Verified), true),
        Ok(RestoredCheckpoint::PostQuantum)
    );
}
