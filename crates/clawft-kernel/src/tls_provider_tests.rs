//! The provider offers and negotiates X25519MLKEM768 (card ad937cd5).

use super::*;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName};
use rustls::{ClientConfig, ClientConnection, RootCertStore, ServerConfig, ServerConnection};

const NAME: &str = "pq.test";

fn server_config() -> (ServerConfig, CertificateDer<'static>) {
    let kp = rcgen::KeyPair::generate().expect("key pair");
    let cert = rcgen::CertificateParams::new(vec![NAME.into()])
        .expect("params")
        .self_signed(&kp)
        .expect("self-signed cert");
    let der = cert.der().clone();
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(kp.serialize_der()));
    let cfg = ServerConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .expect("protocol versions")
        .with_no_client_auth()
        .with_single_cert(vec![der.clone()], key)
        .expect("server cert");
    (cfg, der)
}

/// Run a full in-memory TLS 1.3 handshake and return the negotiated group.
fn handshake(client_provider: Arc<CryptoProvider>) -> NamedGroup {
    let (server_cfg, der) = server_config();
    let mut roots = RootCertStore::empty();
    roots.add(der).expect("root");
    let client_cfg = ClientConfig::builder_with_provider(client_provider)
        .with_safe_default_protocol_versions()
        .expect("protocol versions")
        .with_root_certificates(roots)
        .with_no_client_auth();
    let name = ServerName::try_from(NAME).expect("server name");
    let mut client = ClientConnection::new(Arc::new(client_cfg), name).expect("client");
    let mut server = ServerConnection::new(Arc::new(server_cfg)).expect("server");
    for _ in 0..16 {
        if !client.is_handshaking() && !server.is_handshaking() {
            break;
        }
        let mut wire = Vec::new();
        client.write_tls(&mut wire).expect("client write");
        server.read_tls(&mut wire.as_slice()).expect("server read");
        server.process_new_packets().expect("server process");
        let mut wire = Vec::new();
        server.write_tls(&mut wire).expect("server write");
        client.read_tls(&mut wire.as_slice()).expect("client read");
        client.process_new_packets().expect("client process");
    }
    assert!(!client.is_handshaking(), "handshake did not complete");
    client.negotiated_key_exchange_group().expect("a group was negotiated").name()
}

#[test]
fn the_provider_offers_the_hybrid_group_first() {
    let p = provider();
    assert_eq!(p.kx_groups.first().map(|g| g.name()), Some(PQ_GROUP));
    assert!(offers_pq(&p));
}

#[test]
fn a_handshake_negotiates_x25519mlkem768() {
    let group = handshake(provider());
    eprintln!("negotiated key exchange group: {group:?}");
    assert_eq!(group, PQ_GROUP);
}

#[test]
fn a_classical_peer_still_gets_x25519() {
    let mut classical = rustls::crypto::aws_lc_rs::default_provider();
    classical.kx_groups.retain(|g| g.name() != PQ_GROUP);
    assert!(!offers_pq(&classical));
    assert_eq!(handshake(Arc::new(classical)), NamedGroup::X25519);
}

#[test]
fn the_process_default_offers_the_hybrid_group() {
    assert!(install_process_default());
}

/// Live probe against a public PQ-capable endpoint (needs the network).
/// Run with `--ignored`; prints the negotiated group.
#[test]
#[ignore = "network"]
fn a_live_pq_endpoint_negotiates_x25519mlkem768() {
    use std::io::{Read, Write};
    use std::net::TcpStream;

    #[derive(Debug)]
    struct AnyCert(Arc<CryptoProvider>);
    impl rustls::client::danger::ServerCertVerifier for AnyCert {
        fn verify_server_cert(
            &self,
            _: &CertificateDer<'_>,
            _: &[CertificateDer<'_>],
            _: &ServerName<'_>,
            _: &[u8],
            _: rustls::pki_types::UnixTime,
        ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
            Ok(rustls::client::danger::ServerCertVerified::assertion())
        }
        fn verify_tls12_signature(
            &self,
            m: &[u8],
            c: &CertificateDer<'_>,
            d: &rustls::DigitallySignedStruct,
        ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
            rustls::crypto::verify_tls12_signature(m, c, d, &self.0.signature_verification_algorithms)
        }
        fn verify_tls13_signature(
            &self,
            m: &[u8],
            c: &CertificateDer<'_>,
            d: &rustls::DigitallySignedStruct,
        ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
            rustls::crypto::verify_tls13_signature(m, c, d, &self.0.signature_verification_algorithms)
        }
        fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
            self.0.signature_verification_algorithms.supported_schemes()
        }
    }

    let host = "pq.cloudflareresearch.com";
    let cfg = ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .expect("protocol versions")
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AnyCert(provider())))
        .with_no_client_auth();
    let mut conn = ClientConnection::new(Arc::new(cfg), ServerName::try_from(host).expect("name")).expect("client");
    let mut sock = TcpStream::connect((host, 443)).expect("connect");
    let mut tls = rustls::Stream::new(&mut conn, &mut sock);
    tls.write_all(format!("HEAD / HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n").as_bytes())
        .expect("request");
    let mut first = [0u8; 16];
    let _ = tls.read(&mut first);
    let group = conn.negotiated_key_exchange_group().expect("negotiated").name();
    eprintln!("{host}: negotiated key exchange group {group:?}");
    assert_eq!(group, PQ_GROUP);
}
