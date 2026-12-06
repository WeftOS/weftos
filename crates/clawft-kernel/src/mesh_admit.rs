//! Mesh peer admission (P3-K1, ADR-103, plan section 1.5).
//!
//! After the optional Noise handshake, a peer that wants a verified
//! identity sends [`AdmitHello`] as its first frame. The hello signs the
//! *session's* Noise handshake hash, so a captured hello cannot be
//! replayed on another session, and binds the node id to the Ed25519 key
//! that the id is derived from ([`node_id_from_pubkey`]).
//!
//! A hello may also carry the node's ML-DSA-65 key and a binding both keys
//! signed over the hello's signed bytes (ADR-133). Those fields are
//! optional and outside the Ed25519 `sig`, so a node without them, or a
//! verifier that predates them, still admits as before. A verified binding
//! lands in [`VerifiedHello::pq`]; pinning it is `mesh_serve`'s job.
//!
//! This module is policy-free plumbing: [`AdmitHello::verify`] is pure
//! cryptography; the policy (genesis pin, revocation, verdict, mode) lives
//! behind [`AdmissionGate`]. [`AllowAll`] is today's behaviour;
//! [`CryptoGate`] implements `off | observe | enforce`.
//!
//! # Trust of scopes
//!
//! A peer's `dest_scope` is a *request*; the kernel ignores it and the
//! [`LocalDelivery`](crate::mesh_delivery::LocalDelivery) implementor must
//! treat it as untrusted. A peer's `src_scope` is kept only when
//! admission verified the peer ([`Grant::trust_scope`]); for every other
//! peer `mesh_serve` strips it before delivery.

use std::sync::Arc;

use async_trait::async_trait;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};

use crate::node_id::node_id_from_pubkey;
use crate::node_pq::{DualSignature, MlDsa65SigningKey, MlDsa65VerifyingKey, VerifiedPqBinding};

pub use crate::mesh_admit_gate::{
    AdmissionRecord, CryptoGate, OpenVerdicts, Verdict, VerdictRequest, VerdictSource,
    VERDICT_TTL,
};
#[cfg(feature = "exochain")]
pub use crate::mesh_admit_gate::GateVerdictSource;

/// Discriminator that tells a hello apart from a `MeshIpcEnvelope`.
pub const HELLO_KIND: &str = "mesh.admit.hello";
/// Domain-separation prefix of the signed bytes.
pub const HELLO_DOMAIN: &[u8] = b"weftos/mesh-admit/v1\0";
/// Allowed clock skew between hello `ts` and local time.
pub const MAX_SKEW_SECS: u64 = 60;
/// Capability string marking a leaf-class peer.
pub const CAP_LEAF: &str = "leaf";

/// Wire form of the first frame (JSON). Binary fields are lowercase hex.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdmitHello {
    /// Always [`HELLO_KIND`].
    pub kind: String,
    /// Protocol version, currently 1.
    pub v: u32,
    /// `node_id_from_pubkey(pubkey)`.
    pub node_id: String,
    /// Ed25519 public key (64 hex).
    pub pubkey: String,
    /// Free-form platform string.
    #[serde(default)]
    pub platform: String,
    /// Capability tags; [`CAP_LEAF`] marks a leaf-class peer.
    #[serde(default)]
    pub capabilities: Vec<String>,
    /// Cluster genesis hash the peer believes in (64 hex).
    pub genesis_hash: String,
    /// Unix seconds when signed.
    pub ts: u64,
    /// The peer's Noise static public key (64 hex), or empty.
    #[serde(default)]
    pub noise_static_pub: String,
    /// Signature (128 hex) over [`signed_bytes`].
    pub sig: String,
    /// The node's ML-DSA-65 verifying key, standard base64; empty for an
    /// Ed25519-only node (ADR-133).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub ml_dsa65: String,
    /// Binary `DualSignature`, standard base64: both keys' binding of
    /// `ml_dsa65` to `pubkey`, scoped to [`signed_bytes`]. Empty with
    /// `ml_dsa65`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub pq_binding: String,
}

/// What the channel itself proves: the session hash and the remote static.
#[derive(Debug, Clone, Copy)]
pub struct ChannelBinding<'a> {
    /// Noise handshake hash of this session.
    pub handshake_hash: &'a [u8],
    /// Remote Noise static key as seen by the handshake.
    pub remote_static: Option<&'a [u8]>,
}

/// A hello whose node id, key, session binding and timestamp checked out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedHello {
    /// The verified node id.
    pub node_id: String,
    /// The verified Ed25519 key.
    pub pubkey: [u8; 32],
    /// Platform string as sent.
    pub platform: String,
    /// Capabilities as sent.
    pub capabilities: Vec<String>,
    /// Genesis hash as signed (not yet compared to a pin).
    pub genesis_hash: [u8; 32],
    /// Signed timestamp.
    pub ts: u64,
    /// The node's ML-DSA-65 key, when the hello carried a binding that
    /// verified. `None`: an Ed25519-only (classical) peer.
    pub pq: Option<VerifiedPqBinding>,
}

impl VerifiedHello {
    /// Whether the peer bound an ML-DSA-65 key to its identity.
    pub fn is_post_quantum(&self) -> bool {
        self.pq.is_some()
    }

    /// Class implied by the capabilities. **Self-declared**: a node can
    /// claim `leaf` (taking limits it does not need) or omit it. Under
    /// `enforce` the verdict source may override it
    /// ([`Verdict::PermitAs`](crate::mesh_admit::Verdict)); a full fix
    /// (class bound to an issued credential) is a known open limit
    /// (ADR-103, Phase 3).
    pub fn class(&self) -> PeerClass {
        if self.capabilities.iter().any(|c| c == CAP_LEAF) {
            PeerClass::Leaf
        } else {
            PeerClass::Node
        }
    }
}

/// Why a hello did not verify, or that none was sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HelloFailure {
    /// First frame was not a hello (legacy / ESP32 peers).
    Missing,
    /// Hello present but unparsable or wrong version.
    Malformed(String),
    /// `node_id` is not the id derived from `pubkey`.
    NodeIdMismatch,
    /// Channel has no handshake hash (plaintext passthrough).
    NoHandshakeBinding,
    /// `noise_static_pub` differs from the handshake's remote static.
    StaticMismatch,
    /// Signature does not verify over this session's hash.
    BadSignature,
    /// `ts` outside the allowed skew.
    ClockSkew,
    /// The ML-DSA-65 fields are half present, malformed, or the binding
    /// did not verify (ADR-133). Never treated as an Ed25519-only hello.
    BadPqBinding,
    /// The node has a different ML-DSA-65 key pinned and sent no rotation.
    PqKeyMismatch,
    /// The node has an ML-DSA-65 key pinned and sent none.
    PqDowngrade,
}

impl HelloFailure {
    /// Stable machine-readable code for records and logs.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Missing => "hello_missing",
            Self::Malformed(_) => "hello_malformed",
            Self::NodeIdMismatch => "node_id_mismatch",
            Self::NoHandshakeBinding => "no_handshake_binding",
            Self::StaticMismatch => "static_mismatch",
            Self::BadSignature => "bad_signature",
            Self::ClockSkew => "clock_skew",
            Self::BadPqBinding => "bad_pq_binding",
            Self::PqKeyMismatch => "pq_key_mismatch",
            Self::PqDowngrade => "pq_downgrade",
        }
    }
}

/// The exact bytes a hello signs.
///
/// Layout: domain || handshake hash || genesis || ts (BE) || node_id ||
/// platform || capability count (BE u32) || each capability, with every
/// variable-length string prefixed by its length (BE u32). Covering the
/// identity, platform and capabilities means none can be altered in
/// flight; the class a hello implies is therefore signed (but still
/// self-declared, see [`VerifiedHello::class`]).
pub fn signed_bytes(
    handshake_hash: &[u8],
    genesis: &[u8; 32],
    ts: u64,
    node_id: &str,
    platform: &str,
    capabilities: &[String],
) -> Vec<u8> {
    fn put(b: &mut Vec<u8>, s: &str) {
        b.extend_from_slice(&(s.len() as u32).to_be_bytes());
        b.extend_from_slice(s.as_bytes());
    }
    let mut b = Vec::with_capacity(HELLO_DOMAIN.len() + handshake_hash.len() + 128);
    b.extend_from_slice(HELLO_DOMAIN);
    b.extend_from_slice(handshake_hash);
    b.extend_from_slice(genesis);
    b.extend_from_slice(&ts.to_be_bytes());
    put(&mut b, node_id);
    put(&mut b, platform);
    b.extend_from_slice(&(capabilities.len() as u32).to_be_bytes());
    for c in capabilities {
        put(&mut b, c);
    }
    b
}

impl AdmitHello {
    /// Build and sign a hello for the session identified by
    /// `handshake_hash`. `noise_static_pub` is this side's Noise static
    /// public key (what the peer sees as its remote static).
    pub fn sign(
        key: &SigningKey,
        handshake_hash: &[u8],
        noise_static_pub: &[u8],
        genesis: &[u8; 32],
        ts: u64,
        platform: &str,
        capabilities: Vec<String>,
    ) -> Self {
        let pk = key.verifying_key().to_bytes();
        let node_id = node_id_from_pubkey(&pk);
        let sig = key.sign(&signed_bytes(
            handshake_hash, genesis, ts, &node_id, platform, &capabilities,
        ));
        Self {
            kind: HELLO_KIND.to_owned(),
            v: 1,
            node_id,
            pubkey: hex_encode(&pk),
            platform: platform.to_owned(),
            capabilities,
            genesis_hash: hex_encode(genesis),
            ts,
            noise_static_pub: hex_encode(noise_static_pub),
            sig: hex_encode(&sig.to_bytes()),
            ml_dsa65: String::new(),
            pq_binding: String::new(),
        }
    }

    /// [`AdmitHello::sign`], plus `ml`'s verifying key and the binding both
    /// keys sign over this hello's [`signed_bytes`] (ADR-133).
    ///
    /// # Errors
    ///
    /// The ML-DSA-65 signing error (the operating system RNG failed).
    #[expect(clippy::too_many_arguments, reason = "AdmitHello::sign plus the ML-DSA key")]
    pub fn sign_dual(
        key: &SigningKey,
        ml: &MlDsa65SigningKey,
        handshake_hash: &[u8],
        noise_static_pub: &[u8],
        genesis: &[u8; 32],
        ts: u64,
        platform: &str,
        capabilities: Vec<String>,
    ) -> Result<Self, crate::node_pq::PqSignError> {
        let mut hello = Self::sign(key, handshake_hash, noise_static_pub, genesis, ts, platform, capabilities);
        let scope = signed_bytes(handshake_hash, genesis, ts, &hello.node_id, platform, &hello.capabilities);
        let binding = crate::node_pq::sign_binding(key, ml, &scope)?;
        hello.ml_dsa65 = BASE64.encode(ml.verifying_key().as_bytes());
        hello.pq_binding = BASE64.encode(binding.to_bytes());
        Ok(hello)
    }

    /// Serialize for the wire.
    pub fn to_bytes(&self) -> Vec<u8> {
        serde_json::to_vec(self).unwrap_or_default()
    }

    /// Classify a first frame: `None` when it is not a hello at all (the
    /// legacy path), `Some(Err)` when it claims to be one but is broken.
    pub fn parse_frame(data: &[u8]) -> Option<Result<Self, HelloFailure>> {
        if data.first() != Some(&b'{') {
            return None;
        }
        let v: serde_json::Value = serde_json::from_slice(data).ok()?;
        if v.get("kind").and_then(|k| k.as_str()) != Some(HELLO_KIND) {
            return None;
        }
        Some(serde_json::from_value(v).map_err(|e| HelloFailure::Malformed(e.to_string())))
    }

    /// Verify everything that needs no policy: id/key binding, session
    /// binding, signature, timestamp. Order follows plan section 1.5.
    pub fn verify(
        &self,
        binding: Option<&ChannelBinding<'_>>,
        now: u64,
    ) -> Result<VerifiedHello, HelloFailure> {
        if self.v != 1 {
            return Err(HelloFailure::Malformed(format!("unsupported version {}", self.v)));
        }
        let pubkey: [u8; 32] = hex_decode_fixed(&self.pubkey)
            .ok_or_else(|| HelloFailure::Malformed("pubkey".into()))?;
        let genesis: [u8; 32] = hex_decode_fixed(&self.genesis_hash)
            .ok_or_else(|| HelloFailure::Malformed("genesis_hash".into()))?;
        let sig: [u8; 64] =
            hex_decode_fixed(&self.sig).ok_or_else(|| HelloFailure::Malformed("sig".into()))?;
        if node_id_from_pubkey(&pubkey) != self.node_id {
            return Err(HelloFailure::NodeIdMismatch);
        }
        let binding = binding.ok_or(HelloFailure::NoHandshakeBinding)?;
        let claimed_static = hex_decode(&self.noise_static_pub)
            .ok_or_else(|| HelloFailure::Malformed("noise_static_pub".into()))?;
        if binding.remote_static != Some(claimed_static.as_slice()) {
            return Err(HelloFailure::StaticMismatch);
        }
        let vk = VerifyingKey::from_bytes(&pubkey)
            .map_err(|_| HelloFailure::Malformed("pubkey not on curve".into()))?;
        // Cheap check first: skew before the signature verification.
        if now.abs_diff(self.ts) > MAX_SKEW_SECS {
            return Err(HelloFailure::ClockSkew);
        }
        vk.verify_strict(
            &signed_bytes(
                binding.handshake_hash,
                &genesis,
                self.ts,
                &self.node_id,
                &self.platform,
                &self.capabilities,
            ),
            &Signature::from_bytes(&sig),
        )
        .map_err(|_| HelloFailure::BadSignature)?;
        let pq = self.verify_pq(&pubkey, binding.handshake_hash, &genesis)?;
        Ok(VerifiedHello {
            node_id: self.node_id.clone(),
            pubkey,
            platform: self.platform.clone(),
            capabilities: self.capabilities.clone(),
            genesis_hash: genesis,
            ts: self.ts,
            pq,
        })
    }

    /// Verify the optional ML-DSA-65 binding (ADR-133). Both fields empty:
    /// an Ed25519-only hello. One without the other, a malformed field or a
    /// binding that does not verify is a failed hello.
    fn verify_pq(
        &self,
        pubkey: &[u8; 32],
        handshake_hash: &[u8],
        genesis: &[u8; 32],
    ) -> Result<Option<VerifiedPqBinding>, HelloFailure> {
        match (self.ml_dsa65.is_empty(), self.pq_binding.is_empty()) {
            (true, true) => return Ok(None),
            (false, false) => {}
            _ => return Err(HelloFailure::BadPqBinding),
        }
        let vk = BASE64
            .decode(&self.ml_dsa65)
            .ok()
            .and_then(|b| MlDsa65VerifyingKey::from_bytes(&b).ok())
            .ok_or(HelloFailure::BadPqBinding)?;
        let sig = BASE64
            .decode(&self.pq_binding)
            .ok()
            .and_then(|b| DualSignature::from_bytes(&b).ok())
            .ok_or(HelloFailure::BadPqBinding)?;
        let scope = signed_bytes(
            handshake_hash,
            genesis,
            self.ts,
            &self.node_id,
            &self.platform,
            &self.capabilities,
        );
        VerifiedPqBinding::verify(pubkey, vk, &scope, &sig)
            .map(Some)
            .map_err(|_| HelloFailure::BadPqBinding)
    }
}

/// What this node needs to introduce itself on an outbound connection.
#[derive(Clone)]
pub struct DialIdentity {
    /// This node's Ed25519 key (its node id derives from it).
    pub key: SigningKey,
    /// Cluster genesis hash to present.
    pub genesis: [u8; 32],
    /// Platform string.
    pub platform: String,
    /// Capability tags.
    pub capabilities: Vec<String>,
    /// This node's ML-DSA-65 key (ADR-133). With it every hello carries a
    /// binding; without it the node presents as Ed25519-only.
    pub ml_key: Option<Arc<MlDsa65SigningKey>>,
}

impl DialIdentity {
    /// Hello for a session. `noise_static` is our own Noise static public
    /// key (see [`noise_static_public`](crate::mesh_noise::noise_static_public)).
    ///
    /// With an ML-DSA-65 key the hello is dual ([`AdmitHello::sign_dual`]).
    ///
    /// # Errors
    ///
    /// The ML-DSA-65 signing error (the OS RNG failed). The hello is never
    /// downgraded to Ed25519-only: a node that holds a post-quantum key and
    /// cannot use it must fail the dial, not present as a classical peer
    /// (ADR-133; a peer that pinned this node would refuse it as a downgrade
    /// anyway, and one that had not pinned it would be misled).
    pub fn hello(
        &self,
        handshake_hash: &[u8],
        noise_static: &[u8],
        ts: u64,
    ) -> Result<AdmitHello, crate::node_pq::PqSignError> {
        self.hello_with(handshake_hash, noise_static, ts, AdmitHello::sign_dual)
    }

    /// [`hello`](Self::hello) with the dual signer injected, so a test can
    /// make ML-DSA signing fail.
    fn hello_with(
        &self,
        handshake_hash: &[u8],
        noise_static: &[u8],
        ts: u64,
        sign_dual: DualSigner,
    ) -> Result<AdmitHello, crate::node_pq::PqSignError> {
        match &self.ml_key {
            Some(ml) => sign_dual(
                &self.key,
                ml,
                handshake_hash,
                noise_static,
                &self.genesis,
                ts,
                &self.platform,
                self.capabilities.clone(),
            ),
            None => Ok(AdmitHello::sign(
                &self.key,
                handshake_hash,
                noise_static,
                &self.genesis,
                ts,
                &self.platform,
                self.capabilities.clone(),
            )),
        }
    }
}

/// The shape of [`AdmitHello::sign_dual`].
type DualSigner = fn(
    &SigningKey,
    &MlDsa65SigningKey,
    &[u8],
    &[u8],
    &[u8; 32],
    u64,
    &str,
    Vec<String>,
) -> Result<AdmitHello, crate::node_pq::PqSignError>;

impl std::fmt::Debug for DialIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never the secret keys.
        f.debug_struct("DialIdentity")
            .field("node_id", &node_id_from_pubkey(&self.key.verifying_key().to_bytes()))
            .field("platform", &self.platform)
            .field("post_quantum", &self.ml_key.is_some())
            .finish_non_exhaustive()
    }
}

/// How the peer presented itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PeerClass {
    /// Verified full node.
    Node,
    /// Verified leaf device (hello carried [`CAP_LEAF`]).
    Leaf,
    /// Sent no verifiable hello (old build, ESP32 firmware).
    Legacy,
}

impl PeerClass {
    /// Stable lowercase name (status output, `fleet.snapshot`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Node => "node",
            Self::Leaf => "leaf",
            Self::Legacy => "legacy",
        }
    }
}

/// Transport protection of the connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelKind {
    /// Noise session (has a handshake hash).
    Noise,
    /// Plaintext.
    Passthrough,
}

/// Facts about the connection handed to the gate.
#[derive(Debug, Clone, Copy)]
pub struct AdmitContext {
    /// Peer class as known so far.
    pub class: PeerClass,
    /// Transport protection.
    pub channel: ChannelKind,
}

/// What a connection may do after admission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerLimits {
    /// No restriction beyond the kernel's own.
    None,
    /// Leaf: publish only under `substrate/<own-id>/`, subscribe freely.
    Leaf,
}

/// A refusal reason (also used for would-be refusals under observe).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    /// Stable code, e.g. `wrong_genesis`, `revoked`, `hello_missing`.
    pub code: &'static str,
    /// Human-readable detail.
    pub detail: String,
}

/// Terms of an admission.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grant {
    /// Post-admission limits.
    pub limits: PeerLimits,
    /// Class the connection is served as (the gate may override the
    /// declared class under `enforce`).
    pub class: PeerClass,
    /// True only when the hello verified AND the gate actually enforces
    /// (`CryptoGate` in `enforce`) AND decided Admit. `AllowAll`, `off`
    /// and `observe` never set it: a verified key there only binds
    /// `source_node`, it is not membership.
    pub admitted: bool,
    /// Keep the peer's `src_scope` (only for admitted `Node` peers).
    pub trust_scope: bool,
    /// Set under `observe` when enforcement would have refused.
    pub observed: Option<Refusal>,
}

impl Grant {
    /// An unrestricted, non-admitted grant (no membership claimed).
    pub fn open(class: PeerClass) -> Self {
        Self { limits: PeerLimits::None, class, admitted: false, trust_scope: false, observed: None }
    }
}

/// Gate decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Admission {
    /// Serve the peer on the given terms.
    Admit(Grant),
    /// Close the connection.
    Refuse(Refusal),
}

/// Admission policy for the mesh listener.
#[async_trait]
pub trait AdmissionGate: Send + Sync + 'static {
    /// True when the listener should apply the idle limit and the live
    /// revocation check (a gate that actually checks peers). The per-IP cap
    /// and first-frame timeout apply under every gate. `AllowAll` is false so
    /// quiet legacy leaves are not cut off once connected.
    fn strict(&self) -> bool {
        false
    }

    /// Whether an admitted peer has since been revoked and must be cut off
    /// (re-checked on every frame). Only gates that refuse revoked peers at
    /// admission say yes; the default never does.
    fn is_revoked(&self, _node_id: &str) -> bool {
        false
    }

    /// True when this gate's `Admit` is not a membership decision: it
    /// enforces, but its verdict source permits every valid hello
    /// (`admission_open_membership`). A peer admitted that way is neither
    /// pinned nor registered (ADR-133 section 3).
    fn open_membership(&self) -> bool {
        false
    }

    /// A hello verified; decide.
    async fn admit(&self, hello: &VerifiedHello, ctx: &AdmitContext) -> Admission;

    /// No hello, or it failed verification; decide.
    async fn admit_unverified(&self, failure: &HelloFailure, ctx: &AdmitContext) -> Admission;
}

/// Admit everyone: the pre-K1 behaviour. Verified hellos still bind
/// `source_node`, but nothing is ever refused or limited.
#[derive(Debug, Default, Clone, Copy)]
pub struct AllowAll;

#[async_trait]
impl AdmissionGate for AllowAll {
    async fn admit(&self, _: &VerifiedHello, ctx: &AdmitContext) -> Admission {
        Admission::Admit(Grant::open(ctx.class))
    }
    async fn admit_unverified(&self, _: &HelloFailure, _: &AdmitContext) -> Admission {
        Admission::Admit(Grant::open(PeerClass::Legacy))
    }
}

/// Lowercase hex encode.
pub fn hex_encode(b: &[u8]) -> String {
    use std::fmt::Write;
    b.iter().fold(String::with_capacity(b.len() * 2), |mut s, x| {
        let _ = write!(s, "{x:02x}");
        s
    })
}

/// Decode hex (empty string decodes to empty).
pub fn hex_decode(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) || !s.is_ascii() {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

fn hex_decode_fixed<const N: usize>(s: &str) -> Option<[u8; N]> {
    hex_decode(s)?.try_into().ok()
}

#[cfg(test)]
#[path = "mesh_admit_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "mesh_admit_dial_tests.rs"]
mod dial_tests;

pub use crate::mesh_admit_gate::install_nested_peer_ceiling;
