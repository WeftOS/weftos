use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use chrono::Utc;
use ed25519_dalek::SigningKey;
use futures_util::future::poll_fn;
use serde_json::Value;
use tokio_postgres::{AsyncMessage, Client, IsolationLevel, NoTls};
use tracing::{error, info, warn};
use uuid::Uuid;

use crate::embedder::{
    format_ruvector_literal, parse_ruvector_literal, LocalHashEmbedder, TextEmbedder,
    DEFAULT_EMBEDDING_DIM,
};
use crate::error::{BridgeError, Result};
use crate::model::{
    CausalEdgeRecord, EncryptionEnvelope, TraceVectorRecord, WorkflowEventRecord,
    WorkflowHookRecord, WorkflowRunRecord, WorkflowSnapshot, WorkflowStepRecord,
    WorkflowStreamChunkRecord, WorkflowWaitRecord, SNAPSHOT_SCHEMA_VERSION,
};
use crate::rvf_container::{seal_snapshot_to_rvf, verify_rvf_container, SealedContainerReceipt};

pub const WORKFLOW_RV_MIGRATION_SQL: &str = include_str!("../sql/001_workflow_rv.sql");

/// Connects a `tokio_postgres::Client` and spawns its connection driver task.
pub async fn connect_pg(database_url: &str) -> Result<Client> {
    let (client, connection) = tokio_postgres::connect(database_url, NoTls).await?;
    tokio::spawn(async move {
        if let Err(e) = connection.await {
            error!("postgres connection error: {e}");
        }
    });
    Ok(client)
}

/// Applies the idempotent `workflow_rv` RuVector schema + `NOTIFY` trigger.
pub async fn apply_workflow_rv_schema(client: &Client) -> Result<()> {
    client.batch_execute(WORKFLOW_RV_MIGRATION_SQL).await?;
    Ok(())
}

fn opt_bytes_to_b64(bytes: Option<Vec<u8>>) -> Option<String> {
    bytes.map(|b| BASE64.encode(b))
}

/// Reads a consistent `REPEATABLE READ` snapshot of a single workflow run across
/// `workflow.*` and `workflow_rv.*`. If the run has not yet been indexed in
/// `workflow_rv.trace_embeddings`, synthesizes deterministic local embeddings so
/// every sealed `.rvf` container is immediately semantically searchable offline.
pub async fn load_run_snapshot(
    client: &mut Client,
    run_id: &str,
    embedder: &dyn TextEmbedder,
) -> Result<WorkflowSnapshot> {
    let tx = client
        .build_transaction()
        .isolation_level(IsolationLevel::RepeatableRead)
        .read_only(true)
        .start()
        .await?;

    let run_row = tx
        .query_opt(
            "SELECT id, name, status::text AS status, deployment_id, spec_version,
                    input, input_cbor, output, output_cbor, error, error_cbor, error_code,
                    attributes, execution_context, created_at, updated_at, started_at, completed_at
             FROM workflow.workflow_runs
             WHERE id = $1",
            &[&run_id],
        )
        .await?
        .ok_or_else(|| BridgeError::RunNotFound(run_id.to_string()))?;

    let run = WorkflowRunRecord {
        id: run_row.get("id"),
        name: run_row.get("name"),
        status: run_row.get("status"),
        deployment_id: run_row.get("deployment_id"),
        spec_version: run_row.get("spec_version"),
        input: run_row.get("input"),
        input_cbor_b64: opt_bytes_to_b64(run_row.get("input_cbor")),
        output: run_row.get("output"),
        output_cbor_b64: opt_bytes_to_b64(run_row.get("output_cbor")),
        error: run_row.get("error"),
        error_cbor_b64: opt_bytes_to_b64(run_row.get("error_cbor")),
        error_code: run_row.get("error_code"),
        attributes: run_row.get("attributes"),
        execution_context: run_row.get("execution_context"),
        created_at: run_row.get("created_at"),
        updated_at: run_row.get("updated_at"),
        started_at: run_row.get("started_at"),
        completed_at: run_row.get("completed_at"),
    };

    let event_rows = tx
        .query(
            "SELECT id, run_id, type, correlation_id, spec_version, payload, payload_cbor, created_at
             FROM workflow.workflow_events
             WHERE run_id = $1
             ORDER BY created_at ASC, id ASC",
            &[&run_id],
        )
        .await?;

    let events: Vec<WorkflowEventRecord> = event_rows
        .into_iter()
        .map(|r| WorkflowEventRecord {
            id: r.get("id"),
            run_id: r.get("run_id"),
            event_type: r.get("type"),
            correlation_id: r.get("correlation_id"),
            spec_version: r.get("spec_version"),
            payload: r.get("payload"),
            payload_cbor_b64: opt_bytes_to_b64(r.get("payload_cbor")),
            created_at: r.get("created_at"),
        })
        .collect();

    let step_rows = tx
        .query(
            "SELECT run_id, step_id, step_name, status::text AS status, attempt, spec_version,
                    input, input_cbor, output, output_cbor, error, error_cbor,
                    created_at, updated_at, started_at, completed_at
             FROM workflow.workflow_steps
             WHERE run_id = $1
             ORDER BY created_at ASC, step_id ASC",
            &[&run_id],
        )
        .await?;

    let steps: Vec<WorkflowStepRecord> = step_rows
        .into_iter()
        .map(|r| WorkflowStepRecord {
            run_id: r.get("run_id"),
            step_id: r.get("step_id"),
            step_name: r.get("step_name"),
            status: r.get("status"),
            attempt: r.get("attempt"),
            spec_version: r.get("spec_version"),
            input: r.get("input"),
            input_cbor_b64: opt_bytes_to_b64(r.get("input_cbor")),
            output: r.get("output"),
            output_cbor_b64: opt_bytes_to_b64(r.get("output_cbor")),
            error: r.get("error"),
            error_cbor_b64: opt_bytes_to_b64(r.get("error_cbor")),
            created_at: r.get("created_at"),
            updated_at: r.get("updated_at"),
            started_at: r.get("started_at"),
            completed_at: r.get("completed_at"),
        })
        .collect();

    let hook_rows = tx
        .query(
            "SELECT run_id, hook_id, token, owner_id, project_id, environment,
                    metadata, metadata_cbor, is_webhook, created_at
             FROM workflow.workflow_hooks
             WHERE run_id = $1
             ORDER BY created_at ASC, hook_id ASC",
            &[&run_id],
        )
        .await?;

    let hooks: Vec<WorkflowHookRecord> = hook_rows
        .into_iter()
        .map(|r| WorkflowHookRecord {
            run_id: r.get("run_id"),
            hook_id: r.get("hook_id"),
            token: r.get("token"),
            owner_id: r.get("owner_id"),
            project_id: r.get("project_id"),
            environment: r.get("environment"),
            metadata: r.get("metadata"),
            metadata_cbor_b64: opt_bytes_to_b64(r.get("metadata_cbor")),
            is_webhook: r.get("is_webhook"),
            created_at: r.get("created_at"),
        })
        .collect();

    let wait_rows = tx
        .query(
            "SELECT wait_id, run_id, status::text AS status, resume_at, completed_at, created_at, updated_at
             FROM workflow.workflow_waits
             WHERE run_id = $1
             ORDER BY created_at ASC, wait_id ASC",
            &[&run_id],
        )
        .await?;

    let waits: Vec<WorkflowWaitRecord> = wait_rows
        .into_iter()
        .map(|r| WorkflowWaitRecord {
            wait_id: r.get("wait_id"),
            run_id: r.get("run_id"),
            status: r.get("status"),
            resume_at: r.get("resume_at"),
            completed_at: r.get("completed_at"),
            created_at: r.get("created_at"),
            updated_at: r.get("updated_at"),
        })
        .collect();

    let stream_rows = tx
        .query(
            "SELECT id, stream_id, run_id, eof, data, created_at
             FROM workflow.workflow_stream_chunks
             WHERE run_id = $1
             ORDER BY created_at ASC, id ASC",
            &[&run_id],
        )
        .await?;

    let stream_chunks: Vec<WorkflowStreamChunkRecord> = stream_rows
        .into_iter()
        .map(|r| {
            let raw: Vec<u8> = r.get("data");
            WorkflowStreamChunkRecord {
                id: r.get("id"),
                stream_id: r.get("stream_id"),
                run_id: r.get("run_id"),
                eof: r.get("eof"),
                data_b64: BASE64.encode(raw),
                created_at: r.get("created_at"),
            }
        })
        .collect();

    // Load indexed RuVector embeddings if `workflow_rv.trace_embeddings` exists.
    let mut vectors: Vec<TraceVectorRecord> = Vec::new();
    let mut causal_edges: Vec<CausalEdgeRecord> = Vec::new();

    let has_rv_schema: bool = tx
        .query_one(
            "SELECT EXISTS (
                SELECT 1 FROM information_schema.tables
                WHERE table_schema = 'workflow_rv' AND table_name = 'trace_embeddings'
             )",
            &[],
        )
        .await?
        .get(0);

    if has_rv_schema {
        let vec_rows = tx
            .query(
                "SELECT id, run_id, step_id, workflow_name, record_kind, status,
                        content_text, embedder_id, embedding::text AS embedding_text, metadata
                 FROM workflow_rv.trace_embeddings
                 WHERE run_id = $1
                 ORDER BY id ASC",
                &[&run_id],
            )
            .await?;

        for (idx, r) in vec_rows.into_iter().enumerate() {
            let emb_text: String = r.get("embedding_text");
            if let Some(embedding) = parse_ruvector_literal(&emb_text) {
                vectors.push(TraceVectorRecord {
                    vector_id: (idx + 1) as u64,
                    run_id: r.get("run_id"),
                    step_id: r.get("step_id"),
                    workflow_name: r.get("workflow_name"),
                    record_kind: r.get("record_kind"),
                    status: r.get("status"),
                    content_text: r.get("content_text"),
                    embedder_id: r.get("embedder_id"),
                    embedding,
                    metadata: r.get("metadata"),
                });
            }
        }

        let edge_rows = tx
            .query(
                "SELECT src_run_id, src_step_id, dst_run_id, dst_step_id, edge_type, weight, metadata
                 FROM workflow_rv.causal_edges
                 WHERE src_run_id = $1 OR dst_run_id = $1
                 ORDER BY id ASC",
                &[&run_id],
            )
            .await?;

        causal_edges = edge_rows
            .into_iter()
            .map(|r| CausalEdgeRecord {
                src_run_id: r.get("src_run_id"),
                src_step_id: r.get("src_step_id"),
                dst_run_id: r.get("dst_run_id"),
                dst_step_id: r.get("dst_step_id"),
                edge_type: r.get("edge_type"),
                weight: r.get("weight"),
                metadata: r.get("metadata"),
            })
            .collect();
    }

    tx.commit().await?;

    // Synthesize vectors on the fly if none were indexed yet, so the `.rvf` container is always searchable.
    if vectors.is_empty() {
        let mut next_id = 1u64;
        let run_summary = format!(
            "workflow={} | status={}{}{}",
            run.name,
            run.status,
            run.error
                .as_ref()
                .map(|e| format!(" | error={e}"))
                .unwrap_or_default(),
            run.error_code
                .as_ref()
                .map(|c| format!(" | error_code={c}"))
                .unwrap_or_default(),
        );
        vectors.push(TraceVectorRecord {
            vector_id: next_id,
            run_id: run.id.clone(),
            step_id: String::new(),
            workflow_name: run.name.clone(),
            record_kind: "run_summary".into(),
            status: run.status.clone(),
            content_text: run_summary.clone(),
            embedder_id: embedder.id().to_string(),
            embedding: embedder.embed(&run_summary),
            metadata: serde_json::json!({ "deploymentId": run.deployment_id }),
        });
        next_id += 1;

        for step in &steps {
            let is_err = step.status == "failed" || step.error.is_some();
            let text = format!(
                "workflow={} | step={} | status={} | attempt={}{}",
                run.name,
                step.step_name,
                step.status,
                step.attempt,
                step.error
                    .as_ref()
                    .map(|e| format!(" | error={e}"))
                    .unwrap_or_default()
            );
            vectors.push(TraceVectorRecord {
                vector_id: next_id,
                run_id: run.id.clone(),
                step_id: step.step_id.clone(),
                workflow_name: run.name.clone(),
                record_kind: if is_err { "step_error" } else { "step_output" }.into(),
                status: step.status.clone(),
                content_text: text.clone(),
                embedder_id: embedder.id().to_string(),
                embedding: embedder.embed(&text),
                metadata: serde_json::json!({ "stepName": step.step_name, "attempt": step.attempt }),
            });
            next_id += 1;
        }
    }

    let dimension = vectors
        .first()
        .map(|v| v.embedding.len())
        .unwrap_or_else(|| embedder.dim().max(DEFAULT_EMBEDDING_DIM));
    let embedder_id = vectors
        .first()
        .map(|v| v.embedder_id.clone())
        .unwrap_or_else(|| embedder.id().to_string());

    Ok(WorkflowSnapshot {
        schema_version: SNAPSHOT_SCHEMA_VERSION,
        exported_at: Utc::now(),
        encryption: EncryptionEnvelope::Plaintext,
        embedder_id,
        dimension,
        run,
        events,
        steps,
        hooks,
        waits,
        stream_chunks,
        vectors,
        causal_edges,
    })
}

/// Exports a single workflow run from `ruvector-postgres` into a sealed `.rvf` container
/// and records the cryptographic export receipt in `workflow_rv.rvf_exports`.
pub async fn export_run_to_rvf(
    client: &mut Client,
    run_id: &str,
    out_path: &Path,
    signing_key: Option<&SigningKey>,
) -> Result<SealedContainerReceipt> {
    apply_workflow_rv_schema(client).await?;
    let embedder = LocalHashEmbedder::default();
    let snapshot = load_run_snapshot(client, run_id, &embedder).await?;
    let receipt = seal_snapshot_to_rvf(&snapshot, out_path, signing_key)?;

    let export_id = Uuid::new_v4().to_string();
    client
        .execute(
            "INSERT INTO workflow_rv.rvf_exports (
                export_id, run_id, rvf_path, rvf_file_id, witness_root,
                signature, signer_pubkey, encryption_mode,
                event_count, step_count, vector_count
             )
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
            &[
                &export_id,
                &receipt.run_id,
                &receipt.rvf_path,
                &receipt.file_id.as_slice(),
                &receipt.witness_root.as_slice(),
                &receipt.signature.as_deref(),
                &receipt.signer_pubkey.as_deref(),
                &receipt.encryption_mode,
                &(receipt.event_count as i32),
                &(receipt.step_count as i32),
                &(receipt.vector_count as i32),
            ],
        )
        .await?;

    Ok(receipt)
}

/// Lists all terminal workflow runs that do not yet have a recorded `.rvf` export.
pub async fn list_unexported_terminal_runs(client: &Client) -> Result<Vec<String>> {
    let rows = client
        .query(
            "SELECT r.id
             FROM workflow.workflow_runs r
             LEFT JOIN workflow_rv.rvf_exports e ON e.run_id = r.id
             WHERE r.status::text IN ('completed', 'failed', 'cancelled')
               AND e.run_id IS NULL
             ORDER BY r.completed_at ASC NULLS LAST, r.created_at ASC",
            &[],
        )
        .await?;

    Ok(rows.into_iter().map(|r| r.get::<_, String>("id")).collect())
}

/// `<out_dir>/<run_id>.rvf`, for a run id that is safe as a file name.
///
/// Run ids come from the database, so anything but ASCII letters, digits, `_`
/// and `-` is refused.
fn archive_path(out_dir: &Path, run_id: &str) -> Result<PathBuf> {
    let safe = !run_id.is_empty()
        && run_id.len() <= 128
        && run_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'));
    if !safe {
        return Err(BridgeError::InvalidArgument(format!(
            "run id {run_id:?} is not safe as a file name"
        )));
    }
    Ok(out_dir.join(format!("{run_id}.rvf")))
}

/// Exports all unexported terminal runs to `<out_dir>/<run_id>.rvf`.
pub async fn export_all_unexported_runs(
    client: &mut Client,
    out_dir: &Path,
    signing_key: Option<&SigningKey>,
) -> Result<Vec<SealedContainerReceipt>> {
    apply_workflow_rv_schema(client).await?;
    std::fs::create_dir_all(out_dir)?;
    let run_ids = list_unexported_terminal_runs(client).await?;
    let mut receipts = Vec::with_capacity(run_ids.len());
    for run_id in run_ids {
        // One hostile id must not stop the rest of the batch.
        let out_path = match archive_path(out_dir, &run_id) {
            Ok(path) => path,
            Err(e) => {
                warn!("skipping run: {e}");
                continue;
            }
        };
        let receipt = export_run_to_rvf(client, &run_id, &out_path, signing_key).await?;
        receipts.push(receipt);
    }
    Ok(receipts)
}

#[derive(Debug, Clone)]
pub struct HydrateReport {
    pub run_id: String,
    pub witness_root_hex: String,
    pub hydrated_vectors: usize,
    pub hydrated_edges: usize,
}

/// Verifies a sealed `.rvf` container offline and then hydrates its vectors,
/// causal edges, and full witnessed snapshot into a target `ruvector-postgres` instance.
pub async fn hydrate_rvf_to_pg(
    client: &mut Client,
    rvf_path: &Path,
    expected_pubkey: Option<&[u8; 32]>,
) -> Result<HydrateReport> {
    let verified = verify_rvf_container(rvf_path, expected_pubkey)?;
    apply_workflow_rv_schema(client).await?;

    let snap = &verified.snapshot;
    let tx = client.transaction().await?;

    let mut hydrated_vectors = 0usize;
    for vec_rec in &snap.vectors {
        let vec_lit = format_ruvector_literal(&vec_rec.embedding);
        tx.execute(
            "INSERT INTO workflow_rv.trace_embeddings (
                run_id, step_id, workflow_name, record_kind, status,
                content_text, embedder_id, embedding, metadata, updated_at
             )
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8::text::ruvector, $9, now())
             ON CONFLICT (run_id, step_id, record_kind)
             DO UPDATE SET
                workflow_name = EXCLUDED.workflow_name,
                status        = EXCLUDED.status,
                content_text  = EXCLUDED.content_text,
                embedder_id   = EXCLUDED.embedder_id,
                embedding     = EXCLUDED.embedding,
                metadata      = EXCLUDED.metadata,
                updated_at    = now()",
            &[
                &vec_rec.run_id,
                &vec_rec.step_id,
                &vec_rec.workflow_name,
                &vec_rec.record_kind,
                &vec_rec.status,
                &vec_rec.content_text,
                &vec_rec.embedder_id,
                &vec_lit,
                &vec_rec.metadata,
            ],
        )
        .await?;
        hydrated_vectors += 1;
    }

    let mut hydrated_edges = 0usize;
    for edge in &snap.causal_edges {
        tx.execute(
            "INSERT INTO workflow_rv.causal_edges (
                src_run_id, src_step_id, dst_run_id, dst_step_id, edge_type, weight, metadata
             )
             VALUES ($1, $2, $3, $4, $5, $6, $7)
             ON CONFLICT (src_run_id, src_step_id, dst_run_id, dst_step_id, edge_type)
             DO UPDATE SET weight = EXCLUDED.weight, metadata = EXCLUDED.metadata",
            &[
                &edge.src_run_id,
                &edge.src_step_id,
                &edge.dst_run_id,
                &edge.dst_step_id,
                &edge.edge_type,
                &edge.weight,
                &edge.metadata,
            ],
        )
        .await?;
        hydrated_edges += 1;
    }

    let snap_json: Value = serde_json::to_value(snap)?;
    let witness_root_bytes = hex::decode(&verified.witness_root_hex).unwrap_or_default();
    let source_path = rvf_path.display().to_string();

    tx.execute(
        "INSERT INTO workflow_rv.hydrated_snapshots (
            run_id, workflow_name, status, witness_root, snapshot_json, source_rvf_path, hydrated_at
         )
         VALUES ($1, $2, $3, $4, $5, $6, now())
         ON CONFLICT (run_id)
         DO UPDATE SET
            workflow_name   = EXCLUDED.workflow_name,
            status          = EXCLUDED.status,
            witness_root    = EXCLUDED.witness_root,
            snapshot_json   = EXCLUDED.snapshot_json,
            source_rvf_path = EXCLUDED.source_rvf_path,
            hydrated_at     = now()",
        &[
            &snap.run.id,
            &snap.run.name,
            &snap.run.status,
            &witness_root_bytes.as_slice(),
            &snap_json,
            &source_path,
        ],
    )
    .await?;

    tx.commit().await?;

    Ok(HydrateReport {
        run_id: snap.run.id.clone(),
        witness_root_hex: verified.witness_root_hex,
        hydrated_vectors,
        hydrated_edges,
    })
}

/// Long-running automatic archival daemon:
/// 1. Backfills all unexported terminal runs into `<out_dir>/<run_id>.rvf`
/// 2. Subscribes to PostgreSQL `LISTEN workflow_rv_terminal_run` on a dedicated session connection
/// 3. Immediately seals each newly completed/failed/cancelled run into an `.rvf` container
/// 4. Runs a periodic backstop sweep every `sweep_interval` in case notifications were missed
pub async fn watch_and_archive_terminal_runs(
    database_url: &str,
    out_dir: PathBuf,
    signing_key: Option<SigningKey>,
    sweep_interval: Duration,
) -> Result<()> {
    std::fs::create_dir_all(&out_dir)?;

    let mut worker_client = connect_pg(database_url).await?;
    apply_workflow_rv_schema(&worker_client).await?;

    // Dedicated session connection for LISTEN/NOTIFY
    let (listen_client, mut listen_conn) = tokio_postgres::connect(database_url, NoTls).await?;
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();

    tokio::spawn(async move {
        while let Some(msg) = poll_fn(|cx| listen_conn.poll_message(cx)).await {
            match msg {
                Ok(AsyncMessage::Notification(notif)) => {
                    let _ = tx.send(notif.payload().to_string());
                }
                Ok(_) => {}
                Err(e) => {
                    error!("LISTEN connection error: {e}");
                    break;
                }
            }
        }
    });

    listen_client
        .batch_execute("LISTEN workflow_rv_terminal_run;")
        .await?;

    // Initial backfill
    let initial =
        export_all_unexported_runs(&mut worker_client, &out_dir, signing_key.as_ref()).await?;
    info!(
        "initial backfill exported {} terminal run(s) to {}",
        initial.len(),
        out_dir.display()
    );

    let mut ticker = tokio::time::interval(sweep_interval);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    info!(
        "watching `workflow_rv_terminal_run` -> sealing .rvf archives in {}",
        out_dir.display()
    );

    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {
                info!("shutting down auto-archiver");
                break;
            }
            maybe_run_id = rx.recv() => {
                match maybe_run_id {
                    Some(run_id) => {
                        let out_path = match archive_path(&out_dir, &run_id) {
                            Ok(path) => path,
                            Err(e) => {
                                warn!("skipping run: {e}");
                                continue;
                            }
                        };
                        match export_run_to_rvf(&mut worker_client, &run_id, &out_path, signing_key.as_ref()).await {
                            Ok(r) => info!(
                                "sealed run={} status={} events={} vectors={} root={} -> {}",
                                r.run_id,
                                r.status,
                                r.event_count,
                                r.vector_count,
                                hex::encode(r.witness_root),
                                r.rvf_path
                            ),
                            Err(e) => warn!("failed to seal run {run_id}: {e}"),
                        }
                    }
                    None => {
                        warn!("LISTEN stream closed; stopping watch loop");
                        break;
                    }
                }
            }
            _ = ticker.tick() => {
                match export_all_unexported_runs(&mut worker_client, &out_dir, signing_key.as_ref()).await {
                    Ok(batch) if !batch.is_empty() => {
                        info!("backstop sweep sealed {} run(s)", batch.len());
                    }
                    Ok(_) => {}
                    Err(e) => warn!("backstop sweep error: {e}"),
                }
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archive_path_accepts_only_plain_names() {
        let dir = Path::new("out");
        assert_eq!(
            archive_path(dir, "wrun_01-ab").unwrap(),
            dir.join("wrun_01-ab.rvf")
        );
        let long = "a".repeat(129);
        for bad in [
            "",
            "..",
            "../x",
            "a/b",
            "a\\b",
            "/etc/passwd",
            "a.b",
            "a\0b",
            &long,
        ] {
            assert!(archive_path(dir, bad).is_err(), "accepted {bad:?}");
        }
    }
}
