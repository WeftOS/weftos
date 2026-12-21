//! Tests for [`super`]: every path is injected under a temp dir (the run's
//! `TMPDIR`), never the real runtime directory or the owner identity.

use std::collections::BTreeMap;

use clawft_kernel::key_rotation::build_key_rotation_payload;
use weftos_pq_sign::keyfile;

use super::*;

const NOW: u64 = 1_800_000_000;
const GRACE: u64 = 86_400;

fn ml(n: u8) -> mldsa65::SigningKey {
    mldsa65::SigningKey::from_seed(&[n; 32])
}

struct Env {
    _tmp: tempfile::TempDir,
    paths: NodePaths,
}

fn env(pq: Option<u8>) -> Env {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("runtime");
    std::fs::create_dir_all(dir.join("chain")).unwrap();
    let paths = NodePaths { node_key: dir.join("node.key"), export: dir.join("chain").join("local.jsonl") };
    write_seed(&paths.node_key, &[1u8; 32]).unwrap();
    if let Some(n) = pq {
        keyfile::save_new(&pq_key_path_for(&paths.node_key), &ml(n)).unwrap();
    }
    Env { _tmp: tmp, paths }
}

fn snapshot(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn walk(dir: &Path, root: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            let rel = p.strip_prefix(root).unwrap().to_path_buf();
            if p.is_dir() {
                out.insert(rel, Vec::new());
                walk(&p, root, out);
            } else {
                out.insert(rel, std::fs::read(&p).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

fn cut(e: &Env, confirm: Confirm) -> Result<NodeOutcome, NodeCutoverError> {
    cutover_node_key(&e.paths, confirm, GRACE, NOW)
}

#[test]
fn a_dry_run_names_what_it_would_sign_and_touches_nothing() {
    let e = env(Some(7));
    let before = snapshot(e._tmp.path());
    let NodeOutcome::WouldCutOver(plan) = cut(&e, Confirm::DryRun).unwrap() else { panic!("expected a plan") };
    assert_eq!(plan.old_node_id, node_id_from_pubkey(&pk_of(&[1u8; 32])));
    assert_eq!((plan.rotated_at_unix, plan.grace_period_secs), (NOW, GRACE));
    assert_eq!(plan.mldsa65_fingerprint, mldsa65_fingerprint(ml(7).verifying_key()));
    assert_eq!(plan.mldsa65_key_file, pq_key_path_for(&e.paths.node_key));
    assert_eq!(plan.export, e.paths.export);
    assert_eq!(snapshot(e._tmp.path()), before, "a dry run writes, moves and creates nothing");
    assert!(!e.paths.export.exists());
}

#[test]
fn it_refuses_without_the_ml_dsa_key_and_never_generates_one() {
    let e = env(None);
    let before = snapshot(e._tmp.path());
    for confirm in [Confirm::DryRun, Confirm::Yes] {
        let err = cut(&e, confirm).unwrap_err();
        assert!(matches!(err, NodeCutoverError::NoPqKey(_)), "{confirm:?}: {err}");
    }
    assert_eq!(snapshot(e._tmp.path()), before);
    assert!(!pq_key_path_for(&e.paths.node_key).exists());

    // No node key either: a cutover never invents an identity.
    std::fs::remove_file(&e.paths.node_key).unwrap();
    assert!(matches!(cut(&e, Confirm::Yes), Err(NodeCutoverError::NoNodeKey(_))));
}

#[test]
fn the_event_verifies_and_after_it_an_ed25519_only_rotation_is_a_downgrade() {
    let e = env(Some(7));
    refuse_if_cut_over(&e.paths.export).expect("nothing recorded yet");
    let NodeOutcome::CutOver { old_node_id, new_node_id, retired, .. } = cut(&e, Confirm::Yes).unwrap() else { panic!("expected the cutover") };
    assert_eq!(read_seed(&retired.unwrap()).unwrap(), [1u8; 32]);
    let new_seed = read_seed(&e.paths.node_key).unwrap();
    assert_ne!(new_seed, [1u8; 32]);
    assert_eq!(new_node_id, node_id_from_pubkey(&pk_of(&new_seed)));

    // A peer that trusted the old key accepts the event as the cutover and pins the held key.
    let payloads = rotation_payloads(&e.paths.export).unwrap();
    assert_eq!(payloads.len(), 1);
    let handover = payloads[0].pq.clone().expect("a PQ payload");
    assert!(handover.old_mldsa65_signature_hex.is_none(), "the cutover has no previous ML-DSA-65 key");
    assert_eq!(handover.verifying_key().unwrap(), *ml(7).verifying_key());
    let chain = ChainManager::load_from_file(&e.paths.export, CHECKPOINT_INTERVAL).unwrap();
    let event = chain.events_range(0, 1).unwrap().into_iter().find(|ev| ev.kind == KIND_KEY_ROTATION).unwrap();
    let peer = KeyRotationVerifier::with_real_clock();
    peer.trust_peer(&old_node_id, pk_of(&[1u8; 32])).unwrap();
    peer.apply_rotation(&old_node_id, &event).unwrap();
    assert_eq!(peer.pq_key(&old_node_id), Some(ml(7).verifying_key().clone()));

    // An Ed25519-only rotation of the new key is refused by that peer, and by the verb's guard.
    let (k2, k3) = (SigningKey::from_bytes(&new_seed), SigningKey::from_bytes(&[3u8; 32]));
    let classic = build_key_rotation_payload(&k2, &k3, GRACE, NOW + 60);
    let forged = ChainManager::new(0, CHECKPOINT_INTERVAL).append(SOURCE_IDENTITY, KIND_KEY_ROTATION, Some(serde_json::to_value(&classic).unwrap()));
    assert!(matches!(peer.apply_rotation(&old_node_id, &forged), Err(KeyRotationError::Downgrade)));
    assert!(matches!(refuse_if_cut_over(&e.paths.export), Err(NodeCutoverError::Downgrade)));
}

#[test]
fn running_it_twice_does_not_cut_over_twice() {
    let e = env(Some(7));
    assert!(matches!(cut(&e, Confirm::Yes).unwrap(), NodeOutcome::CutOver { .. }));
    let after_first = snapshot(e._tmp.path());
    for confirm in [Confirm::Yes, Confirm::DryRun] {
        let out = cut(&e, confirm).unwrap();
        let NodeOutcome::AlreadyCutOver { rotated_at_unix, mldsa65_fingerprint: fp, .. } = out else { panic!("{confirm:?}: {out:?}") };
        assert_eq!(rotated_at_unix, NOW);
        assert_eq!(fp, mldsa65_fingerprint(ml(7).verifying_key()));
    }
    assert_eq!(snapshot(e._tmp.path()), after_first, "the second run writes nothing");
    assert_eq!(rotation_payloads(&e.paths.export).unwrap().len(), 1);
}

#[test]
fn an_identity_that_cut_over_refuses_a_different_held_key() {
    let e = env(Some(7));
    cut(&e, Confirm::Yes).unwrap();
    let pq = pq_key_path_for(&e.paths.node_key);
    std::fs::remove_file(&pq).unwrap();
    keyfile::save_new(&pq, &ml(8)).unwrap();
    let snap = snapshot(e._tmp.path());
    assert!(matches!(cut(&e, Confirm::Yes), Err(NodeCutoverError::PqKeyMismatch { .. })));
    assert_eq!(snapshot(e._tmp.path()), snap);
}

#[test]
fn an_existing_export_keeps_its_events_and_an_unreadable_one_refuses() {
    let e = env(Some(7));
    let prior = ChainManager::new(0, CHECKPOINT_INTERVAL);
    prior.append("kernel", "boot", None);
    prior.save_to_file(&e.paths.export).unwrap();
    cut(&e, Confirm::Yes).unwrap();
    let kinds: Vec<String> = std::fs::read_to_string(&e.paths.export)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str::<ChainEvent>(l).unwrap().kind)
        .collect();
    assert!(kinds.contains(&"boot".to_owned()) && kinds.contains(&KIND_KEY_ROTATION.to_owned()), "{kinds:?}");

    let bad = env(Some(7));
    std::fs::write(&bad.paths.export, "not json\n").unwrap();
    let snap = snapshot(bad._tmp.path());
    assert!(matches!(cut(&bad, Confirm::Yes), Err(NodeCutoverError::Export { .. })));
    assert!(matches!(refuse_if_cut_over(&bad.paths.export), Err(NodeCutoverError::Export { .. })), "fail closed");
    assert_eq!(snapshot(bad._tmp.path()), snap);
}

#[test]
fn a_crash_after_the_export_is_saved_is_finished_not_repeated() {
    let e = env(Some(7));
    let NodeOutcome::CutOver { retired, .. } = cut(&e, Confirm::Yes).unwrap() else { panic!() };
    // Crash window: export saved and the new key staged, node.key still the old one.
    std::fs::rename(&e.paths.node_key, next_path(&e.paths.node_key)).unwrap();
    std::fs::rename(retired.unwrap(), &e.paths.node_key).unwrap();
    let new_seed = read_seed(&next_path(&e.paths.node_key)).unwrap();
    let out = cut(&e, Confirm::Yes).unwrap();
    assert!(matches!(out, NodeOutcome::CutOver { .. }), "{out:?}");
    assert_eq!(read_seed(&e.paths.node_key).unwrap(), new_seed);
    assert_eq!(rotation_payloads(&e.paths.export).unwrap().len(), 1, "no second event");
}
