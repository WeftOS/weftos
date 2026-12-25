-- WeftOS RuVector Intelligence & RVF Audit Schema for Vercel Durable Workflows
-- Completely isolated from Vercel's `workflow` and `graphile_worker` schemas
-- (no blocking foreign keys so `@workflow/world-postgres` migrations and `$retention` purges stay safe).

CREATE EXTENSION IF NOT EXISTS ruvector;

CREATE SCHEMA IF NOT EXISTS workflow_rv;

-- Semantic vector index over workflow runs, steps, errors, and hooks.
-- Dimensions default to 384 (matching fastembed BAAI/bge-small-en-v1.5 and the deterministic local embedder).
CREATE TABLE IF NOT EXISTS workflow_rv.trace_embeddings (
    id              BIGSERIAL PRIMARY KEY,
    run_id          TEXT NOT NULL,
    step_id         TEXT NOT NULL DEFAULT '',
    workflow_name   TEXT NOT NULL,
    record_kind     TEXT NOT NULL,          -- 'run_summary' | 'step_output' | 'step_error' | 'hook_payload'
    status          TEXT NOT NULL,
    content_text    TEXT NOT NULL,
    embedder_id     TEXT NOT NULL,
    embedding       ruvector(384) NOT NULL,
    metadata        JSONB NOT NULL DEFAULT '{}'::jsonb,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (run_id, step_id, record_kind)
);

CREATE INDEX IF NOT EXISTS idx_trace_embeddings_run_id
    ON workflow_rv.trace_embeddings (run_id);

CREATE INDEX IF NOT EXISTS idx_trace_embeddings_kind_status
    ON workflow_rv.trace_embeddings (record_kind, status);

CREATE INDEX IF NOT EXISTS idx_trace_embeddings_hnsw
    ON workflow_rv.trace_embeddings
    USING hnsw (embedding ruvector_cosine_ops);

-- Causal / lineage graph linking parent runs, child runs, steps, and hooks.
CREATE TABLE IF NOT EXISTS workflow_rv.causal_edges (
    id              BIGSERIAL PRIMARY KEY,
    src_run_id      TEXT NOT NULL,
    src_step_id     TEXT NOT NULL DEFAULT '',
    dst_run_id      TEXT NOT NULL,
    dst_step_id     TEXT NOT NULL DEFAULT '',
    edge_type       TEXT NOT NULL,          -- 'spawned' | 'triggered_by' | 'retried_from' | 'derived_from' | 'step_sequence'
    weight          REAL NOT NULL DEFAULT 1.0,
    metadata        JSONB NOT NULL DEFAULT '{}'::jsonb,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (src_run_id, src_step_id, dst_run_id, dst_step_id, edge_type)
);

CREATE INDEX IF NOT EXISTS idx_causal_edges_src
    ON workflow_rv.causal_edges (src_run_id);

CREATE INDEX IF NOT EXISTS idx_causal_edges_dst
    ON workflow_rv.causal_edges (dst_run_id);

-- Cryptographic ledger of sealed `.rvf` exports (tracks SHAKE-256 witness root & lineage).
CREATE TABLE IF NOT EXISTS workflow_rv.rvf_exports (
    export_id        TEXT PRIMARY KEY,
    run_id           TEXT NOT NULL,
    rvf_path         TEXT NOT NULL,
    rvf_file_id      BYTEA NOT NULL,
    witness_root     BYTEA NOT NULL,        -- 32-byte real SHAKE-256 chain root
    signature        BYTEA,                 -- Optional Ed25519 signature (64 bytes)
    signer_pubkey    BYTEA,                 -- Optional Ed25519 public key (32 bytes)
    encryption_mode  TEXT NOT NULL DEFAULT 'plaintext', -- 'plaintext' | future 'pq-mlkem768-aes256gcm'
    event_count      INTEGER NOT NULL,
    step_count       INTEGER NOT NULL,
    vector_count     INTEGER NOT NULL,
    sealed_at        TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_rvf_exports_run_id
    ON workflow_rv.rvf_exports (run_id);

-- Cold/hydrated read-only archive table for runs restored from `.rvf` containers
-- (keeps live `workflow.*` tables untouched unless explicitly restoring).
CREATE TABLE IF NOT EXISTS workflow_rv.hydrated_snapshots (
    run_id           TEXT PRIMARY KEY,
    workflow_name    TEXT NOT NULL,
    status           TEXT NOT NULL,
    witness_root     BYTEA NOT NULL,
    snapshot_json    JSONB NOT NULL,
    source_rvf_path  TEXT NOT NULL,
    hydrated_at      TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- Trigger + NOTIFY channel for automatic terminal-run archival (`weftos-workflow-rvf watch`).
CREATE OR REPLACE FUNCTION workflow_rv.notify_terminal_run()
RETURNS trigger
LANGUAGE plpgsql
AS $$
BEGIN
    IF NEW.status::text IN ('completed', 'failed', 'cancelled')
       AND (TG_OP = 'INSERT' OR OLD.status::text IS DISTINCT FROM NEW.status::text) THEN
        PERFORM pg_notify('workflow_rv_terminal_run', NEW.id);
    END IF;
    RETURN NEW;
END;
$$;

DO $$
BEGIN
    IF EXISTS (
        SELECT 1 FROM information_schema.tables
        WHERE table_schema = 'workflow' AND table_name = 'workflow_runs'
    ) THEN
        DROP TRIGGER IF EXISTS trg_workflow_rv_terminal_run ON workflow.workflow_runs;
        CREATE TRIGGER trg_workflow_rv_terminal_run
            AFTER INSERT OR UPDATE OF status ON workflow.workflow_runs
            FOR EACH ROW
            EXECUTE FUNCTION workflow_rv.notify_terminal_run();
    END IF;
END;
$$;
