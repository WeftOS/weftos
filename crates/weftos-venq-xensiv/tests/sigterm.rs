mod support;

use support::*;

#[tokio::test]
async fn sigterm_runs_the_orderly_shutdown() {
    let dir = tempfile::tempdir().unwrap();
    let rs = sock(dir.path(), "r.sock");
    let (addr, broker, online) = fake_broker("weftos/venq/status").await;
    let router = fake_router(&rs, false, None, vec![]);
    let child = spawn_cog(&[
        "--router-socket", rs.to_str().unwrap(), "--mqtt", &addr, "--no-mesh", "--no-leaf", "--stats-interval", "0",
    ]);
    online.notified().await; // connected and `online` published
    sigterm(&child).await;
    let r = finish(child).await;
    assert_eq!(r.code, Some(0), "stderr: {}", r.stderr);
    assert!(r.stderr.contains("SIGTERM"), "{}", r.stderr);
    assert!(r.stderr.contains("final stats"), "{}", r.stderr);
    let seen = broker.await.unwrap();
    assert!(matches!(seen.last(), Some(Mqtt::Disconnect)), "{seen:?}");
    let offline = seen.iter().rev().find_map(|m| match m {
        Mqtt::Publish { topic, payload, retain } => Some((topic.clone(), payload.clone(), *retain)),
        _ => None,
    });
    assert_eq!(offline, Some(("weftos/venq/status".to_string(), b"offline".to_vec(), true)));
    router.await.unwrap();
}
