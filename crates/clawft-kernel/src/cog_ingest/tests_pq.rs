//! `kernel.mesh.noise_pq = "required"` on the cog-store owner listener and
//! connector: classical Noise is refused, the hybrid suite is served.

use std::sync::Arc;

use super::owner::serve_listener_pq;
use super::tests::*;
use super::*;
use crate::mesh::MeshTransport;
use crate::mesh_noise::MeshNoisePq;
use crate::workload_ctl::transport::CtlConnector;

async fn serve(noise: bool, pq: MeshNoisePq) -> (String, tokio::task::JoinHandle<()>) {
    let dir: Arc<dyn StoreDirectory> = Arc::new(StaticDirectory::new().with_fallback(mem()));
    let svc = Arc::new(StoreOwnerService::new(
        key(31),
        Arc::new(KeyPolicy::new()),
        dir,
    ));
    let listener = crate::mesh_tcp::TcpTransport
        .listen("127.0.0.1:0")
        .await
        .unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let task = tokio::spawn(async move {
        let _ = serve_listener_pq(listener, svc, noise, pq).await;
    });
    (addr, task)
}

#[tokio::test]
async fn a_required_owner_listener_refuses_a_classical_dial_and_serves_a_hybrid_one() {
    let (addr, server) = serve(true, MeshNoisePq::Required).await;

    assert!(
        OwnerConnector::new(true).connect(&addr).await.is_err(),
        "a classical Noise dial must be refused under noise_pq = required"
    );
    let hybrid = OwnerConnector::new(true).with_noise_pq(MeshNoisePq::Hybrid);
    assert!(
        hybrid.connect(&addr).await.is_ok(),
        "a hybrid dial is served"
    );
    let required = OwnerConnector::new(true).with_noise_pq(MeshNoisePq::Required);
    assert!(required.connect(&addr).await.is_ok());
    server.abort();
}

#[tokio::test]
async fn a_classical_policy_owner_listener_still_answers_both_suites() {
    let (addr, server) = serve(true, MeshNoisePq::Classical).await;
    assert!(OwnerConnector::new(true).connect(&addr).await.is_ok());
    let hybrid = OwnerConnector::new(true).with_noise_pq(MeshNoisePq::Hybrid);
    assert!(hybrid.connect(&addr).await.is_ok());
    server.abort();
}

#[tokio::test]
async fn required_does_not_serve_a_plaintext_owner_listener() {
    let dir: Arc<dyn StoreDirectory> = Arc::new(StaticDirectory::new().with_fallback(mem()));
    let svc = Arc::new(StoreOwnerService::new(
        key(32),
        Arc::new(KeyPolicy::new()),
        dir,
    ));
    let listener = crate::mesh_tcp::TcpTransport
        .listen("127.0.0.1:0")
        .await
        .unwrap();
    let err = serve_listener_pq(listener, svc, false, MeshNoisePq::Required)
        .await
        .expect_err("plaintext under required is refused at start");
    assert!(err.to_string().contains("noise_pq"), "{err}");
}
