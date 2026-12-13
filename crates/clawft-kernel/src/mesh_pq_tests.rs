//! Tests for the hybrid post-quantum Noise suite: FIPS 203 known answers
//! (NIST ACVP), the psk combiner, and handshakes between suites and
//! policies, including the downgrade cases.

use super::*;
use crate::mesh::MeshTransport;
use crate::mesh_noise::{EncryptedChannel, MeshNoisePq, NoiseChannel, NoiseConfig, NoisePattern};
use crate::mesh_tcp::TcpTransport;

fn unhex(text: &str) -> Vec<u8> {
    assert!(
        text.len().is_multiple_of(2),
        "odd hex length {}",
        text.len()
    );
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).expect("hex digit"))
        .collect()
}

// ── FIPS 203 known answers ──────────────────────────────────────────

#[test]
fn mlkem768_acvp_encapsulation_vectors() {
    let cases: Vec<serde_json::Value> =
        serde_json::from_str(include_str!("../tests/vectors/mlkem768-encap-acvp.json"))
            .expect("fixture parses");
    assert_eq!(cases.len(), 2);
    for case in cases {
        let field = |k: &str| unhex(case[k].as_str().expect("string field"));
        let m: [u8; 32] = field("m").try_into().expect("32-byte m");
        let (ct, shared) = encapsulate_with(&field("ek"), &m).expect("valid ek");
        assert_eq!(ct, field("c"), "ciphertext, tcId {}", case["tcId"]);
        assert_eq!(
            shared.to_vec(),
            field("k"),
            "shared key, tcId {}",
            case["tcId"]
        );
    }
}

#[test]
fn encapsulate_then_decapsulate_agrees() {
    let kem = KemEphemeral::from_seed(&[7; 64]);
    let ek = kem.encapsulation_key();
    assert_eq!(ek.len(), MLKEM768_EK_LEN);
    let (ct, sent) = encapsulate_with(&ek, &[9; 32]).expect("encapsulate");
    assert_eq!(ct.len(), MLKEM768_CT_LEN);
    let got = kem.decapsulate(&ct).expect("decapsulate");
    assert_eq!(*sent, *got);
}

#[test]
fn a_tampered_ciphertext_yields_an_unrelated_secret() {
    let kem = KemEphemeral::from_seed(&[7; 64]);
    let (mut ct, sent) = encapsulate_with(&kem.encapsulation_key(), &[9; 32]).expect("encap");
    ct[10] ^= 1;
    let got = kem
        .decapsulate(&ct)
        .expect("implicit rejection still returns a value");
    assert_ne!(*sent, *got);
}

#[test]
fn malformed_keys_and_ciphertexts_are_refused() {
    assert_eq!(
        encapsulate_with(&[0; 10], &[0; 32]).map(|_| ()),
        Err(PqError::Payload("encapsulation key length"))
    );
    // Coefficients of 0xFFF exceed q = 3329: the FIPS 203 modulus check fails.
    assert_eq!(
        encapsulate_with(&[0xFF; MLKEM768_EK_LEN], &[0; 32]).map(|_| ()),
        Err(PqError::InvalidKey)
    );
    let kem = KemEphemeral::from_seed(&[1; 64]);
    assert!(kem.decapsulate(&[0; 5]).is_err());
}

#[test]
fn fresh_ephemerals_differ() {
    assert_ne!(
        KemEphemeral::generate().encapsulation_key(),
        KemEphemeral::generate().encapsulation_key()
    );
}

#[test]
fn debug_hides_the_key() {
    assert_eq!(
        format!("{:?}", KemEphemeral::from_seed(&[3; 64])),
        "KemEphemeral(..)"
    );
}

// ── psk combiner ────────────────────────────────────────────────────

/// Known answer, computed independently with Python's hmac/hashlib
/// (RFC 5869 HKDF-SHA256): salt = PSK_SALT, ikm = 0x11*32,
/// info = SHA-256(0x22*1184) || SHA-256(0x33*1088), L = 32.
#[test]
fn psk_combiner_known_answer() {
    let psk = psk_from_kem(
        &[0x11; 32],
        &[0x22; MLKEM768_EK_LEN],
        &[0x33; MLKEM768_CT_LEN],
    );
    assert_eq!(
        psk.to_vec(),
        unhex("e7a4c4b2f0232f11cdacc0c4dc2cfeed3dae679e07204f730f1905905269d101")
    );
}

#[test]
fn psk_binds_secret_key_and_ciphertext() {
    let ek = [0x22; MLKEM768_EK_LEN];
    let ct = [0x33; MLKEM768_CT_LEN];
    let base = psk_from_kem(&[0x11; 32], &ek, &ct);
    assert_ne!(*base, *psk_from_kem(&[0x12; 32], &ek, &ct), "secret");
    let mut ek2 = ek;
    ek2[0] ^= 1;
    assert_ne!(*base, *psk_from_kem(&[0x11; 32], &ek2, &ct), "ek");
    let mut ct2 = ct;
    ct2[0] ^= 1;
    assert_ne!(*base, *psk_from_kem(&[0x11; 32], &ek, &ct2), "ct");
}

#[test]
fn payload_framing_round_trips_and_rejects() {
    let ek = vec![5; MLKEM768_EK_LEN];
    assert_eq!(parse_offer(&encode_offer(&ek)).expect("offer"), &ek[..]);
    let ct = vec![6; MLKEM768_CT_LEN];
    assert_eq!(parse_reply(&encode_reply(&ct)).expect("reply"), &ct[..]);
    assert!(parse_offer(&ek).is_err(), "missing tag");
    assert!(parse_offer(&encode_offer(&ek[1..])).is_err(), "short");
    assert!(
        parse_reply(&encode_offer(&ek)).is_err(),
        "an offer is not a reply"
    );
    let mut wrong = encode_offer(&ek);
    wrong[3] = 2;
    assert!(parse_offer(&wrong).is_err(), "other suite version");
}

// ── Wire: the KEM secret changes the traffic keys ───────────────────

/// Run the hybrid handshake in memory with fixed X25519 keys (static and
/// ephemeral) and a chosen ML-KEM randomness `m`, then encrypt one
/// transport message. Returns that ciphertext.
fn fixed_hybrid_session(m: [u8; 32]) -> Vec<u8> {
    let params: snow::params::NoiseParams = HYBRID_NOISE_PARAMS.parse().expect("params");
    let (si, sr, ei, er) = ([1u8; 32], [2u8; 32], [3u8; 32], [4u8; 32]);
    let mut ini = snow::Builder::new(params.clone())
        .local_private_key(&si)
        .expect("key")
        .fixed_ephemeral_key_for_testing_only(&ei)
        .build_initiator()
        .expect("initiator");
    let mut res = snow::Builder::new(params)
        .local_private_key(&sr)
        .expect("key")
        .fixed_ephemeral_key_for_testing_only(&er)
        .build_responder()
        .expect("responder");
    let (mut a, mut b) = (vec![0u8; 65535], vec![0u8; 65535]);
    let kem = KemEphemeral::from_seed(&[8; 64]);
    let ek = kem.encapsulation_key();

    let n = ini.write_message(&encode_offer(&ek), &mut a).expect("msg1");
    let p = res.read_message(&a[..n], &mut b).expect("read1");
    // The same helpers `NoiseChannel::{initiate,respond}` call, so a change to
    // how the psk is derived changes this session too.
    let (ct, psk_r) = responder_psk_with(parse_offer(&b[..p]).expect("offer"), &m).expect("encap");
    res.set_psk(PSK_LOCATION, &psk_r[..]).expect("psk");
    let n = res.write_message(&encode_reply(&ct), &mut a).expect("msg2");
    let p = ini.read_message(&a[..n], &mut b).expect("read2");
    let ct_i = parse_reply(&b[..p]).expect("reply").to_vec();
    let psk_i = initiator_psk(&kem, &ek, &ct_i).expect("decap");
    ini.set_psk(PSK_LOCATION, &psk_i[..]).expect("psk");
    let n = ini.write_message(&[], &mut a).expect("msg3");
    res.read_message(&a[..n], &mut b).expect("read3");

    let mut ini = ini.into_transport_mode().expect("transport");
    let mut res = res.into_transport_mode().expect("transport");
    let n = ini
        .write_message(b"same plaintext", &mut a)
        .expect("encrypt");
    let p = res.read_message(&a[..n], &mut b).expect("decrypt");
    assert_eq!(&b[..p], b"same plaintext");
    a[..n].to_vec()
}

#[test]
fn traffic_keys_change_with_the_kem_secret() {
    // Same X25519 statics and ephemerals; only the ML-KEM randomness differs.
    let one = fixed_hybrid_session([0xA1; 32]);
    let again = fixed_hybrid_session([0xA1; 32]);
    let other = fixed_hybrid_session([0xB2; 32]);
    assert_eq!(one, again, "deterministic with every input fixed");
    assert_ne!(one, other, "the ML-KEM secret reaches the transport keys");
}

#[test]
fn both_sides_derive_the_same_psk_and_it_follows_the_kem_randomness() {
    let kem = KemEphemeral::from_seed(&[8; 64]);
    let ek = kem.encapsulation_key();
    let (ct, psk_r) = responder_psk_with(&ek, &[0xA1; 32]).expect("responder");
    assert_eq!(*initiator_psk(&kem, &ek, &ct).expect("initiator"), *psk_r);
    let (ct2, psk_r2) = responder_psk_with(&ek, &[0xB2; 32]).expect("responder");
    assert_ne!(*psk_r, *psk_r2, "fresh KEM randomness gives a fresh psk");
    assert_ne!(ct, ct2);
    // The production responder path draws its own randomness.
    let (ct3, psk_r3) = responder_psk(&ek).expect("responder");
    assert_eq!(*initiator_psk(&kem, &ek, &ct3).expect("initiator"), *psk_r3);
    assert_ne!(*psk_r3, *psk_r);
}

#[test]
fn a_wrong_kem_secret_fails_the_third_message() {
    let params: snow::params::NoiseParams = HYBRID_NOISE_PARAMS.parse().expect("params");
    let mut ini = snow::Builder::new(params.clone())
        .local_private_key(&[1; 32])
        .expect("key")
        .build_initiator()
        .expect("initiator");
    let mut res = snow::Builder::new(params)
        .local_private_key(&[2; 32])
        .expect("key")
        .build_responder()
        .expect("responder");
    let (mut a, mut b) = (vec![0u8; 65535], vec![0u8; 65535]);
    let kem = KemEphemeral::from_seed(&[8; 64]);
    let ek = kem.encapsulation_key();
    let n = ini.write_message(&encode_offer(&ek), &mut a).expect("msg1");
    res.read_message(&a[..n], &mut b).expect("read1");
    let (ct, ss) = encapsulate_with(&ek, &[5; 32]).expect("encap");
    res.set_psk(PSK_LOCATION, &psk_from_kem(&ss, &ek, &ct)[..])
        .expect("psk");
    let n = res.write_message(&encode_reply(&ct), &mut a).expect("msg2");
    ini.read_message(&a[..n], &mut b).expect("read2");
    // The initiator mixes a psk from a different secret (as if the KEM
    // secret were replaced): the responder cannot read message three.
    ini.set_psk(PSK_LOCATION, &psk_from_kem(&[0; 32], &ek, &ct)[..])
        .expect("psk");
    let n = ini.write_message(&[], &mut a).expect("msg3");
    assert!(res.read_message(&a[..n], &mut b).is_err());
}

// ── Handshakes over TCP ─────────────────────────────────────────────

fn cfg(seed: u8, pq: MeshNoisePq) -> NoiseConfig {
    NoiseConfig {
        pattern: NoisePattern::XX,
        local_private_key: [seed; 32],
        remote_static_key: None,
        pq,
    }
}

async fn listen() -> (Box<dyn crate::mesh::TransportListener>, String) {
    let listener = TcpTransport.listen("127.0.0.1:0").await.expect("listen");
    let addr = listener.local_addr().expect("addr").to_string();
    (listener, addr)
}

/// Dial with `dial`, answer with `answer`; returns both handshake results.
async fn pair(
    dial: MeshNoisePq,
    answer: MeshNoisePq,
) -> (
    Result<NoiseChannel, crate::mesh::MeshError>,
    Result<NoiseChannel, crate::mesh::MeshError>,
) {
    let (mut listener, addr) = listen().await;
    let initiator = tokio::spawn(async move {
        let stream = TcpTransport.connect(&addr).await.expect("connect");
        NoiseChannel::initiate(stream, &cfg(1, dial)).await
    });
    let (stream, _) = listener.accept().await.expect("accept");
    let responder = NoiseChannel::respond(stream, &cfg(2, answer)).await;
    (initiator.await.expect("join"), responder)
}

#[tokio::test]
async fn hybrid_session_between_two_nodes() {
    let (i, r) = pair(MeshNoisePq::Hybrid, MeshNoisePq::Hybrid).await;
    let (mut i, mut r) = (i.expect("initiator"), r.expect("responder"));
    assert!(i.is_post_quantum() && r.is_post_quantum());
    assert_eq!(i.handshake_hash(), r.handshake_hash());
    i.send_encrypted(b"over the hybrid suite")
        .await
        .expect("send");
    assert_eq!(
        r.recv_encrypted().await.expect("recv"),
        b"over the hybrid suite"
    );
    r.send_encrypted(b"and back").await.expect("send");
    assert_eq!(i.recv_encrypted().await.expect("recv"), b"and back");
}

#[tokio::test]
async fn a_classical_policy_node_answers_a_hybrid_dial() {
    let (i, r) = pair(MeshNoisePq::Required, MeshNoisePq::Classical).await;
    assert!(i.expect("initiator").is_post_quantum());
    assert!(r.expect("responder").is_post_quantum());
}

#[tokio::test]
async fn classical_dial_stays_classical_and_is_refused_under_required() {
    let (i, r) = pair(MeshNoisePq::Classical, MeshNoisePq::Hybrid).await;
    assert!(!i.expect("initiator").is_post_quantum());
    assert!(!r.expect("responder").is_post_quantum());

    let (_i, r) = pair(MeshNoisePq::Classical, MeshNoisePq::Required).await;
    let err = r.err().expect("required refuses classical").to_string();
    assert!(err.contains("required"), "{err}");
}

/// A node from before the hybrid suite (or an attacker who strips the
/// offer and answers classically) never gets a hybrid dialer to fall back:
/// the dial fails at message two.
#[tokio::test]
async fn a_hybrid_dial_never_downgrades_to_a_classical_answer() {
    let (mut listener, addr) = listen().await;
    let initiator = tokio::spawn(async move {
        let stream = TcpTransport.connect(&addr).await.expect("connect");
        NoiseChannel::initiate(stream, &cfg(1, MeshNoisePq::Hybrid)).await
    });
    let (mut stream, _) = listener.accept().await.expect("accept");
    // An old responder: classical XX, ignores the first payload.
    let mut old = snow::Builder::new(CLASSICAL_NOISE_PARAMS.parse().expect("params"))
        .local_private_key(&[2; 32])
        .expect("key")
        .build_responder()
        .expect("responder");
    let mut buf = vec![0u8; 65535];
    let msg1 = stream.recv().await.expect("msg1");
    old.read_message(&msg1, &mut buf)
        .expect("old node reads the offer as e + payload");
    let n = old.write_message(&[], &mut buf).expect("msg2");
    stream.send(&buf[..n]).await.expect("send msg2");
    let err = initiator
        .await
        .expect("join")
        .err()
        .expect("downgrade refused");
    assert!(err.to_string().contains("msg 2"), "{err}");
}
