use ed25519_dalek::SigningKey;
use serde_json::json;
use tempfile::TempDir;
use weftos_workflow_rvf::{
    verify_live_rvf_file, CreateEventInput, LiveRvfWorld, LiveWorldError, SearchEngine,
};

fn ev(
    run_id: Option<&str>,
    event_type: &str,
    correlation_id: Option<&str>,
    event_data: Option<serde_json::Value>,
) -> CreateEventInput {
    CreateEventInput {
        run_id: run_id.map(str::to_string),
        event_type: event_type.to_string(),
        correlation_id: correlation_id.map(str::to_string),
        event_data,
        spec_version: Some(3),
        in_band: None,
        expected_seq_in_band: None,
        consumed_through: None,
        resume_id: None,
        resolve_data: None,
        occurred_at: None,
    }
}

#[test]
fn live_cow_branching_and_three_engine_search() {
    let dir = TempDir::new().unwrap();
    let parent_path = dir.path().join("parent.rvf");
    let child_path = dir.path().join("child.rvf");
    let grandchild_path = dir.path().join("grandchild.rvf");
    let signing_key = SigningKey::from_bytes(&[0x7Au8; 32]);
    let public_key = signing_key.verifying_key();

    // 1. Run workflows directly inside a live `.rvf` container (zero Postgres, zero SQLite)
    let mut parent = LiveRvfWorld::open_or_create(&parent_path, Some(signing_key.clone())).unwrap();

    // Create a completed reference run about payment fraud detection
    let fraud_run = parent
        .create_event(ev(
            Some("wrun_fraud_001"),
            "run_created",
            None,
            Some(json!({
                "deploymentId": "dep_live_1",
                "workflowName": "paymentFraudScreening",
                "input": { "merchant": "stripe_eu", "reason": "velocity_anomaly_detected" }
            })),
        ))
        .unwrap();
    assert_eq!(fraud_run.run.as_ref().unwrap().status, "pending");

    parent
        .create_event(ev(Some("wrun_fraud_001"), "run_started", None, None))
        .unwrap();
    parent
        .create_event(ev(
            Some("wrun_fraud_001"),
            "step_created",
            Some("step_fraud_check"),
            Some(json!({ "stepName": "scoreStripeCardVelocity", "input": { "card": "4242" } })),
        ))
        .unwrap();
    parent
        .create_event(ev(
            Some("wrun_fraud_001"),
            "step_started",
            Some("step_fraud_check"),
            None,
        ))
        .unwrap();
    parent
        .create_event(ev(
            Some("wrun_fraud_001"),
            "step_completed",
            Some("step_fraud_check"),
            Some(json!({ "result": { "riskScore": 0.94, "verdict": "block_card_velocity" } })),
        ))
        .unwrap();
    parent
        .create_event(ev(
            Some("wrun_fraud_001"),
            "run_completed",
            None,
            Some(json!({ "output": { "blocked": true, "reason": "high_fraud_velocity" } })),
        ))
        .unwrap();

    // Create a second run that pauses on a human-approval hook — this is the run we will COW-fork!
    parent
        .create_event(ev(
            Some("wrun_deploy_fork"),
            "run_created",
            None,
            Some(json!({
                "deploymentId": "dep_live_1",
                "workflowName": "canaryRolloutApproval",
                "input": { "release": "v0.8.7", "region": "us-east-1" }
            })),
        ))
        .unwrap();
    parent
        .create_event(ev(Some("wrun_deploy_fork"), "run_started", None, None))
        .unwrap();
    parent
        .create_event(ev(
            Some("wrun_deploy_fork"),
            "hook_created",
            Some("hook_approval_1"),
            Some(json!({
                "token": "approve-release-v0.8.7",
                "metadata": { "gate": "prod-canary" }
            })),
        ))
        .unwrap();

    // Test in-band fence: stale expectedSeqInBand must fail with 412 InBandSuperseded
    let run_before_fence = parent.get_run("wrun_deploy_fork", None).unwrap();
    let stale_err = parent
        .create_event(CreateEventInput {
            run_id: Some("wrun_deploy_fork".to_string()),
            event_type: "step_created".to_string(),
            correlation_id: Some("step_stale".to_string()),
            event_data: Some(json!({ "stepName": "shouldNotWrite", "input": {} })),
            spec_version: Some(3),
            in_band: Some(true),
            expected_seq_in_band: Some((run_before_fence.seq_in_band + 99) as i64),
            consumed_through: None,
            resume_id: None,
            resolve_data: None,
            occurred_at: None,
        })
        .unwrap_err();
    match stale_err {
        LiveWorldError::InBandSuperseded { seq_in_band, .. } => {
            assert_eq!(seq_in_band, run_before_fence.seq_in_band);
        }
        other => panic!("expected InBandSuperseded, got {other:?}"),
    }

    // 2. Copy-on-Write branch the live RVF store mid-workflow!
    let branch_report = parent.branch_cow(&child_path).unwrap();
    assert!(branch_report.is_cow_child);
    assert_eq!(branch_report.lineage_depth, 1);
    assert_eq!(branch_report.inherited_runs, 2);
    assert!(child_path.exists());

    // 3. Diverge PARENT (approve rollout) vs COW CHILD (rollback rollout)
    parent
        .create_event(ev(
            Some("wrun_deploy_fork"),
            "hook_received",
            Some("hook_approval_1"),
            Some(json!({ "payload": { "decision": "APPROVE_CANARY_100PCT" } })),
        ))
        .unwrap();
    parent
        .create_event(ev(
            Some("wrun_deploy_fork"),
            "run_completed",
            None,
            Some(json!({ "output": { "deployed": true, "branch": "parent-approved" } })),
        ))
        .unwrap();

    let mut child = LiveRvfWorld::open_or_create(&child_path, Some(signing_key)).unwrap();
    let child_stats = child.stats();
    assert!(child_stats.is_cow_child);
    assert_eq!(child_stats.lineage_depth, 1);

    // U5a safety rail: depth-2 COW branch must be cleanly refused
    let depth2_err = child.branch_cow(&grandchild_path).unwrap_err();
    assert!(
        depth2_err.to_string().contains("depth"),
        "expected depth-2 refusal, got: {depth2_err}"
    );

    // Resume the SAME suspended hook in the COW child with a different decision!
    child
        .create_event(ev(
            Some("wrun_deploy_fork"),
            "hook_received",
            Some("hook_approval_1"),
            Some(json!({ "payload": { "decision": "ROLLBACK_IMMEDIATELY" } })),
        ))
        .unwrap();
    child
        .create_event(ev(
            Some("wrun_deploy_fork"),
            "run_completed",
            None,
            Some(json!({ "output": { "deployed": false, "branch": "cow-child-rolled-back" } })),
        ))
        .unwrap();

    let parent_final = parent.get_run("wrun_deploy_fork", None).unwrap();
    let child_final = child.get_run("wrun_deploy_fork", None).unwrap();
    assert_eq!(
        parent_final.output.as_ref().unwrap()["branch"],
        "parent-approved"
    );
    assert_eq!(
        child_final.output.as_ref().unwrap()["branch"],
        "cow-child-rolled-back"
    );

    // 4. Test all 3 vector search engines live inside the RVF container!
    for engine in [
        SearchEngine::Hnsw,
        SearchEngine::RabitQ,
        SearchEngine::DiskAnn,
    ] {
        let hits = parent
            .search(
                "paymentFraudScreening velocity anomaly stripe card risk",
                engine,
                3,
                None,
                None,
            )
            .unwrap();
        assert!(!hits.is_empty(), "engine {engine:?} returned no hits");
        assert_eq!(
            hits[0].run_id, "wrun_fraud_001",
            "engine {engine:?} top-1 should match fraud run, got {:?}",
            hits[0]
        );
    }

    // Also verify DiskANN search works on the COW child and finds its diverged rollback trace!
    let child_hits = child
        .search(
            "canaryRolloutApproval ROLLBACK_IMMEDIATELY cow-child-rolled-back",
            SearchEngine::DiskAnn,
            3,
            None,
            None,
        )
        .unwrap();
    assert!(!child_hits.is_empty());
    assert_eq!(child_hits[0].run_id, "wrun_deploy_fork");

    // 5. Independent SHAKE-256 witness chains on parent & child
    let parent_verify = parent.verify_live().unwrap();
    let child_verify = child.verify_live().unwrap();
    assert!(parent_verify.verified);
    assert!(child_verify.verified);
    assert_ne!(
        parent_verify.witness_root_hex,
        child_verify.witness_root_hex
    );

    // 6. Close both, reopen from single `.rvf` files alone (crash-recovery check), and verify offline
    parent.close().unwrap();
    child.close().unwrap();

    let reopened_parent = LiveRvfWorld::open_or_create(&parent_path, None).unwrap();
    assert_eq!(
        reopened_parent
            .get_run("wrun_deploy_fork", None)
            .unwrap()
            .output
            .unwrap()["branch"],
        "parent-approved"
    );
    reopened_parent.close().unwrap();

    let reopened_child = LiveRvfWorld::open_or_create(&child_path, None).unwrap();
    assert!(reopened_child.stats().is_cow_child);
    assert_eq!(reopened_child.stats().lineage_depth, 1);
    assert_eq!(
        reopened_child
            .get_run("wrun_deploy_fork", None)
            .unwrap()
            .output
            .unwrap()["branch"],
        "cow-child-rolled-back"
    );
    reopened_child.close().unwrap();

    let offline_parent = verify_live_rvf_file(&parent_path, Some(&public_key)).unwrap();
    let offline_child = verify_live_rvf_file(&child_path, Some(&public_key)).unwrap();
    assert!(offline_parent.verified);
    assert!(offline_child.verified);
    assert_ne!(
        offline_parent.witness_root_hex,
        offline_child.witness_root_hex
    );
}

/// The orchestrator carries on from an in-band write before it lands, so the
/// stored time has to be the one it sent; other writers get the world's clock.
#[test]
fn only_an_in_band_write_keeps_the_time_it_was_sent_with() {
    let dir = TempDir::new().unwrap();
    let mut world = LiveRvfWorld::open_or_create(&dir.path().join("w.rvf"), None).unwrap();
    let sent: chrono::DateTime<chrono::Utc> = "2020-01-02T03:04:05.678Z".parse().unwrap();
    world
        .create_event(ev(Some("wrun_t"), "run_created", None, None))
        .unwrap();

    let mut in_band = ev(Some("wrun_t"), "step_started", Some("step_1"), None);
    in_band.in_band = Some(true);
    in_band.expected_seq_in_band = Some(1);
    in_band.occurred_at = Some(sent);
    let written = world.create_event(in_band).unwrap();
    assert_eq!(written.event.created_at, sent);
    assert_eq!(written.step.unwrap().started_at, Some(sent));

    let mut out_of_band = ev(Some("wrun_t"), "step_completed", Some("step_1"), None);
    out_of_band.occurred_at = Some(sent);
    let written = world.create_event(out_of_band).unwrap();
    assert!(written.event.created_at > sent);

    let (events, ..) = world.list_events("wrun_t", None, None, None, None).unwrap();
    assert_eq!(events[1].created_at, sent);
}
