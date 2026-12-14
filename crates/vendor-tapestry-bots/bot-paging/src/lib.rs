//! Conversation paging index: page conversation out of live context and recall it later
//! (amendment 01, PG-1 to PG-35).
//!
//! The index is a derived projection of the chain journal (PG-1): it holds vectors and
//! pointers only, never text (PG-9), is written only by the lease holder (PG-2), and is always
//! rebuildable from the journal, which is its only repair (PG-22). Two tiers sit behind one
//! trait, [`PagingIndex`] (PG-3): an RVF hot store per embedding model (PG-4) and immutable
//! DiskANN cold generations, one per epoch commit (PG-5, PG-7). Vectors are unit-normalised in
//! both tiers so the cosine ranking is the same (preflight record).
//!
//! [`admission`] decides what may be embedded (PG-10 to PG-13), [`Indexer`] syncs the index
//! with the journal (purge, cold builds, PG-35 re-embedding) and serves recall through the
//! read-time gate (PG-17), and [`EmbedRouter`] is the embedding role that makes every
//! embedding call and writes its usage records (PG-33, PG-34).

pub mod admission;
mod embed;
mod error;
mod indexer;
mod pointer;
mod tiers;

pub use embed::{EmbedRouter, Embedder, FakeEmbedder, Fallback, QueryGuard, Session};
pub use error::Error;
pub use indexer::{
    Holder, Indexer, MAX_COLD_PER_MODEL, PURGE_BOUND_SECS, PURGE_HARD_LIMIT_SECS, PagingConfig,
    Passage, PurgeDue, RecallResult, SyncReport, TurnKind, UNTRUSTED_FRAMING, recall_offered,
};
pub use pointer::{Chunker, Locality, METRIC, ModelKey, Pointer, normalise, sha256_hex};
pub use tiers::{
    Head, Health, Hit, LiveSet, MAX_DEGREE, Manifest, PagingIndex, Tier, TierContext, TieredIndex,
};
