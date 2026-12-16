//! The router leaf against an in-process parent that speaks the ADR-103
//! leaf protocol (discovery datagram, WLF1 frames, signed WLA1 ACKs).

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, UdpSocket};
use std::path::PathBuf;
use std::time::Duration;

use ed25519_dalek::SigningKey;
use weftos_leaf_types::link::{LeafCertificate, ParentAdvertisement, PublishAck, SignedPublish, ACK_MAGIC, FRAME_MAGIC};
use weftos_router_leaf::identity::{unix_now, Identity};
use weftos_router_leaf::journal::{Enqueued, Journal};
use weftos_router_leaf::{envelope, link};

const SCOPE: &str = "user:0123456789abcdef0123456789abcdef";

struct Keys {
    parent: SigningKey,
    mesh: SigningKey,
}

fn keys() -> Keys {
    Keys { parent: SigningKey::from_bytes(&[3; 32]), mesh: SigningKey::from_bytes(&[5; 32]) }
}

fn identity(k: &Keys) -> Identity {
    let leaf = SigningKey::from_bytes(&[11; 32]);
    let now = unix_now();
    let cert = LeafCertificate::issue(&k.parent, SCOPE.into(), k.mesh.verifying_key().to_bytes(),
        leaf.verifying_key().to_bytes(), 9, now - 60, now + 3600, vec!["input.publish".into()]).unwrap();
    Identity::from_parts(leaf, cert, now).unwrap()
}

fn temp_journal(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("weftos-router-leaf-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir.join("journal.cbor")
}

/// Answer one probe with an advertisement for `endpoint`, signed by `signer`.
fn discovery_responder(signer: SigningKey, endpoint: SocketAddr) -> SocketAddr {
    let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
    let addr = sock.local_addr().unwrap();
    std::thread::spawn(move || {
        let mut buf = [0u8; 64];
        let (n, peer) = sock.recv_from(&mut buf).unwrap();
        assert_eq!(n, 52);
        assert_eq!(&buf[..4], b"WLD1");
        let mut nonce = [0u8; 16];
        nonce.copy_from_slice(&buf[36..52]);
        let ad = ParentAdvertisement::sign(&signer, SCOPE.into(), endpoint.to_string(), unix_now() + 30, nonce);
        sock.send_to(&weftos_leaf_types::encode(&ad).unwrap(), peer).unwrap();
    });
    addr
}

/// Accept one connection; ACK `count` frames with `ack_key`, checking the
/// sequence runs `first..` and every frame verifies against the parent key.
fn fake_parent(k: &Keys, ack_key: SigningKey, first: u64, count: usize) -> (SocketAddr, std::thread::JoinHandle<Vec<SignedPublish>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let pinned = k.parent.verifying_key().to_bytes();
    let handle = std::thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        let mut got = Vec::new();
        for i in 0..count {
            let mut len = [0u8; 4];
            s.read_exact(&mut len).unwrap();
            let mut buf = vec![0u8; u32::from_be_bytes(len) as usize];
            s.read_exact(&mut buf).unwrap();
            assert!(buf.starts_with(FRAME_MAGIC));
            let frame: SignedPublish = weftos_leaf_types::decode(&buf[FRAME_MAGIC.len()..]).unwrap();
            frame.verify(&pinned, unix_now()).unwrap();
            assert_eq!(frame.seq, first + i as u64);
            let mut wire = ACK_MAGIC.to_vec();
            wire.extend_from_slice(&weftos_leaf_types::encode(&PublishAck::sign(&ack_key, &frame)).unwrap());
            s.write_all(&(wire.len() as u32).to_be_bytes()).unwrap();
            s.write_all(&wire).unwrap();
            got.push(frame);
        }
        got
    });
    (addr, handle)
}

fn enqueue_one(journal: &mut Journal, id: &Identity, n: u64) {
    let leaf_id = id.leaf_id();
    let topic = envelope::input_topic(&leaf_id);
    let payload = envelope::publish(&leaf_id, &topic, journal.queue.next_seq, unix_now(), &serde_json::json!({"n": n}));
    assert!(matches!(journal.enqueue(id, topic, payload).unwrap(), Enqueued::Stored(_)));
}

#[test]
fn discovers_the_pinned_parent_and_drains_the_journal_in_order() {
    let k = keys();
    let id = identity(&k);
    let (tcp, parent) = fake_parent(&k, k.mesh.clone(), 1, 2);
    let udp = discovery_responder(k.mesh.clone(), tcp);
    let d = link::discover(Some(&id), &[udp], Duration::from_secs(2)).unwrap();
    assert_eq!(d.endpoint, Some(tcp));

    let path = temp_journal("drain");
    let mut journal = Journal::open(&path, &id).unwrap();
    enqueue_one(&mut journal, &id, 1);
    enqueue_one(&mut journal, &id, 2);
    assert_eq!(link::replay(&mut journal, tcp, Duration::from_secs(2)).unwrap(), 2);
    let frames = parent.join().unwrap();
    let body: serde_json::Value = serde_json::from_slice(&frames[0].payload).unwrap();
    assert_eq!(body["source_node"], id.leaf_id());
    assert_eq!(frames[0].target, envelope::input_topic(&id.leaf_id()));

    // The empty journal still remembers the next sequence across a restart.
    let reopened = Journal::open(&path, &id).unwrap();
    assert!(reopened.queue.pending.is_empty());
    assert_eq!(reopened.queue.next_seq, 3);
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

#[test]
fn an_advertisement_from_another_key_is_not_a_parent() {
    let k = keys();
    let id = identity(&k);
    let udp = discovery_responder(SigningKey::from_bytes(&[99; 32]), "127.0.0.1:1".parse().unwrap());
    let d = link::discover(Some(&id), &[udp], Duration::from_millis(800)).unwrap();
    assert_eq!(d.endpoint, None);
    assert_eq!(d.rejected.len(), 1);
}

#[test]
fn a_forged_ack_keeps_the_frame_journaled() {
    let k = keys();
    let id = identity(&k);
    let (tcp, parent) = fake_parent(&k, SigningKey::from_bytes(&[42; 32]), 1, 1);
    let path = temp_journal("forged");
    let mut journal = Journal::open(&path, &id).unwrap();
    enqueue_one(&mut journal, &id, 1);
    let err = link::replay(&mut journal, tcp, Duration::from_secs(2)).unwrap_err();
    assert!(err.contains("ACK rejected"), "{err}");
    parent.join().unwrap();
    let reopened = Journal::open(&path, &id).unwrap();
    assert_eq!(reopened.queue.pending.len(), 1);
    assert_eq!(reopened.queue.oldest().unwrap().seq, 1);
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

#[test]
fn a_key_that_does_not_match_the_certificate_is_refused() {
    let k = keys();
    let id = identity(&k);
    let other = SigningKey::from_bytes(&[12; 32]);
    assert!(Identity::from_parts(other, id.cert.clone(), unix_now()).is_err());
}
