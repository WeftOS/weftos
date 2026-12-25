pub mod crypto;
pub mod diskann;
pub mod embedder;
pub mod error;
pub mod live_server;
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
pub use live_server::serve_live_rvf_world;
pub use live_world::{
    slot_to_event_id, verify_live_rvf_file, CowBranchReport, CreateEventInput, CreateEventOutput,
    EventLogSnapshot, LiveEvent, LiveHook, LiveRun, LiveRvfWorld, LiveSearchHit, LiveStep,
    LiveStream, LiveStreamChunk, LiveVectorMeta, LiveVerifyReport, LiveWait, LiveWorldError,
    LiveWorldState, LiveWorldStats, SearchEngine, LIVE_META_STATE_JSON, LIVE_META_WITNESS_CHAIN,
    LIVE_WORLD_VERSION,
};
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
