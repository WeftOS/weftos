//! Durable bot identity (MB-3): one Ed25519 key per bot URI, kept across
//! restarts.
//!
//! - Seed file `<dir>/keys/bot-<h>.key` where `<h>` is the first 16 bytes of
//!   SHA-256 of the URI in hex, so a name never steers the path. Created and
//!   loaded by [`crate::node_key::load_or_generate_key_file`]: mode 0600,
//!   race-free publish, symlinks to foreign or loose files refused.
//! - `<dir>/identities.json` maps URI to public key and key id (no secret).
//! - The seed never leaves this module: [`BotIdentity`] carries only public
//!   material, and signing happens through [`BotKeyStore::sign`].

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use clawft_types::mesh_bot::BotUri;
use clawft_types::project::canon::hex_encode;
use clawft_types::project::cert::key_id;
use ed25519_dalek::Signer;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::node_key::{NodeKeyError, load_or_generate_key_file};
use crate::parent_policy::write_atomic_0600;

/// Index file name.
pub const IDENTITIES_FILE: &str = "identities.json";
/// Key directory under the store dir.
pub const KEYS_DIR: &str = "keys";

/// A bot's public identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotIdentity {
    /// Name.
    pub uri: BotUri,
    /// Public key, 64 lowercase hex.
    pub pubkey: String,
    /// First 16 bytes of SHA-256 of the public key, hex (as node ids).
    pub key_id: String,
}

/// Errors from the store.
#[derive(Debug, thiserror::Error)]
pub enum IdentityError {
    /// Key file problem.
    #[error(transparent)]
    Key(#[from] NodeKeyError),
    /// Index I/O.
    #[error("bot identity index: {0}")]
    Io(#[from] std::io::Error),
    /// Index content.
    #[error("bot identity index is corrupt: {0}")]
    Corrupt(String),
    /// The key on disk no longer matches the index (replaced key file).
    #[error(
        "bot {uri}: key on disk ({disk}) differs from the recorded identity ({recorded}); refusing"
    )]
    Mismatch {
        /// Bot.
        uri: String,
        /// Key id of the file now on disk.
        disk: String,
        /// Key id the index recorded.
        recorded: String,
    },
}

/// Per-node store of bot keys.
pub struct BotKeyStore {
    dir: PathBuf,
    index: Mutex<BTreeMap<String, BotIdentity>>,
}

impl std::fmt::Debug for BotKeyStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BotKeyStore")
            .field("dir", &self.dir)
            .finish_non_exhaustive()
    }
}

/// File name of a bot's key file (no URI text in it).
pub fn key_file_name(uri: &BotUri) -> String {
    let h = Sha256::digest(uri.as_str().as_bytes());
    format!("bot-{}.key", hex_encode(&h[..16]))
}

impl BotKeyStore {
    /// Open the store in `dir` (created on first write).
    pub fn open(dir: &Path) -> Result<Self, IdentityError> {
        let path = dir.join(IDENTITIES_FILE);
        let index = match std::fs::read(&path) {
            Ok(b) => {
                serde_json::from_slice(&b).map_err(|e| IdentityError::Corrupt(e.to_string()))?
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(e) => return Err(e.into()),
        };
        Ok(Self {
            dir: dir.to_path_buf(),
            index: Mutex::new(index),
        })
    }

    fn keys_dir(&self) -> PathBuf {
        self.dir.join(KEYS_DIR)
    }

    /// The identity of `uri`, creating its key on first use. A key file that
    /// changed under a recorded identity is refused, never silently adopted.
    pub fn load_or_create(&self, uri: &BotUri) -> Result<BotIdentity, IdentityError> {
        let key = load_or_generate_key_file(&self.keys_dir(), &key_file_name(uri))?;
        let pk = key.verifying_key().to_bytes();
        let id = BotIdentity {
            uri: uri.clone(),
            pubkey: hex_encode(&pk),
            key_id: key_id(&pk),
        };
        let mut index = self
            .index
            .lock()
            .map_err(|_| IdentityError::Corrupt("lock poisoned".into()))?;
        match index.get(uri.as_str()) {
            Some(rec) if rec.key_id != id.key_id => {
                return Err(IdentityError::Mismatch {
                    uri: uri.to_string(),
                    disk: id.key_id,
                    recorded: rec.key_id.clone(),
                });
            }
            Some(_) => {}
            None => {
                index.insert(uri.to_string(), id.clone());
                let bytes = serde_json::to_vec_pretty(&*index)
                    .map_err(|e| IdentityError::Corrupt(e.to_string()))?;
                write_atomic_0600(&self.dir.join(IDENTITIES_FILE), &bytes)?;
            }
        }
        Ok(id)
    }

    /// The recorded identity of `uri`, if it has one.
    pub fn get(&self, uri: &BotUri) -> Option<BotIdentity> {
        self.index.lock().ok()?.get(uri.as_str()).cloned()
    }

    /// The recorded identity holding `key_id`.
    pub fn by_key_id(&self, key_id: &str) -> Option<BotIdentity> {
        self.index
            .lock()
            .ok()?
            .values()
            .find(|i| i.key_id == key_id)
            .cloned()
    }

    /// Every recorded identity.
    pub fn list(&self) -> Vec<BotIdentity> {
        self.index
            .lock()
            .map(|i| i.values().cloned().collect())
            .unwrap_or_default()
    }

    /// Sign `msg` with the bot's key (hex signature). The bot must already
    /// have an identity; this never creates one.
    pub fn sign(&self, uri: &BotUri, msg: &[u8]) -> Result<String, IdentityError> {
        let rec = self
            .get(uri)
            .ok_or_else(|| IdentityError::Corrupt(format!("no identity for {uri}")))?;
        let key = load_or_generate_key_file(&self.keys_dir(), &key_file_name(uri))?;
        if key_id(&key.verifying_key().to_bytes()) != rec.key_id {
            return Err(IdentityError::Mismatch {
                uri: uri.to_string(),
                disk: key_id(&key.verifying_key().to_bytes()),
                recorded: rec.key_id,
            });
        }
        Ok(hex_encode(&key.sign(msg).to_bytes()))
    }
}
