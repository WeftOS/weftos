pub mod crypto;
pub mod diskann;
pub mod embedder;
pub mod error;
mod live_branch;
mod live_finished;
mod live_guard;
mod live_query;
pub mod live_server;
mod live_store;
mod live_transition;
mod live_types;
mod live_verify;
pub mod live_world;
pub mod model;
pub mod pg;
pub mod rvf_container;

pub use crypto::{build_witness_bundle, verify_witness_bundle, WitnessBundle};
pub use diskann::LiveDiskAnnIndex;
pub use embedder::{
    compute_local_hash_embedding, format_ruvector_literal, parse_ruvector_literal,
    LocalHashEmbedder, TextEmbedder, DEFAULT_EMBEDDING_DIM, LOCAL_HASH_EMBEDDER_ID,
};
pub use error::{BridgeError, Result};
pub use live_query::MAX_TOP_K;
pub use live_server::serve_live_rvf_world;
pub use live_store::{
    live_chunk_key, LiveHead, LIVE_META_HEAD, LIVE_WORLD_VERSION, MAX_SNAPSHOT_BYTES,
};
pub use live_types::{
    slot_to_event_id, CowBranchReport, CreateEventInput, CreateEventOutput, EventLogSnapshot,
    LiveEvent, LiveHook, LiveRun, LiveSearchHit, LiveStep, LiveStream, LiveStreamChunk,
    LiveVectorMeta, LiveVerifyReport, LiveWait, LiveWorldError, LiveWorldState, LiveWorldStats,
    SearchEngine,
};
pub use live_verify::verify_live_rvf_file;
pub use live_world::LiveRvfWorld;
pub use model::{
    CausalEdgeRecord, EncryptionEnvelope, TraceVectorRecord, WorkflowEventRecord,
    WorkflowHookRecord, WorkflowRunRecord, WorkflowSnapshot, WorkflowStepRecord,
    WorkflowStreamChunkRecord, WorkflowWaitRecord, SNAPSHOT_SCHEMA_VERSION,
};
pub use pg::{
    apply_workflow_rv_schema, connect_pg, export_all_unexported_runs, export_run_to_rvf,
    hydrate_rvf_to_pg, list_unexported_terminal_runs, load_run_snapshot,
    watch_and_archive_terminal_runs, HydrateReport,
};
pub use rvf_container::{
    query_rvf_container, seal_snapshot_to_rvf, verify_rvf_container, OfflineQueryHit,
    SealedContainerReceipt, VerifiedContainer,
};
