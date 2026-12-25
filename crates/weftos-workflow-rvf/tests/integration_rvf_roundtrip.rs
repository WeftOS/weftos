use chrono::Utc;
use ed25519_dalek::SigningKey;
use serde_json::json;
use tempfile::tempdir;

use weftos_workflow_rvf::{
    build_witness_bundle, compute_local_hash_embedding, connect_pg, export_run_to_rvf,
    hydrate_rvf_to_pg, query_rvf_container, seal_snapshot_to_rvf, verify_rvf_container,
    verify_witness_bundle, CausalEdgeRecord, EncryptionEnvelope, LocalHashEmbedder, TextEmbedder,
    TraceVectorRecord, WorkflowEventRecord, WorkflowHookRecord, WorkflowRunRecord,
    WorkflowSnapshot, WorkflowStepRecord, WorkflowStreamChunkRecord, WorkflowWaitRecord,
    DEFAULT_EMBEDDING_DIM, SNAPSHOT_SCHEMA_VERSION,
};

fn cosine_sim(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b.iter()).map(|(x, y)| x * y).sum()
}

fn sample_snapshot() -> WorkflowSnapshot {
    let now = Utc::now();
    let embedder = LocalHashEmbedder::default();

    let t1 = "workflow=invoice_pipeline | status=completed | total=4200 USD";
    let t2 = "workflow=invoice_pipeline | step=charge_stripe | status=failed | error=card_declined insufficient_funds";
    let t3 = "workflow=invoice_pipeline | step=send_receipt_email | status=completed | smtp=250_ok";

    WorkflowSnapshot {
        schema_version: SNAPSHOT_SCHEMA_VERSION,
        exported_at: now,
        encryption: EncryptionEnvelope::Plaintext,
        embedder_id: embedder.id().to_string(),
        dimension: DEFAULT_EMBEDDING_DIM,
        run: WorkflowRunRecord {
            id: "wrun_test_01".into(),
            name: "invoice_pipeline".into(),
            status: "completed".into(),
            deployment_id: "postgres".into(),
            spec_version: Some("11".into()),
            input: Some(json!({"invoiceId": "inv_99", "amountCents": 420000})),
            input_cbor_b64: None,
            output: Some(json!({"paid": true})),
            output_cbor_b64: None,
            error: None,
            error_cbor_b64: None,
            error_code: None,
            attributes: json!({"tenant": "acme"}),
            execution_context: None,
            created_at: now,
            updated_at: now,
            started_at: Some(now),
            completed_at: Some(now),
        },
        events: vec![
            WorkflowEventRecord {
                id: "ev_01".into(),
                run_id: "wrun_test_01".into(),
                event_type: "run_created".into(),
                correlation_id: None,
                spec_version: Some(11),
                payload: Some(json!({"invoiceId": "inv_99"})),
                payload_cbor_b64: None,
                created_at: now,
            },
            WorkflowEventRecord {
                id: "ev_02".into(),
                run_id: "wrun_test_01".into(),
                event_type: "step_failed".into(),
                correlation_id: Some("step_01".into()),
                spec_version: Some(11),
                payload: Some(json!({"error": "card_declined"})),
                payload_cbor_b64: None,
                created_at: now,
            },
            WorkflowEventRecord {
                id: "ev_03".into(),
                run_id: "wrun_test_01".into(),
                event_type: "run_completed".into(),
                correlation_id: None,
                spec_version: Some(11),
                payload: Some(json!({"paid": true})),
                payload_cbor_b64: None,
                created_at: now,
            },
        ],
        steps: vec![
            WorkflowStepRecord {
                run_id: "wrun_test_01".into(),
                step_id: "step_01".into(),
                step_name: "charge_stripe".into(),
                status: "failed".into(),
                attempt: 1,
                spec_version: Some(11),
                input: Some(json!({"amountCents": 420000})),
                input_cbor_b64: None,
                output: None,
                output_cbor_b64: None,
                error: Some("card_declined insufficient_funds".into()),
                error_cbor_b64: None,
                created_at: now,
                updated_at: now,
                started_at: Some(now),
                completed_at: Some(now),
            },
            WorkflowStepRecord {
                run_id: "wrun_test_01".into(),
                step_id: "step_02".into(),
                step_name: "send_receipt_email".into(),
                status: "completed".into(),
                attempt: 1,
                spec_version: Some(11),
                input: Some(json!({"to": "billing@acme.test"})),
                input_cbor_b64: None,
                output: Some(json!({"smtp": "250_ok"})),
                output_cbor_b64: None,
                error: None,
                error_cbor_b64: None,
                created_at: now,
                updated_at: now,
                started_at: Some(now),
                completed_at: Some(now),
            },
        ],
        hooks: vec![WorkflowHookRecord {
            run_id: "wrun_test_01".into(),
            hook_id: "hook_01".into(),
            token: "approval:inv_99".into(),
            owner_id: "owner_1".into(),
            project_id: "proj_1".into(),
            environment: "prod".into(),
            metadata: Some(json!({"approver": "finance"})),
            metadata_cbor_b64: None,
            is_webhook: Some(false),
            created_at: now,
        }],
        waits: vec![WorkflowWaitRecord {
            wait_id: "wait_01".into(),
            run_id: "wrun_test_01".into(),
            status: "completed".into(),
            resume_at: Some(now),
            completed_at: Some(now),
            created_at: now,
            updated_at: now,
        }],
        stream_chunks: vec![WorkflowStreamChunkRecord {
            id: "chk_01".into(),
            stream_id: "stdout".into(),
            run_id: Some("wrun_test_01".into()),
            eof: true,
            data_b64: "aGVsbG8=".into(),
            created_at: now,
        }],
        vectors: vec![
            TraceVectorRecord {
                vector_id: 1,
                run_id: "wrun_test_01".into(),
                step_id: String::new(),
                workflow_name: "invoice_pipeline".into(),
                record_kind: "run_summary".into(),
                status: "completed".into(),
                content_text: t1.into(),
                embedder_id: embedder.id().to_string(),
                embedding: embedder.embed(t1),
                metadata: json!({}),
            },
            TraceVectorRecord {
                vector_id: 2,
                run_id: "wrun_test_01".into(),
                step_id: "step_01".into(),
                workflow_name: "invoice_pipeline".into(),
                record_kind: "step_error".into(),
                status: "failed".into(),
                content_text: t2.into(),
                embedder_id: embedder.id().to_string(),
                embedding: embedder.embed(t2),
                metadata: json!({"stepName": "charge_stripe"}),
            },
            TraceVectorRecord {
                vector_id: 3,
                run_id: "wrun_test_01".into(),
                step_id: "step_02".into(),
                workflow_name: "invoice_pipeline".into(),
                record_kind: "step_output".into(),
                status: "completed".into(),
                content_text: t3.into(),
                embedder_id: embedder.id().to_string(),
                embedding: embedder.embed(t3),
                metadata: json!({"stepName": "send_receipt_email"}),
            },
        ],
        causal_edges: vec![CausalEdgeRecord {
            src_run_id: "wrun_test_01".into(),
            src_step_id: "step_01".into(),
            dst_run_id: "wrun_test_01".into(),
            dst_step_id: "step_02".into(),
            edge_type: "step_sequence".into(),
            weight: 1.0,
            metadata: json!({}),
        }],
    }
}

#[test]
fn test_local_embedder_deterministic_and_semantic() {
    let a =
        compute_local_hash_embedding("stripe payment card declined error", DEFAULT_EMBEDDING_DIM);
    let b =
        compute_local_hash_embedding("stripe payment card declined error", DEFAULT_EMBEDDING_DIM);
    let near = compute_local_hash_embedding("stripe card declined failure", DEFAULT_EMBEDDING_DIM);
    let far = compute_local_hash_embedding(
        "kubernetes pod scheduled gpu cluster",
        DEFAULT_EMBEDDING_DIM,
    );

    assert_eq!(a, b);
    assert!((cosine_sim(&a, &b) - 1.0).abs() < 1e-5);
    assert!(
        cosine_sim(&a, &near) > cosine_sim(&a, &far) + 0.25,
        "related text must score much higher than unrelated text"
    );
}

#[test]
fn test_seal_verify_query_and_tamper_detection() {
    let dir = tempdir().unwrap();
    let rvf_path = dir.path().join("invoice_run.rvf");
    let snapshot = sample_snapshot();
    let sk = SigningKey::from_bytes(&[7u8; 32]);
    let expected_pk = sk.verifying_key().to_bytes();

    // 1. Seal & freeze `.rvf` container
    let receipt = seal_snapshot_to_rvf(&snapshot, &rvf_path, Some(&sk)).unwrap();
    assert_eq!(receipt.run_id, "wrun_test_01");
    assert_eq!(receipt.event_count, 3);
    assert_eq!(receipt.step_count, 2);
    assert_eq!(receipt.vector_count, 3);
    assert_eq!(receipt.witness_entries, 6); // 1 run + 3 events + 1 vec digest + 1 seal

    // 2. Verify offline with expected public key
    let verified = verify_rvf_container(&rvf_path, Some(&expected_pk)).unwrap();
    assert!(verified.signed);
    assert_eq!(verified.run_id, "wrun_test_01");
    assert_eq!(verified.snapshot.hooks.len(), 1);
    assert_eq!(verified.snapshot.waits.len(), 1);
    assert_eq!(verified.snapshot.stream_chunks.len(), 1);

    // 3. Reject wrong expected public key
    let wrong_pk = [9u8; 32];
    assert!(verify_rvf_container(&rvf_path, Some(&wrong_pk)).is_err());

    // 4. Offline semantic HNSW query (no Postgres!)
    let hits = query_rvf_container(
        &rvf_path,
        "stripe card_declined insufficient_funds",
        3,
        None,
    )
    .unwrap();
    assert!(!hits.is_empty());
    assert_eq!(hits[0].step_id, "step_01");
    assert_eq!(hits[0].record_kind, "step_error");

    // 5. Tamper test A: modify 1 event byte in witness verification -> MUST FAIL
    let canonical = serde_json::to_vec(&snapshot).unwrap();
    let bundle = build_witness_bundle(&snapshot, &canonical, Some(&sk)).unwrap();
    let mut tampered = snapshot.clone();
    tampered.events[1].event_type = "step_completed".into();
    let tampered_bytes = serde_json::to_vec(&tampered).unwrap();
    assert!(verify_witness_bundle(
        &tampered,
        &tampered_bytes,
        &bundle.chain_bytes,
        &bundle.witness_root,
        bundle.signature.as_ref().map(|s| s.as_slice()),
        bundle.signer_pubkey.as_ref().map(|p| p.as_slice()),
    )
    .is_err());

    // 6. Tamper test B: flip 1 byte inside the serialized snapshot in the `.rvf` file on disk -> MUST FAIL
    let mut file_bytes = std::fs::read(&rvf_path).unwrap();
    let needle = b"card_declined";
    let pos = file_bytes
        .windows(needle.len())
        .position(|w| w == needle)
        .expect("needle should exist in plaintext snapshot inside .rvf");
    file_bytes[pos] ^= 0x01;
    let tampered_path = dir.path().join("invoice_run_tampered.rvf");
    std::fs::write(&tampered_path, &file_bytes).unwrap();
    assert!(
        verify_rvf_container(&tampered_path, Some(&expected_pk)).is_err(),
        "1-byte flip inside .rvf container MUST fail cryptographic verification"
    );
}

#[tokio::test]
async fn test_live_postgres_export_verify_hydrate_roundtrip() {
    let Ok(database_url) = std::env::var("WORKFLOW_POSTGRES_URL") else {
        eprintln!("skipping live postgres test (WORKFLOW_POSTGRES_URL not set)");
        return;
    };

    let mut client = connect_pg(&database_url).await.unwrap();
    let row = client
        .query_opt(
            "SELECT id FROM workflow.workflow_runs WHERE status::text = 'completed' ORDER BY created_at DESC LIMIT 1",
            &[],
        )
        .await
        .unwrap();

    let Some(row) = row else {
        eprintln!("skipping live postgres test (no completed runs in workflow.workflow_runs)");
        return;
    };
    let run_id: String = row.get("id");

    let dir = tempdir().unwrap();
    let out_path = dir.path().join(format!("{run_id}.rvf"));
    let sk = SigningKey::from_bytes(&[42u8; 32]);
    let pk = sk.verifying_key().to_bytes();

    let receipt = export_run_to_rvf(&mut client, &run_id, &out_path, Some(&sk))
        .await
        .unwrap();
    assert_eq!(receipt.run_id, run_id);

    let verified = verify_rvf_container(&out_path, Some(&pk)).unwrap();
    assert_eq!(verified.witness_root_hex, hex::encode(receipt.witness_root));

    let hits = query_rvf_container(&out_path, "workflow completed", 2, None).unwrap();
    assert!(!hits.is_empty());

    let report = hydrate_rvf_to_pg(&mut client, &out_path, Some(&pk))
        .await
        .unwrap();
    assert_eq!(report.run_id, run_id);
    assert_eq!(report.witness_root_hex, verified.witness_root_hex);
    assert!(report.hydrated_vectors >= 1);
}
