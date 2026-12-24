//! ADR-129 tests for the project chain: what loads before and after the
//! ML-DSA-65 cutover. Every key is a throwaway generated here.
use super::*;
use rvf_crypto::{encode_signature_footer, sign_segment};
use rvf_types::SignatureFooter;
use rvf_wire::{read_segment, writer::calculate_padded_size, writer::write_segment};
use std::path::PathBuf;

/// A unique scratch directory under the system temp dir, removed on drop.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!(
            "wasm-chain-pq-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        fs::create_dir_all(dir.join("chain")).expect("create scratch chain dir");
        Self(dir)
    }

    fn chain(&self) -> PathBuf {
        self.0.join("chain/chain.rvf")
    }

    fn record(&self) -> PathBuf {
        self.0.join("state/chain.pq-cutover")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Keys {
    ed: SigningKey,
    pq: mldsa65::SigningKey,
}

impl Keys {
    fn new() -> Self {
        Self {
            ed: SigningKey::generate(&mut rand::rngs::OsRng),
            pq: mldsa65::SigningKey::generate(),
        }
    }

    fn pq_copy(&self) -> mldsa65::SigningKey {
        mldsa65::SigningKey::from_keypair_bytes(&self.pq.to_keypair_bytes())
            .expect("copy throwaway ML-DSA-65 key")
    }
}

fn chain_paths<'p>(chain: &'p Path, record: &'p Path) -> ChainPaths<'p> {
    ChainPaths { chain, record }
}

/// A genuine pre-cutover project: Ed25519 only, no cutover event.
fn legacy_chain(ed: &SigningKey, value: u64) -> ChainManager {
    let cm = ChainManager::new(0, 100).with_signing_key(ed.clone());
    cm.append(
        "test",
        "legacy",
        Some(serde_json::json!({ "value": value })),
    );
    cm
}

/// Save a dual-signed project chain the way the guest does, which writes
/// both cutover records.
fn save_v2(p: ChainPaths<'_>, k: &Keys) -> ChainManager {
    let mut cm = ChainManager::new(0, 100).with_signing_key(k.ed.clone());
    cm.set_ml_dsa_key(k.pq_copy());
    cm.append("test", "boot", Some(serde_json::json!({ "value": 1 })));
    save_chain_at(p, &cm).expect("dual-signed save");
    cm
}

/// Offset of the checkpoint segment (ExoChain subtype 0x41).
fn checkpoint_at(bytes: &[u8]) -> usize {
    let mut at = 0;
    loop {
        let (h, p) = read_segment(&bytes[at..]).expect("segment before checkpoint");
        if p[5] == 0x41 {
            return at;
        }
        at += calculate_padded_size(rvf_types::SEGMENT_HEADER_SIZE, h.payload_length as usize);
    }
}

/// What an attacker who can forge Ed25519 but not ML-DSA-65 makes of a v2
/// file: the same history, the suite tag dropped from the checkpoint, and
/// the checkpoint re-signed with Ed25519 alone.
fn resign_without_pq(bytes: &[u8], ed: &SigningKey) -> Vec<u8> {
    let cp = checkpoint_at(bytes);
    let (h, payload) = read_segment(&bytes[cp..]).expect("checkpoint segment");
    let (exo, cbor) = payload.split_at(64);
    let mut body: serde_json::Value = ciborium::from_reader(cbor).expect("checkpoint CBOR");
    body.as_object_mut()
        .expect("checkpoint map")
        .remove(chain_pq::CHECKPOINT_SIG_SUITE_KEY);
    let mut seg_payload = exo.to_vec();
    ciborium::into_writer(&body, &mut seg_payload).expect("encode checkpoint");
    let seg = write_segment(
        h.seg_type,
        &seg_payload,
        rvf_types::SegmentFlags::empty(),
        h.segment_id,
    );
    let (nh, np) = read_segment(&seg).expect("re-read checkpoint");
    let mut out = bytes[..cp].to_vec();
    out.extend_from_slice(&seg);
    out.extend_from_slice(&encode_signature_footer(&sign_segment(&nh, np, ed)));
    out
}

fn ml_footer_len() -> usize {
    SignatureFooter::compute_footer_length(mldsa65::SIGNATURE_LEN as u16) as usize
}

fn gate(bytes: &[u8], p: ChainPaths<'_>, k: &Keys) -> Result<()> {
    check_pq_checkpoint(bytes, p, &k.ed.verifying_key(), k.pq.verifying_key())
}

#[test]
fn genuine_pre_cutover_legacy_chain_loads_and_cuts_over_on_save() {
    let s = Scratch::new();
    let (c, r) = (s.chain(), s.record());
    let p = chain_paths(&c, &r);
    let k = Keys::new();
    legacy_chain(&k.ed, 1).save_to_rvf(&c).unwrap();
    let bytes = fs::read(&c).unwrap();
    gate(&bytes, p, &k).expect("a pre-cutover legacy checkpoint loads");
    let cm = load_chain_at(p, &k.ed, k.pq_copy()).expect("legacy project restores");
    // Its first save under the guest dual-signs and records the cutover in both places.
    save_chain_at(p, &cm).unwrap();
    let beside = chain_pq::read_cutover_record(&c)
        .unwrap()
        .expect("record beside the chain");
    assert_eq!(read_guest_record(&r).unwrap(), Some(beside));
    load_chain_at(p, &k.ed, k.pq_copy()).expect("the cut-over project restores");
}

#[test]
fn valid_v2_chain_is_accepted() {
    let s = Scratch::new();
    let (c, r) = (s.chain(), s.record());
    let p = chain_paths(&c, &r);
    let k = Keys::new();
    save_v2(p, &k);
    let bytes = fs::read(&c).unwrap();
    assert_eq!(
        chain_pq::verify_checkpoint(&bytes, &k.ed.verifying_key(), k.pq.verifying_key()).unwrap(),
        Verdict::Valid(PqStatus::Verified)
    );
    gate(&bytes, p, &k).expect("valid v2 passes the gate");
    let cm = load_chain_at(p, &k.ed, k.pq_copy()).expect("valid v2 restores");
    assert!(cm.verify_integrity().valid);
}

#[test]
fn legacy_checkpoint_after_cutover_is_refused() {
    let s = Scratch::new();
    let (c, r) = (s.chain(), s.record());
    let p = chain_paths(&c, &r);
    let k = Keys::new();
    save_v2(p, &k);
    let attack = resign_without_pq(&fs::read(&c).unwrap(), &k.ed);
    fs::write(&c, &attack).unwrap();
    assert!(
        gate(&attack, p, &k).is_err(),
        "legacy checkpoint over a cut-over history"
    );
    assert!(load_chain_at(p, &k.ed, k.pq_copy()).is_err());
}

#[test]
fn rewritten_pre_cutover_chain_is_refused_while_a_record_exists() {
    let k = Keys::new();
    // Each record alone must be enough: the one beside the chain, and the
    // guest's own outside the chain directory.
    for keep in ["both", "beside", "guest"] {
        let s = Scratch::new();
        let (c, r) = (s.chain(), s.record());
        let p = chain_paths(&c, &r);
        save_v2(p, &k);
        match keep {
            "beside" => fs::remove_file(&r).unwrap(),
            "guest" => fs::remove_file(chain_pq::cutover_record_path_for(&c)).unwrap(),
            _ => {}
        }
        // A whole-file forgery from before the cutover: no cutover event,
        // Ed25519 only, with the attacker holding (or forging) Ed25519.
        legacy_chain(&k.ed, 2).save_to_rvf(&c).unwrap();
        let attack = fs::read(&c).unwrap();
        assert!(chain_pq::cutover_in_file(&attack).unwrap().is_none());
        assert!(
            gate(&attack, p, &k).is_err(),
            "rewritten history passed the gate, record kept: {keep}"
        );
        assert!(
            load_chain_at(p, &k.ed, k.pq_copy()).is_err(),
            "restored, record kept: {keep}"
        );
    }
}

#[test]
fn stripped_pq_half_is_refused() {
    let s = Scratch::new();
    let (c, r) = (s.chain(), s.record());
    let p = chain_paths(&c, &r);
    let k = Keys::new();
    save_v2(p, &k);
    let bytes = fs::read(&c).unwrap();
    let stripped = &bytes[..bytes.len() - ml_footer_len()];
    fs::write(&c, stripped).unwrap();
    assert!(
        gate(stripped, p, &k).is_err(),
        "v2 checkpoint without its ML-DSA-65 footer"
    );
    assert!(load_chain_at(p, &k.ed, k.pq_copy()).is_err());
}

#[test]
fn forged_ml_dsa_is_refused() {
    let s = Scratch::new();
    let (c, r) = (s.chain(), s.record());
    let p = chain_paths(&c, &r);
    let k = Keys::new();
    save_v2(p, &k);
    // A complete v2 file signed with Ed25519 and an attacker's ML-DSA-65 key.
    let mut forged = ChainManager::new(0, 100).with_signing_key(k.ed.clone());
    forged.set_ml_dsa_key(mldsa65::SigningKey::generate());
    forged.append("test", "boot", Some(serde_json::json!({ "value": 9 })));
    forged.save_to_rvf(&c).unwrap();
    let attack = fs::read(&c).unwrap();
    assert_eq!(
        chain_pq::verify_checkpoint(&attack, &k.ed.verifying_key(), k.pq.verifying_key()).unwrap(),
        Verdict::Rejected(weftos_pq_sign::RejectReason::MlDsa65)
    );
    assert!(
        gate(&attack, p, &k).is_err(),
        "v2 signed by a key that is not the project's"
    );
    assert!(load_chain_at(p, &k.ed, k.pq_copy()).is_err());
    // A flipped byte inside the project's own ML-DSA-65 signature. A fresh
    // project: a second save_v2 here would carry a different cutover event.
    let s2 = Scratch::new();
    let (c2, r2) = (s2.chain(), s2.record());
    let p = chain_paths(&c2, &r2);
    save_v2(p, &k);
    let mut bytes = fs::read(&c2).unwrap();
    let at = bytes.len() - ml_footer_len() + 8;
    bytes[at] ^= 1;
    assert!(
        gate(&bytes, p, &k).is_err(),
        "corrupted ML-DSA-65 signature"
    );
}

#[test]
fn tampered_checkpoint_payload_is_refused() {
    let s = Scratch::new();
    let (c, r) = (s.chain(), s.record());
    let p = chain_paths(&c, &r);
    let k = Keys::new();
    save_v2(p, &k);
    let mut bytes = fs::read(&c).unwrap();
    let cp = checkpoint_at(&bytes);
    // Last byte of the checkpoint's CBOR body, inside the signed segment.
    let (h, _) = read_segment(&bytes[cp..]).unwrap();
    let at = cp + rvf_types::SEGMENT_HEADER_SIZE + h.payload_length as usize - 1;
    bytes[at] ^= 1;
    assert!(gate(&bytes, p, &k).is_err());
}

#[test]
fn missing_chain_after_cutover_is_refused() {
    let s = Scratch::new();
    let (c, r) = (s.chain(), s.record());
    let p = chain_paths(&c, &r);
    let k = Keys::new();
    save_v2(p, &k);
    fs::remove_file(&c).unwrap();
    assert!(
        load_chain_at(p, &k.ed, k.pq_copy()).is_err(),
        "empty restart after cutover"
    );
    // A brand-new project, with no record, still starts empty.
    let fresh = Scratch::new();
    let (fc, fr) = (fresh.chain(), fresh.record());
    load_chain_at(chain_paths(&fc, &fr), &k.ed, k.pq_copy()).expect("new project");
}

#[test]
fn corrupt_guest_record_fails_closed() {
    let s = Scratch::new();
    let (c, r) = (s.chain(), s.record());
    let p = chain_paths(&c, &r);
    let k = Keys::new();
    legacy_chain(&k.ed, 1).save_to_rvf(&c).unwrap();
    fs::create_dir_all(r.parent().unwrap()).unwrap();
    fs::write(&r, b"not json").unwrap();
    assert!(load_chain_at(p, &k.ed, k.pq_copy()).is_err());
}

#[test]
fn retained_signed_footer_cannot_authenticate_rewritten_events() {
    // Real chain serialization: both event histories are internally valid.
    let s = Scratch::new();
    let (c, r) = (s.chain(), s.record());
    let p = chain_paths(&c, &r);
    let k = Keys::new();
    let original = legacy_chain(&k.ed, 1);
    original.save_to_rvf(&c).unwrap();
    let good = fs::read(&c).unwrap();
    verify_restored(&good, p, &k.ed, k.pq.verifying_key(), &original).unwrap();
    let forged = ChainManager::new(0, 100); // attacker has no signing key
    forged.append("test", "forged", Some(serde_json::json!({ "value": 2 })));
    forged.save_to_rvf(&c).unwrap();
    let bad = fs::read(&c).unwrap();
    let mut attack = bad[..checkpoint_at(&bad)].to_vec();
    attack.extend_from_slice(&good[checkpoint_at(&good)..]);
    fs::write(&c, &attack).unwrap();
    assert!(ChainManager::verify_rvf_signature(&c, &k.ed.verifying_key()).unwrap());
    // The loader ties the checkpoint to its events; the guest's own check
    // refuses the file as well.
    let refused = ChainManager::load_from_rvf(&c, 100).map(|_| ()).unwrap_err();
    assert!(refused.to_string().contains("checkpoint does not match"), "{refused}");
    assert!(verify_restored(&attack, p, &k.ed, k.pq.verifying_key(), &forged).is_err());
}

#[test]
fn save_refuses_a_guest_record_naming_another_cutover() {
    let s = Scratch::new();
    let (c, r) = (s.chain(), s.record());
    let p = chain_paths(&c, &r);
    let k = Keys::new();
    let cm = save_v2(p, &k);
    let mut held = read_guest_record(&r)
        .unwrap()
        .expect("guest record after save");
    held.hash = "00".repeat(32);
    fs::write(&r, serde_json::to_vec(&held).unwrap()).unwrap();
    assert!(
        save_chain_at(p, &cm).is_err(),
        "a moved cutover was overwritten"
    );
    assert_eq!(
        read_guest_record(&r).unwrap(),
        Some(held),
        "guest record changed"
    );
}
