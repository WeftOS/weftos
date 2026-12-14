//! Errors of the paging index.

/// An error of index work. None of them ever reaches the owner: admission fails closed and
/// recall fails soft (PG-31).
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// A crash point of the fault plan.
    #[error("crashed at step {0}")]
    Crashed(String),

    /// File I/O.
    #[error(transparent)]
    Io(#[from] std::io::Error),

    /// (De)serialization of our own files.
    #[error("serialization failed: {0}")]
    Serde(String),

    /// The journal side refused (reader, redactor, sealed set).
    #[error("journal: {0}")]
    Journal(String),

    /// The RVF hot store failed.
    #[error("hot store: {0}")]
    Hot(String),

    /// A DiskANN cold generation failed.
    #[error("cold generation: {0}")]
    Cold(String),

    /// A vector of another model (or dimension) was offered to a store (PG-35).
    #[error("model mismatch: store holds {store}, vector is {vector}")]
    ModelMismatch {
        /// The store's model key.
        store: String,
        /// The offered vector's model key.
        vector: String,
    },

    /// A manifest did not verify (PG-6, PG-24).
    #[error("manifest of {0} did not verify: {1}")]
    Manifest(String, String),

    /// No embedding entry can serve the call (IR-13 locality-unavailable).
    #[error("embedding unavailable: {0}")]
    EmbeddingUnavailable(String),

    /// An owner command without an authenticated owner session (IR-13).
    #[error("refused: no authenticated owner session")]
    Unauthenticated,
}

impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Self::Serde(e.to_string())
    }
}

impl From<bot_journal::Error> for Error {
    fn from(e: bot_journal::Error) -> Self {
        match e {
            bot_journal::Error::Crashed(s) => Self::Crashed(s),
            other => Self::Journal(other.to_string()),
        }
    }
}
