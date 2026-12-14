//! How the control plane reaches a `workload-host`, and how a node serves
//! one: mesh TCP (optionally Noise XX, as the kernel mesh listener does)
//! and in-process (same wire, in-memory streams) for local and Seed-adapter
//! nodes and for hermetic tests.

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use async_trait::async_trait;

use crate::mesh::{MeshError, MeshStream, MeshTransport, TransportListener};
use crate::mesh_noise::{require_noise_for_pq, MeshNoisePq, NoiseChannel, NoiseConfig};
use crate::mesh_tcp::TcpTransport;
use crate::mesh_test_support::connected_pair;

use super::host_service::WorkloadHostService;
use super::session::{NoiseStream, serve_connection};

/// Address scheme for in-process hosts.
pub const MEM_SCHEME: &str = "mem://";

/// Opens a stream to a target address.
#[async_trait]
pub trait CtlConnector: Send + Sync {
    /// Connect to `addr`.
    async fn connect(&self, addr: &str) -> Result<Box<dyn MeshStream>, MeshError>;
}

/// Mesh TCP, with Noise XX when `noise` is set; `mem://` addresses go to
/// registered in-process hosts.
#[derive(Default)]
pub struct MeshConnector {
    noise: bool,
    pq: MeshNoisePq,
    local: RwLock<HashMap<String, Arc<WorkloadHostService>>>,
}

impl MeshConnector {
    /// Connector; `noise` wraps TCP streams in Noise XX.
    pub fn new(noise: bool) -> Self {
        Self {
            noise,
            pq: MeshNoisePq::default(),
            local: RwLock::new(HashMap::new()),
        }
    }

    /// Post-quantum policy of the Noise dials (`kernel.mesh.noise_pq`):
    /// `hybrid` and `required` dial the hybrid suite.
    #[must_use]
    pub fn with_noise_pq(mut self, pq: MeshNoisePq) -> Self {
        self.pq = pq;
        self
    }

    /// Register an in-process host at `mem://<name>` and return the address.
    /// Used for this node's own host and for Seed adapters on an
    /// operator-assigned node id.
    pub fn register_local(&self, name: &str, svc: Arc<WorkloadHostService>) -> String {
        let addr = format!("{MEM_SCHEME}{name}");
        if let Ok(mut m) = self.local.write() {
            m.insert(addr.clone(), svc);
        }
        addr
    }
}

#[async_trait]
impl CtlConnector for MeshConnector {
    async fn connect(&self, addr: &str) -> Result<Box<dyn MeshStream>, MeshError> {
        if addr.starts_with(MEM_SCHEME) {
            let svc = self
                .local
                .read()
                .ok()
                .and_then(|m| m.get(addr).cloned())
                .ok_or_else(|| MeshError::PeerNotConnected(addr.to_string()))?;
            let (client, server) = connected_pair().await?;
            tokio::spawn(async move {
                if let Err(e) = serve_connection(Box::new(server), svc).await {
                    tracing::debug!(error = %e, "in-process workload-host session ended");
                }
            });
            return Ok(Box::new(client));
        }
        let stream = TcpTransport.connect(addr).await?;
        if !self.noise {
            return Ok(stream);
        }
        let ch = NoiseChannel::initiate(stream, &NoiseConfig::ephemeral_xx(self.pq)).await?;
        Ok(Box::new(NoiseStream::new(Box::new(ch))))
    }
}

/// Most concurrent `workload-host` sessions a listener serves.
pub const MAX_SESSIONS: usize = 32;

/// Accept connections on `listener` and serve each as a `workload-host`
/// session (Noise XX responder when `noise` is set). Runs until the
/// listener fails. At most [`MAX_SESSIONS`] at once; more are closed.
pub async fn serve_listener(
    listener: Box<dyn TransportListener>,
    svc: Arc<WorkloadHostService>,
    noise: bool,
) -> Result<(), MeshError> {
    serve_listener_with(listener, svc, noise, MAX_SESSIONS).await
}

/// [`serve_listener`] with an explicit session cap.
pub async fn serve_listener_with(
    listener: Box<dyn TransportListener>,
    svc: Arc<WorkloadHostService>,
    noise: bool,
    max_sessions: usize,
) -> Result<(), MeshError> {
    serve_listener_pq(listener, svc, noise, max_sessions, MeshNoisePq::default()).await
}

/// [`serve_listener_with`] under the post-quantum policy `pq`
/// (`kernel.mesh.noise_pq`): with [`MeshNoisePq::Required`] a classical
/// Noise handshake is refused.
///
/// # Errors
/// Fails at once when `pq` is `Required` and `noise` is false (a plaintext
/// listener could not refuse anything); otherwise as [`serve_listener`].
pub async fn serve_listener_pq(
    mut listener: Box<dyn TransportListener>,
    svc: Arc<WorkloadHostService>,
    noise: bool,
    max_sessions: usize,
    pq: MeshNoisePq,
) -> Result<(), MeshError> {
    require_noise_for_pq(noise, pq)?;
    let slots = Arc::new(tokio::sync::Semaphore::new(max_sessions));
    loop {
        let (mut stream, peer) = listener.accept().await?;
        let Ok(slot) = slots.clone().try_acquire_owned() else {
            tracing::debug!(%peer, "workload-host session limit reached; connection closed");
            let _ = stream.close().await;
            continue;
        };
        let svc = svc.clone();
        tokio::spawn(async move {
            let _slot = slot;
            let stream: Box<dyn MeshStream> = if noise {
                match NoiseChannel::respond(stream, &NoiseConfig::ephemeral_xx(pq)).await {
                    Ok(ch) => Box::new(NoiseStream::new(Box::new(ch))),
                    Err(e) => {
                        tracing::warn!(%peer, error = %e, "workload-host noise handshake failed");
                        return;
                    }
                }
            } else {
                stream
            };
            if let Err(e) = serve_connection(stream, svc).await {
                tracing::debug!(%peer, error = %e, "workload-host session ended");
            }
        });
    }
}

/// Bind a TCP listener for [`serve_listener`].
pub async fn listen_tcp(addr: &str) -> Result<Box<dyn TransportListener>, MeshError> {
    TcpTransport.listen(addr).await
}
