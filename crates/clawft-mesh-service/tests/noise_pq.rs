//! `noise_pq = "required"` on the machine mesh service listener: a classical
//! Noise handshake is refused, the hybrid suite is served.

// The service has no Windows transport (peer credentials over unix sockets).
#![cfg(unix)]

mod common;

use clawft_kernel::mesh_noise::{EncryptedChannel, MeshNoisePq, NoiseChannel, NoiseConfig};
use clawft_mesh_service::MeshServiceConfig;
use clawft_mesh_service::limits::LimitConfig;
use common::*;

async fn dial(
    h: &Harness,
    pq: MeshNoisePq,
) -> Result<NoiseChannel, clawft_kernel::mesh::MeshError> {
    let transport = clawft_kernel::mesh_serve::transport_for("tcp", None);
    let stream = transport
        .connect(&h.svc().mesh_addr.unwrap().to_string())
        .await
        .expect("connect to the mesh listener");
    NoiseChannel::initiate(stream, &NoiseConfig::ephemeral_xx(pq)).await
}

fn noisy(pq: MeshNoisePq) -> impl FnOnce(&mut MeshServiceConfig, &mut LimitConfig) {
    move |cfg, _| {
        cfg.noise = true;
        cfg.allow_plaintext = false;
        cfg.noise_pq = pq;
    }
}

#[tokio::test]
async fn a_required_service_refuses_a_classical_dial_and_serves_a_hybrid_one() {
    let h = Harness::with(noisy(MeshNoisePq::Required)).await;
    assert!(
        dial(&h, MeshNoisePq::Classical).await.is_err(),
        "a classical Noise dial must be refused under noise_pq = required"
    );
    let ch = dial(&h, MeshNoisePq::Hybrid)
        .await
        .expect("a hybrid dial is served");
    assert!(ch.is_post_quantum());
}

#[tokio::test]
async fn a_classical_policy_service_still_answers_both_suites() {
    let h = Harness::with(noisy(MeshNoisePq::Classical)).await;
    assert!(
        !dial(&h, MeshNoisePq::Classical)
            .await
            .expect("classical")
            .is_post_quantum()
    );
    assert!(
        dial(&h, MeshNoisePq::Hybrid)
            .await
            .expect("hybrid")
            .is_post_quantum()
    );
}
