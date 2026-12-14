//! Noise Protocol encryption for mesh transport (K6.1).
//!
//! Wraps raw [`MeshStream`] with a Noise handshake (`snow`), plus a
//! plaintext passthrough for tests. Two suites:
//!
//! - classical `Noise_XX_25519_ChaChaPoly_SHA256`;
//! - hybrid `Noise_XXpsk3_25519_ChaChaPoly_SHA256` with an ephemeral
//!   ML-KEM-768 exchange whose secret is the psk ([`crate::mesh_pq`]).
//!
//! The dialing side picks the suite from [`NoiseConfig::pq`]; the answering
//! side recognises it from the first message and answers either, unless the
//! policy is [`MeshNoisePq::Required`], which refuses classical.

use async_trait::async_trait;
pub use clawft_types::config::MeshNoisePq;
use serde::{Deserialize, Serialize};

use crate::mesh::{MeshError, MeshStream};
use crate::mesh_pq;

/// Encrypted channel wrapping a raw mesh stream.
///
/// After a Noise handshake completes, all traffic flows through
/// this interface. Each `send_encrypted` / `recv_encrypted` call
/// handles framing, encryption, and authentication transparently.
///
/// # Cancel-safety (ADR-010 / WEFT-18)
///
/// `recv_encrypted` is raced in `tokio::select!` (mesh peer loop). It
/// must be cancel-safe: implementors delegate to [`MeshStream::recv`],
/// which itself must retain partial frame progress across cancellation.
#[async_trait]
pub trait EncryptedChannel: Send + Sync + 'static {
    /// Send encrypted data (plaintext in, ciphertext on the wire).
    async fn send_encrypted(&mut self, plaintext: &[u8]) -> Result<(), MeshError>;

    /// Receive and decrypt data (ciphertext from wire, plaintext out).
    ///
    /// Cancel-safe: may be dropped while pending inside `tokio::select!`.
    async fn recv_encrypted(&mut self) -> Result<Vec<u8>, MeshError>;

    /// Get the remote peer's static public key (after handshake).
    fn remote_static_key(&self) -> Option<&[u8]>;

    /// The Noise handshake hash of this session, when the channel has
    /// one. Both sides of a session compute the same value; admission
    /// signs it to bind a node identity to this exact session (P3-K1).
    /// `None` for channels without a handshake (plaintext passthrough).
    fn handshake_hash(&self) -> Option<&[u8]> {
        None
    }

    /// Whether this session's keys include a post-quantum (ML-KEM-768)
    /// secret, i.e. it ran the hybrid suite. `false` for classical Noise and
    /// for plaintext.
    fn is_post_quantum(&self) -> bool {
        false
    }

    /// Close the encrypted channel gracefully.
    async fn close(&mut self) -> Result<(), MeshError>;
}

/// Noise handshake pattern.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NoisePattern {
    /// XX pattern: mutual authentication, first contact.
    XX,
    /// IK pattern: known responder key, 1-RTT.
    IK,
}

/// Established encrypted peer session metadata (WEFT-115).
///
/// Holds the identity and crypto session facts after Noise completes.
/// The live byte channel is [`EncryptedChannel`] / [`NoiseChannel`];
/// this struct is the serialisable session descriptor used by pools,
/// diagnostics, and protocol documentation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EncryptedPeer {
    /// Remote node identity.
    pub node_id: String,
    /// Remote static public key (Noise), hex or raw-length bytes as vec.
    pub remote_static_key: Vec<u8>,
    /// Handshake pattern used to establish the session.
    pub pattern: NoisePattern,
    /// Legacy placeholder from the removed post-handshake KEM upgrade
    /// (card 262cfa0c); always `false`, and not a statement about the
    /// session. Whether a session is post-quantum is
    /// [`EncryptedChannel::is_post_quantum`] (the hybrid Noise suite,
    /// [`crate::mesh_pq`]). Kept for serde compatibility with older
    /// descriptors; a `true` read from one is discarded on deserialize,
    /// never treated as protection.
    #[serde(default, deserialize_with = "deserialize_never_upgraded")]
    pub kem_upgraded: bool,
    /// Wall-clock microseconds when the session was established.
    pub established_at_unix_us: u64,
    /// Peer socket address string (if known).
    pub address: Option<String>,
}

/// Read a `kem_upgraded` flag and discard it: the flag is a legacy
/// placeholder, and an older descriptor's claim is never protection.
fn deserialize_never_upgraded<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let _claimed = bool::deserialize(deserializer)?;
    Ok(false)
}

impl EncryptedPeer {
    /// Build session metadata from a completed channel + identity.
    pub fn new(
        node_id: impl Into<String>,
        remote_static_key: Vec<u8>,
        pattern: NoisePattern,
        established_at_unix_us: u64,
    ) -> Self {
        Self {
            node_id: node_id.into(),
            remote_static_key,
            pattern,
            kem_upgraded: false,
            established_at_unix_us,
            address: None,
        }
    }
}

/// Configuration for a Noise handshake.
#[derive(Debug, Clone)]
pub struct NoiseConfig {
    /// Which handshake pattern to use.
    pub pattern: NoisePattern,

    /// Local Ed25519 private key bytes (32 bytes).
    pub local_private_key: [u8; 32],

    /// Remote static public key (required for IK, optional for XX).
    pub remote_static_key: Option<[u8; 32]>,

    /// Post-quantum policy: which suite to dial with, and whether to refuse
    /// classical handshakes when answering.
    pub pq: MeshNoisePq,
}

impl NoiseConfig {
    /// Noise XX with a fresh random static key and the post-quantum policy
    /// `pq`: what the side listeners (cog-store, workload-host) and their
    /// connectors use, where identity is bound by signed requests and not by
    /// the Noise static key.
    pub fn ephemeral_xx(pq: MeshNoisePq) -> Self {
        Self {
            pattern: NoisePattern::XX,
            local_private_key: rand::random(),
            remote_static_key: None,
            pq,
        }
    }
}

/// Refuse the combination "post-quantum required, transport plaintext".
///
/// `noise = false` leaves a listener without a handshake, so
/// [`MeshNoisePq::Required`] could not refuse anything and would silently
/// accept plaintext.
///
/// # Errors
/// [`MeshError::Handshake`] when `pq` is [`MeshNoisePq::Required`] and
/// `noise` is false.
pub fn require_noise_for_pq(noise: bool, pq: MeshNoisePq) -> Result<(), MeshError> {
    if !noise && pq == MeshNoisePq::Required {
        return Err(MeshError::Handshake(
            "kernel.mesh.noise_pq = \"required\" cannot be combined with a plaintext listener \
             (noise = false)"
                .into(),
        ));
    }
    Ok(())
}

/// Which Noise suite a session ran.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NoiseSuite {
    /// `Noise_XX_25519_ChaChaPoly_SHA256`.
    Classical,
    /// `Noise_XXpsk3_25519_ChaChaPoly_SHA256` + ML-KEM-768 psk.
    HybridMlKem768,
}

fn pq_err(e: mesh_pq::PqError) -> MeshError {
    MeshError::Handshake(e.to_string())
}

fn initiator_for(params: &str, config: &NoiseConfig) -> Result<snow::HandshakeState, MeshError> {
    snow::Builder::new(
        params
            .parse()
            .map_err(|e| MeshError::Handshake(format!("bad noise params: {e}")))?,
    )
    .local_private_key(&config.local_private_key)
    .map_err(|e| MeshError::Handshake(format!("bad private key: {e}")))?
    .build_initiator()
    .map_err(|e| MeshError::Handshake(format!("build initiator: {e}")))
}

fn responder_for(params: &str, config: &NoiseConfig) -> Result<snow::HandshakeState, MeshError> {
    snow::Builder::new(
        params
            .parse()
            .map_err(|e| MeshError::Handshake(format!("bad noise params: {e}")))?,
    )
    .local_private_key(&config.local_private_key)
    .map_err(|e| MeshError::Handshake(format!("bad private key: {e}")))?
    .build_responder()
    .map_err(|e| MeshError::Handshake(format!("build responder: {e}")))
}

// ── Snow-backed Noise Protocol implementation ───────────────────

/// Real Noise Protocol encrypted channel using `snow`.
///
/// Performs a Noise handshake over the underlying `MeshStream` (classical
/// XX or the hybrid XXpsk3 + ML-KEM-768 suite, see the module docs), then
/// encrypts/decrypts all subsequent messages using the session keys.
pub struct NoiseChannel {
    stream: Box<dyn MeshStream>,
    transport: snow::TransportState,
    remote_static: Option<Vec<u8>>,
    handshake_hash: Vec<u8>,
    suite: NoiseSuite,
}

impl NoiseChannel {
    /// The session's Noise handshake hash (32 bytes for SHA-256). Equal
    /// on both ends of one session, different on every other session.
    pub fn handshake_hash(&self) -> &[u8] {
        &self.handshake_hash
    }

    /// The suite this session ran.
    pub fn suite(&self) -> NoiseSuite {
        self.suite
    }

    fn finish(
        stream: Box<dyn MeshStream>,
        handshake: snow::HandshakeState,
        suite: NoiseSuite,
        role: &str,
    ) -> Result<Self, MeshError> {
        let remote_static = handshake.get_remote_static().map(|k| k.to_vec());
        let handshake_hash = handshake.get_handshake_hash().to_vec();
        let transport = handshake
            .into_transport_mode()
            .map_err(|e| MeshError::Handshake(format!("transport mode: {e}")))?;
        tracing::info!(?suite, role, "noise handshake complete");
        Ok(Self {
            stream,
            transport,
            remote_static,
            handshake_hash,
            suite,
        })
    }

    /// Perform the handshake as the initiator, with the suite
    /// [`NoiseConfig::pq`] selects. A hybrid dial to a classical-only
    /// responder fails; it is never retried as classical.
    pub async fn initiate(
        mut stream: Box<dyn MeshStream>,
        config: &NoiseConfig,
    ) -> Result<Self, MeshError> {
        if config.pq == MeshNoisePq::Classical {
            return Self::initiate_classical(stream, config).await;
        }
        let mut hs = initiator_for(mesh_pq::HYBRID_NOISE_PARAMS, config)?;
        let mut buf = vec![0u8; 65535];
        let kem = mesh_pq::KemEphemeral::generate();
        let ek = kem.encapsulation_key();

        // -> e, [MAGIC || ek]
        let len = hs
            .write_message(&mesh_pq::encode_offer(&ek), &mut buf)
            .map_err(|e| MeshError::Handshake(format!("write msg 1: {e}")))?;
        stream.send(&buf[..len]).await?;

        // <- e, ee, s, es, [MAGIC || ct]
        let msg = stream.recv().await?;
        let len = hs.read_message(&msg, &mut buf).map_err(|e| {
            MeshError::Handshake(format!(
                "read msg 2 of the hybrid suite (a classical-only peer fails here): {e}"
            ))
        })?;
        let ct = mesh_pq::parse_reply(&buf[..len]).map_err(pq_err)?.to_vec();
        let psk = mesh_pq::initiator_psk(&kem, &ek, &ct).map_err(pq_err)?;
        hs.set_psk(mesh_pq::PSK_LOCATION, &psk[..])
            .map_err(|e| MeshError::Handshake(format!("set psk: {e}")))?;

        // -> s, se, psk
        let len = hs
            .write_message(&[], &mut buf)
            .map_err(|e| MeshError::Handshake(format!("write msg 3: {e}")))?;
        stream.send(&buf[..len]).await?;
        Self::finish(stream, hs, NoiseSuite::HybridMlKem768, "initiator")
    }

    async fn initiate_classical(
        mut stream: Box<dyn MeshStream>,
        config: &NoiseConfig,
    ) -> Result<Self, MeshError> {
        let mut hs = initiator_for(mesh_pq::CLASSICAL_NOISE_PARAMS, config)?;
        let mut buf = vec![0u8; 65535];

        // -> e
        let len = hs
            .write_message(&[], &mut buf)
            .map_err(|e| MeshError::Handshake(format!("write msg 1: {e}")))?;
        stream.send(&buf[..len]).await?;

        // <- e, ee, s, es
        let msg = stream.recv().await?;
        hs.read_message(&msg, &mut buf)
            .map_err(|e| MeshError::Handshake(format!("read msg 2: {e}")))?;

        // -> s, se
        let len = hs
            .write_message(&[], &mut buf)
            .map_err(|e| MeshError::Handshake(format!("write msg 3: {e}")))?;
        stream.send(&buf[..len]).await?;
        Self::finish(stream, hs, NoiseSuite::Classical, "initiator")
    }

    /// Perform the handshake as the responder. The suite follows the first
    /// message: exactly [`mesh_pq::CLASSICAL_MSG1_LEN`] bytes is classical
    /// XX (refused under [`MeshNoisePq::Required`]), anything longer is the
    /// hybrid suite.
    pub async fn respond(
        mut stream: Box<dyn MeshStream>,
        config: &NoiseConfig,
    ) -> Result<Self, MeshError> {
        let mut buf = vec![0u8; 65535];

        // <- e [, MAGIC || ek]
        let msg1 = stream.recv().await?;
        let suite = if msg1.len() == mesh_pq::CLASSICAL_MSG1_LEN {
            if config.pq == MeshNoisePq::Required {
                return Err(MeshError::Handshake(
                    "classical Noise handshake refused: kernel.mesh.noise_pq = \"required\"".into(),
                ));
            }
            NoiseSuite::Classical
        } else {
            NoiseSuite::HybridMlKem768
        };

        let mut hs = match suite {
            NoiseSuite::Classical => {
                let mut hs = responder_for(mesh_pq::CLASSICAL_NOISE_PARAMS, config)?;
                hs.read_message(&msg1, &mut buf)
                    .map_err(|e| MeshError::Handshake(format!("read msg 1: {e}")))?;
                // -> e, ee, s, es
                let len = hs
                    .write_message(&[], &mut buf)
                    .map_err(|e| MeshError::Handshake(format!("write msg 2: {e}")))?;
                stream.send(&buf[..len]).await?;
                hs
            }
            NoiseSuite::HybridMlKem768 => {
                let mut hs = responder_for(mesh_pq::HYBRID_NOISE_PARAMS, config)?;
                let len = hs
                    .read_message(&msg1, &mut buf)
                    .map_err(|e| MeshError::Handshake(format!("read msg 1 (hybrid): {e}")))?;
                let ek = mesh_pq::parse_offer(&buf[..len]).map_err(pq_err)?.to_vec();
                let (ct, psk) = mesh_pq::responder_psk(&ek).map_err(pq_err)?;
                hs.set_psk(mesh_pq::PSK_LOCATION, &psk[..])
                    .map_err(|e| MeshError::Handshake(format!("set psk: {e}")))?;
                // -> e, ee, s, es, [MAGIC || ct]
                let len = hs
                    .write_message(&mesh_pq::encode_reply(&ct), &mut buf)
                    .map_err(|e| MeshError::Handshake(format!("write msg 2: {e}")))?;
                stream.send(&buf[..len]).await?;
                hs
            }
        };

        // <- s, se [, psk]
        let msg = stream.recv().await?;
        hs.read_message(&msg, &mut buf)
            .map_err(|e| MeshError::Handshake(format!("read msg 3: {e}")))?;
        Self::finish(stream, hs, suite, "responder")
    }
}

#[async_trait]
impl EncryptedChannel for NoiseChannel {
    async fn send_encrypted(&mut self, plaintext: &[u8]) -> Result<(), MeshError> {
        let mut buf = vec![0u8; plaintext.len() + 16 + 2]; // AEAD tag + length prefix room
        let len = self
            .transport
            .write_message(plaintext, &mut buf)
            .map_err(|e| MeshError::Io(format!("encrypt: {e}")))?;
        self.stream.send(&buf[..len]).await
    }

    async fn recv_encrypted(&mut self) -> Result<Vec<u8>, MeshError> {
        let ciphertext = self.stream.recv().await?;
        let mut buf = vec![0u8; ciphertext.len()];
        let len = self
            .transport
            .read_message(&ciphertext, &mut buf)
            .map_err(|e| MeshError::Io(format!("decrypt: {e}")))?;
        buf.truncate(len);
        Ok(buf)
    }

    fn remote_static_key(&self) -> Option<&[u8]> {
        self.remote_static.as_deref()
    }

    fn handshake_hash(&self) -> Option<&[u8]> {
        Some(&self.handshake_hash)
    }

    fn is_post_quantum(&self) -> bool {
        self.suite == NoiseSuite::HybridMlKem768
    }

    async fn close(&mut self) -> Result<(), MeshError> {
        self.stream.close().await
    }
}

// ── Passthrough (test/dev) implementation ────────────────────────

/// Passthrough "encryption" for testing and development.
///
/// No actual crypto — plaintext passes through unchanged.
/// Use `NoiseChannel` for production deployments.
pub struct PassthroughChannel {
    stream: Box<dyn MeshStream>,
}

impl PassthroughChannel {
    /// Wrap a raw stream with passthrough (no-op) encryption.
    ///
    /// # Errors
    /// [`MeshError::Handshake`] when the stream
    /// [requires Noise](MeshStream::requires_noise) (QUIC): its transport
    /// layer authenticates nobody, so plaintext over it is never allowed.
    pub fn new(stream: Box<dyn MeshStream>) -> Result<Self, MeshError> {
        if stream.requires_noise() {
            return Err(MeshError::Handshake(
                "this transport carries mesh frames only inside a Noise session".into(),
            ));
        }
        Ok(Self { stream })
    }
}

#[async_trait]
impl EncryptedChannel for PassthroughChannel {
    async fn send_encrypted(&mut self, plaintext: &[u8]) -> Result<(), MeshError> {
        self.stream.send(plaintext).await
    }

    async fn recv_encrypted(&mut self) -> Result<Vec<u8>, MeshError> {
        self.stream.recv().await
    }

    fn remote_static_key(&self) -> Option<&[u8]> {
        None
    }

    async fn close(&mut self) -> Result<(), MeshError> {
        self.stream.close().await
    }
}

/// The Noise static public key for a static private key (Curve25519),
/// i.e. what the remote side sees as this node's remote static. Needed to
/// fill `noise_static_pub` in an admission hello on the initiator side,
/// where the handshake does not expose the local static.
pub fn noise_static_public(private: &[u8; 32]) -> Option<[u8; 32]> {
    use snow::resolvers::{CryptoResolver, DefaultResolver};
    let mut dh = DefaultResolver.resolve_dh(&snow::params::DHChoice::Curve25519)?;
    dh.set(private);
    dh.pubkey().try_into().ok()
}

/// The Noise static private key from the bytes of a key file: the first
/// 32 bytes. A file shorter than 32 bytes is an error.
pub fn noise_private_key_from_bytes(bytes: &[u8]) -> Result<[u8; 32], MeshError> {
    bytes
        .get(..32)
        .and_then(|k| <[u8; 32]>::try_from(k).ok())
        .ok_or_else(|| {
            MeshError::Handshake(format!(
                "noise key file is {} bytes; a Noise static private key needs 32",
                bytes.len()
            ))
        })
}

/// Create an encrypted channel for a mesh connection.
///
/// When `noise_config` is `Some`, performs a real Noise XX handshake.
/// When `None`, returns a passthrough (plaintext) channel.
pub async fn create_encrypted_channel(
    stream: Box<dyn MeshStream>,
    noise_config: Option<&NoiseConfig>,
    is_initiator: bool,
) -> Result<Box<dyn EncryptedChannel>, MeshError> {
    match noise_config {
        Some(config) => {
            let channel = if is_initiator {
                NoiseChannel::initiate(stream, config).await?
            } else {
                NoiseChannel::respond(stream, config).await?
            };
            Ok(Box::new(channel))
        }
        None => Ok(Box::new(PassthroughChannel::new(stream)?)),
    }
}

// ── Key rotation protocol ───────────────────────────────────────

/// Key rotation state for a mesh connection.
#[derive(Debug, Clone)]
pub struct KeyRotationState {
    /// Current key generation number.
    pub generation: u64,
    /// When the current key was established.
    pub established_at: std::time::Instant,
    /// Maximum key lifetime before rotation.
    pub max_lifetime: std::time::Duration,
    /// Grace period: old key accepted during transition.
    pub grace_period: std::time::Duration,
    /// Whether rotation is in progress.
    pub rotating: bool,
}

impl KeyRotationState {
    /// Create a new key rotation state at generation 0.
    pub fn new(max_lifetime: std::time::Duration, grace_period: std::time::Duration) -> Self {
        Self {
            generation: 0,
            established_at: std::time::Instant::now(),
            max_lifetime,
            grace_period,
            rotating: false,
        }
    }

    /// Check if key rotation is needed based on elapsed lifetime.
    pub fn needs_rotation(&self) -> bool {
        // `>=` so a zero lifetime (and the exact-deadline instant) needs
        // rotation — `>` left a sub-tick race where a freshly established
        // zero-lifetime key read as not-yet-due under parallel load.
        self.established_at.elapsed() >= self.max_lifetime
    }

    /// Start key rotation (marks as in-progress).
    pub fn begin_rotation(&mut self) {
        self.rotating = true;
    }

    /// Complete key rotation, advancing to the next generation.
    pub fn complete_rotation(&mut self) {
        self.generation += 1;
        self.established_at = std::time::Instant::now();
        self.rotating = false;
    }

    /// Check if the old key (previous generation) is still valid.
    /// True during active rotation or within the grace period.
    pub fn old_key_valid(&self) -> bool {
        self.rotating || self.established_at.elapsed() < self.grace_period
    }
}

// ── Legacy post-handshake KEM negotiation (WeftHandshake) ────────
//
// The post-quantum exchange lives inside the Noise handshake (the hybrid
// suite, `crate::mesh_pq`); `EncryptedChannel::is_post_quantum` reports
// it. The old post-handshake "upgrade" negotiated through
// `WeftHandshake.kem_supported` derived its secret from public data (card
// 262cfa0c) and is removed; the field stays on the wire for older nodes,
// and nothing below ever selects a KEM.

/// What this node sends as [`crate::mesh::WeftHandshake::kem_supported`].
/// Always `false`: no post-handshake KEM exists. Post-quantum protection is
/// negotiated by the Noise suite, not by this flag.
pub const KEM_SUPPORTED: bool = false;

/// KEM capability as one peer advertises it.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct KemConfig {
    /// Whether the peer advertises KEM support. A `true` from a remote
    /// peer is only an offer, and this build declines it.
    pub kem_supported: bool,
    /// Advertised KEM public key, if any. This build never uses it.
    pub kem_public_key: Option<Vec<u8>>,
}

impl KemConfig {
    /// This node's KEM capability: unsupported, no key.
    pub fn local() -> Self {
        Self {
            kem_supported: KEM_SUPPORTED,
            kem_public_key: None,
        }
    }
}

/// Result of KEM capability negotiation between two peers.
///
/// No variant means post-quantum protection: this negotiation covers only the
/// legacy post-handshake `WeftHandshake.kem_supported` flag, which no build
/// acts on. The real exchange is the hybrid Noise suite
/// ([`crate::mesh_pq`]), reported by [`EncryptedChannel::is_post_quantum`].
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum KemNegotiationResult {
    /// A KEM was offered (by an older or misconfigured peer) and declined.
    /// The session stays classical Noise.
    #[serde(alias = "GracefulDegradation")]
    Declined,
    /// No KEM was offered. The session is classical Noise.
    ClassicalOnly,
}

impl KemNegotiationResult {
    /// Whether the session has post-quantum protection. Always `false`.
    pub fn is_post_quantum(self) -> bool {
        false
    }
}

/// Negotiate KEM capability between two peers.
///
/// Never selects a KEM. An offer from either side, including a `true`
/// `kem_supported` from a node running an older build, is declined, and
/// the session keys come from the Noise handshake alone.
pub fn negotiate_kem(local: &KemConfig, remote: &KemConfig) -> KemNegotiationResult {
    if local.kem_supported || remote.kem_supported {
        KemNegotiationResult::Declined
    } else {
        KemNegotiationResult::ClassicalOnly
    }
}

// ── In-memory mock stream for testing ───────────────────────────

#[cfg(test)]
mod mock {
    use std::collections::VecDeque;
    use std::net::SocketAddr;
    use std::sync::{Arc, Mutex};

    use async_trait::async_trait;

    use crate::mesh::{MeshError, MeshStream};

    /// Shared buffer backing a pair of mock streams.
    #[derive(Debug, Default)]
    pub struct MockBuffer {
        pub data: VecDeque<Vec<u8>>,
    }

    /// An in-memory mock [`MeshStream`] for unit tests.
    pub struct MockStream {
        /// Outbound buffer (what this side sends).
        pub tx: Arc<Mutex<MockBuffer>>,
        /// Inbound buffer (what this side receives).
        pub rx: Arc<Mutex<MockBuffer>>,
        pub closed: bool,
    }

    impl MockStream {
        /// Create a connected pair of mock streams.
        pub fn pair() -> (Self, Self) {
            let a_to_b = Arc::new(Mutex::new(MockBuffer::default()));
            let b_to_a = Arc::new(Mutex::new(MockBuffer::default()));

            let a = MockStream {
                tx: Arc::clone(&a_to_b),
                rx: Arc::clone(&b_to_a),
                closed: false,
            };
            let b = MockStream {
                tx: b_to_a,
                rx: a_to_b,
                closed: false,
            };
            (a, b)
        }
    }

    #[async_trait]
    impl MeshStream for MockStream {
        async fn send(&mut self, data: &[u8]) -> Result<(), MeshError> {
            if self.closed {
                return Err(MeshError::ConnectionClosed);
            }
            self.tx.lock().unwrap().data.push_back(data.to_vec());
            Ok(())
        }

        async fn recv(&mut self) -> Result<Vec<u8>, MeshError> {
            if self.closed {
                return Err(MeshError::ConnectionClosed);
            }
            self.rx
                .lock()
                .unwrap()
                .data
                .pop_front()
                .ok_or(MeshError::ConnectionClosed)
        }

        async fn close(&mut self) -> Result<(), MeshError> {
            self.closed = true;
            Ok(())
        }

        fn remote_addr(&self) -> Option<SocketAddr> {
            Some("127.0.0.1:0".parse().unwrap())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::mock::MockStream;
    use super::*;

    #[test]
    fn noise_pattern_variants() {
        assert_eq!(NoisePattern::XX, NoisePattern::XX);
        assert_ne!(NoisePattern::XX, NoisePattern::IK);
    }

    #[test]
    fn noise_pattern_serde_roundtrip() {
        for pattern in [NoisePattern::XX, NoisePattern::IK] {
            let json = serde_json::to_string(&pattern).unwrap();
            let restored: NoisePattern = serde_json::from_str(&json).unwrap();
            assert_eq!(restored, pattern);
        }
    }

    #[test]
    fn encrypted_peer_serde_roundtrip() {
        let peer = EncryptedPeer {
            node_id: "node-a".into(),
            remote_static_key: vec![1, 2, 3, 4],
            pattern: NoisePattern::XX,
            kem_upgraded: false,
            established_at_unix_us: 1_700_000_000_000_000,
            address: Some("127.0.0.1:9489".into()),
        };
        let json = serde_json::to_string(&peer).unwrap();
        let restored: EncryptedPeer = serde_json::from_str(&json).unwrap();
        assert_eq!(restored.node_id, "node-a");
        assert_eq!(restored.remote_static_key, vec![1, 2, 3, 4]);
        assert_eq!(restored.pattern, NoisePattern::XX);
        assert!(!restored.kem_upgraded);
        assert_eq!(restored.established_at_unix_us, 1_700_000_000_000_000);
        assert_eq!(restored.address.as_deref(), Some("127.0.0.1:9489"));
    }

    #[test]
    fn noise_config_fields() {
        let cfg = NoiseConfig {
            pattern: NoisePattern::XX,
            local_private_key: [0x42; 32],
            remote_static_key: None,
            pq: MeshNoisePq::Classical,
        };
        assert_eq!(cfg.pattern, NoisePattern::XX);
        assert_eq!(cfg.local_private_key, [0x42; 32]);
        assert!(cfg.remote_static_key.is_none());

        let cfg_ik = NoiseConfig {
            pattern: NoisePattern::IK,
            local_private_key: [1; 32],
            remote_static_key: Some([2; 32]),
            pq: MeshNoisePq::Classical,
        };
        assert_eq!(cfg_ik.pattern, NoisePattern::IK);
        assert_eq!(cfg_ik.remote_static_key, Some([2; 32]));
    }

    #[tokio::test]
    async fn passthrough_send_recv() {
        let (a, b) = MockStream::pair();
        let mut chan_a = PassthroughChannel::new(Box::new(a)).unwrap();
        let mut chan_b = PassthroughChannel::new(Box::new(b)).unwrap();

        chan_a.send_encrypted(b"hello mesh").await.unwrap();
        let received = chan_b.recv_encrypted().await.unwrap();
        assert_eq!(received, b"hello mesh");
    }

    #[tokio::test]
    async fn passthrough_bidirectional() {
        let (a, b) = MockStream::pair();
        let mut chan_a = PassthroughChannel::new(Box::new(a)).unwrap();
        let mut chan_b = PassthroughChannel::new(Box::new(b)).unwrap();

        chan_a.send_encrypted(b"ping").await.unwrap();
        let msg = chan_b.recv_encrypted().await.unwrap();
        assert_eq!(msg, b"ping");

        chan_b.send_encrypted(b"pong").await.unwrap();
        let msg = chan_a.recv_encrypted().await.unwrap();
        assert_eq!(msg, b"pong");
    }

    #[test]
    fn passthrough_no_remote_key() {
        let (a, _b) = MockStream::pair();
        let chan = PassthroughChannel::new(Box::new(a)).unwrap();
        assert!(chan.remote_static_key().is_none());
    }

    // ── Key rotation tests ────────────────────────────────────────

    #[test]
    fn key_rotation_initial_state() {
        let state = KeyRotationState::new(
            std::time::Duration::from_secs(3600),
            std::time::Duration::from_secs(60),
        );
        assert_eq!(state.generation, 0);
        assert!(!state.rotating);
        assert!(!state.needs_rotation());
    }

    #[test]
    fn key_rotation_needs_rotation_after_lifetime() {
        let mut state = KeyRotationState::new(
            std::time::Duration::from_secs(0), // immediate
            std::time::Duration::from_secs(60),
        );
        // With zero lifetime, needs rotation immediately
        assert!(state.needs_rotation());
        // But old key is still valid within grace period
        assert!(state.old_key_valid());

        state.begin_rotation();
        assert!(state.rotating);
        assert!(state.old_key_valid()); // always valid during rotation
    }

    #[test]
    fn key_rotation_complete_lifecycle() {
        let mut state = KeyRotationState::new(
            std::time::Duration::from_secs(0),
            std::time::Duration::from_secs(3600), // long grace
        );
        assert_eq!(state.generation, 0);

        state.begin_rotation();
        assert!(state.rotating);

        state.complete_rotation();
        assert_eq!(state.generation, 1);
        assert!(!state.rotating);
        // After completion, old key valid within grace period
        assert!(state.old_key_valid());
    }

    #[test]
    fn key_rotation_multiple_generations() {
        let mut state = KeyRotationState::new(
            std::time::Duration::from_secs(0),
            std::time::Duration::from_secs(3600),
        );
        for i in 0..5 {
            assert_eq!(state.generation, i);
            state.begin_rotation();
            state.complete_rotation();
        }
        assert_eq!(state.generation, 5);
    }

    #[tokio::test]
    async fn passthrough_close() {
        let (a, _b) = MockStream::pair();
        let mut chan = PassthroughChannel::new(Box::new(a)).unwrap();
        chan.close().await.unwrap();
        // After close, send should fail
        let result = chan.send_encrypted(b"after close").await;
        assert!(result.is_err());
    }

    // ── Legacy post-handshake KEM: removed (card 262cfa0c) ───

    fn offer() -> KemConfig {
        KemConfig {
            kem_supported: true,
            kem_public_key: Some(vec![0xAA; 1184]),
        }
    }

    /// The non-test part of this module (everything before the first
    /// `#[cfg(test)]`), i.e. what a release build compiles.
    fn release_source() -> &'static str {
        let src = include_str!("mesh_noise.rs");
        let cut = src.find("#[cfg(test)]").expect("test section present");
        &src[..cut]
    }

    #[test]
    fn release_build_has_no_simulated_kem() {
        let release = release_source();
        for needle in [
            concat!("simu", "lated"),
            concat!("KemUpgrade", "Protocol"),
            concat!("HybridKey", "Exchange"),
            concat!("Both", "Supported"),
        ] {
            assert!(
                !release.contains(needle),
                "release code of mesh_noise.rs still contains {needle:?}"
            );
        }
    }

    #[test]
    fn local_config_never_offers_kem() {
        const { assert!(!KEM_SUPPORTED) };
        let local = KemConfig::local();
        assert!(!local.kem_supported);
        assert!(local.kem_public_key.is_none());
    }

    #[test]
    fn negotiation_never_selects_pq_when_both_offer() {
        let result = negotiate_kem(&offer(), &offer());
        assert_eq!(result, KemNegotiationResult::Declined);
        assert!(!result.is_post_quantum());
    }

    #[test]
    fn negotiation_declines_a_remote_offer() {
        for (l, r) in [(KemConfig::local(), offer()), (offer(), KemConfig::local())] {
            let result = negotiate_kem(&l, &r);
            assert_eq!(result, KemNegotiationResult::Declined);
            assert!(!result.is_post_quantum());
        }
    }

    #[test]
    fn negotiation_classical_only_without_offers() {
        let result = negotiate_kem(&KemConfig::local(), &KemConfig::default());
        assert_eq!(result, KemNegotiationResult::ClassicalOnly);
        assert!(!result.is_post_quantum());
    }

    #[test]
    fn kem_negotiation_result_serde() {
        for result in [
            KemNegotiationResult::Declined,
            KemNegotiationResult::ClassicalOnly,
        ] {
            let json = serde_json::to_string(&result).unwrap();
            let restored: KemNegotiationResult = serde_json::from_str(&json).unwrap();
            assert_eq!(restored, result);
        }
        // An older value reads as Declined; the old PQ claim does not parse.
        let old: KemNegotiationResult = serde_json::from_str("\"GracefulDegradation\"").unwrap();
        assert_eq!(old, KemNegotiationResult::Declined);
        assert!(serde_json::from_str::<KemNegotiationResult>("\"BothSupported\"").is_err());
    }

    #[test]
    fn old_descriptor_claiming_kem_upgrade_reads_as_not_upgraded() {
        let json = r#"{"node_id":"n","remote_static_key":[1],"pattern":"XX",
            "kem_upgraded":true,"established_at_unix_us":1,"address":null}"#;
        let peer: EncryptedPeer = serde_json::from_str(json).unwrap();
        assert!(
            !peer.kem_upgraded,
            "an old PQ claim must not survive deserialize"
        );
        // A descriptor without the field also parses.
        let json = r#"{"node_id":"n","remote_static_key":[1],"pattern":"XX",
            "established_at_unix_us":1,"address":null}"#;
        let peer: EncryptedPeer = serde_json::from_str(json).unwrap();
        assert!(!peer.kem_upgraded);
    }

    /// Mixed-version interop: an older node completes Noise XX and then
    /// sends a `WeftHandshake` with `kem_supported: true` (the wire shape
    /// at d45a9751b). The new node declines, and both ends keep the same
    /// Noise-only session: the old upgrade never re-keyed the transport,
    /// so its key schedule was this one too.
    #[tokio::test]
    async fn new_node_declines_old_node_kem_offer_and_session_works() {
        use crate::mesh::WeftHandshake;
        use crate::mesh_test_support::connected_pair;

        fn cfg() -> NoiseConfig {
            let kp = snow::Builder::new("Noise_XX_25519_ChaChaPoly_SHA256".parse().unwrap())
                .generate_keypair()
                .unwrap();
            NoiseConfig {
                pattern: NoisePattern::XX,
                local_private_key: kp.private.try_into().unwrap(),
                remote_static_key: None,
                pq: MeshNoisePq::Classical,
            }
        }

        let (a, b) = connected_pair().await.unwrap();
        let (old_cfg, new_cfg) = (cfg(), cfg());
        let (old, new) = tokio::join!(
            NoiseChannel::initiate(Box::new(a), &old_cfg),
            NoiseChannel::respond(Box::new(b), &new_cfg),
        );
        let (mut old, mut new) = (old.unwrap(), new.unwrap());
        assert_eq!(old.handshake_hash(), new.handshake_hash());

        // The old node's handshake payload, as JSON on the wire.
        let old_hs = br#"{"node_id":"old","governance_genesis_hash":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0],"governance_version":"0.8.4","capabilities":0,"kem_supported":true,"chain_seq":0,"supported_sync_streams":[]}"#;
        old.send_encrypted(old_hs).await.unwrap();
        let got = new.recv_encrypted().await.unwrap();
        let remote: WeftHandshake = serde_json::from_slice(&got).unwrap();
        let remote_kem = KemConfig {
            kem_supported: remote.kem_supported,
            kem_public_key: None,
        };
        let result = negotiate_kem(&KemConfig::local(), &remote_kem);
        assert_eq!(result, KemNegotiationResult::Declined);
        assert!(!result.is_post_quantum());

        // The new node's reply still parses on the old shape (field present, false).
        let reply = WeftHandshake {
            node_id: "new".into(),
            governance_genesis_hash: [0; 32],
            governance_version: "0.8.5".into(),
            capabilities: 0,
            kem_supported: KemConfig::local().kem_supported,
            chain_seq: 0,
            supported_sync_streams: vec![],
        };
        new.send_encrypted(&serde_json::to_vec(&reply).unwrap())
            .await
            .unwrap();
        let back: serde_json::Value =
            serde_json::from_slice(&old.recv_encrypted().await.unwrap()).unwrap();
        assert_eq!(back["kem_supported"], serde_json::Value::Bool(false));

        // Traffic flows both ways on the Noise-only session.
        old.send_encrypted(b"sync").await.unwrap();
        assert_eq!(new.recv_encrypted().await.unwrap(), b"sync");
        new.send_encrypted(b"ack").await.unwrap();
        assert_eq!(old.recv_encrypted().await.unwrap(), b"ack");
    }

    #[test]
    fn noise_key_file_shorter_than_32_bytes_is_an_error() {
        for len in [0usize, 1, 16, 31] {
            let err = noise_private_key_from_bytes(&vec![7u8; len])
                .expect_err("short key file must be an error, not a panic");
            let msg = err.to_string();
            assert!(
                msg.contains("32") && msg.contains(&len.to_string()),
                "{msg}"
            );
        }
    }

    #[test]
    fn noise_key_file_uses_first_32_bytes() {
        let mut bytes = vec![1u8; 32];
        assert_eq!(noise_private_key_from_bytes(&bytes).unwrap(), [1u8; 32]);
        bytes.extend_from_slice(&[9u8; 32]);
        assert_eq!(noise_private_key_from_bytes(&bytes).unwrap(), [1u8; 32]);
    }
}
