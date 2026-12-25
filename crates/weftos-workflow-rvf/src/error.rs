use thiserror::Error;

#[derive(Debug, Error)]
pub enum BridgeError {
    #[error("database error: {0}")]
    Postgres(#[from] tokio_postgres::Error),

    #[error("rvf store error: {0:?}")]
    Rvf(rvf_types::RvfError),

    #[error("live rvf world error: {0}")]
    LiveWorld(String),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("json serialization error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("workflow run not found: {0}")]
    RunNotFound(String),

    #[error("container verification failed: {0}")]
    VerificationFailed(String),

    #[error("unsupported encryption mode: {0}")]
    UnsupportedEncryptionMode(String),

    #[error("invalid argument: {0}")]
    InvalidArgument(String),
}

impl From<rvf_types::RvfError> for BridgeError {
    fn from(err: rvf_types::RvfError) -> Self {
        Self::Rvf(err)
    }
}

pub type Result<T> = std::result::Result<T, BridgeError>;
