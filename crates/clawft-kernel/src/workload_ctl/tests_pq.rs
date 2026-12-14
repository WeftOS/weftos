//! `kernel.mesh.noise_pq = "required"` on the workload-host listener and
//! connector: classical Noise is refused, the hybrid suite is served.

use ed25519_dalek::SigningKey;

use super::test_support::*;
use super::transport::{CtlConnector, MAX_SESSIONS, MeshConnector, listen_tcp, serve_listener_pq};
use crate::mesh_noise::MeshNoisePq;

async fn serve(noise: bool, pq: MeshNoisePq) -> (String, tokio::task::JoinHandle<()>) {
    let ctl = SigningKey::from_bytes(&[93; 32]);
    let host = host_node(94, board_caps("pi5"), true, &ctl);
    let listener = listen_tcp("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let svc = host.svc.clone();
    let task = tokio::spawn(async move {
        let _keep = host;
        let _ = serve_listener_pq(listener, svc, noise, MAX_SESSIONS, pq).await;
    });
    (addr, task)
}

#[tokio::test]
async fn a_required_listener_refuses_a_classical_dial_and_serves_a_hybrid_one() {
    let (addr, server) = serve(true, MeshNoisePq::Required).await;

    let classical = MeshConnector::new(true);
    assert!(
        classical.connect(&addr).await.is_err(),
        "a classical Noise dial must be refused under noise_pq = required"
    );
    let hybrid = MeshConnector::new(true).with_noise_pq(MeshNoisePq::Hybrid);
    assert!(
        hybrid.connect(&addr).await.is_ok(),
        "a hybrid dial is served"
    );
    let required = MeshConnector::new(true).with_noise_pq(MeshNoisePq::Required);
    assert!(required.connect(&addr).await.is_ok());
    server.abort();
}

#[tokio::test]
async fn a_classical_policy_listener_still_answers_both_suites() {
    let (addr, server) = serve(true, MeshNoisePq::Classical).await;
    assert!(MeshConnector::new(true).connect(&addr).await.is_ok());
    let hybrid = MeshConnector::new(true).with_noise_pq(MeshNoisePq::Hybrid);
    assert!(hybrid.connect(&addr).await.is_ok());
    server.abort();
}

#[tokio::test]
async fn required_does_not_boot_a_plaintext_listener() {
    let ctl = SigningKey::from_bytes(&[95; 32]);
    let host = host_node(96, board_caps("pi5"), true, &ctl);
    let listener = listen_tcp("127.0.0.1:0").await.unwrap();
    let err = serve_listener_pq(
        listener,
        host.svc.clone(),
        false,
        MAX_SESSIONS,
        MeshNoisePq::Required,
    )
    .await
    .expect_err("plaintext under required is refused at start");
    assert!(err.to_string().contains("noise_pq"), "{err}");
}
