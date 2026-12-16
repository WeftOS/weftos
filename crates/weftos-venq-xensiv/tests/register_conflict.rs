mod support;

use support::*;

#[tokio::test]
async fn register_conflict_exits_nonzero_with_clear_message() {
    let dir = tempfile::tempdir().unwrap();
    let rs = sock(dir.path(), "r.sock");
    let router = fake_router(&rs, true, None, vec![]);
    let r = run_cog(&[
        "--router-socket", rs.to_str().unwrap(), "--dry-run", "--no-leaf", "--stats-interval", "0",
    ])
    .await;
    assert_eq!(r.code, Some(2), "stderr: {}", r.stderr);
    assert!(r.stderr.contains("refused to register `xensiv`"), "{}", r.stderr);
    assert!(r.stderr.contains("method already registered"), "{}", r.stderr);
    assert!(r.stderr.contains("xensiv-telemetry"), "names the conflicting app: {}", r.stderr);
    assert!(r.stdout.is_empty());
    router.await.unwrap();
}

#[tokio::test]
async fn bad_arguments_exit_64() {
    let r = run_cog(&["--node", "bad/node", "--dry-run"]).await;
    assert_eq!(r.code, Some(64));
    assert!(r.stderr.contains("--node"));
}

#[tokio::test]
async fn bad_mesh_topic_exits_64() {
    let r = run_cog(&["--mesh-topic", "bad topic!", "--dry-run"]).await;
    assert_eq!(r.code, Some(64));
    assert!(r.stderr.contains("--mesh-topic"));
}
