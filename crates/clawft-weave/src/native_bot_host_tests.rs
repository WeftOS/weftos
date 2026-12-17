//! The bot host with a fake launcher: start with grants, directory, stop,
//! restart keeps the identity, hard limits refused at start.

use std::sync::Mutex as StdMutex;

use clawft_types::mesh_bot::{GrantRequest, GrantVerdict};

use clawft_kernel::mesh_bot::NoJournal;

use super::*;

#[derive(Default)]
struct Fake {
    next: StdMutex<u64>,
    live: StdMutex<Vec<u64>>,
}

#[async_trait]
impl AgentLauncher for Fake {
    async fn spawn(&self, _spec: &AgentSpec) -> Result<u64, RuntimeError> {
        let mut n = self.next.lock().unwrap();
        *n += 1;
        self.live.lock().unwrap().push(*n);
        Ok(*n)
    }
    async fn stop(&self, pid: u64, _g: Duration) -> Result<(), RuntimeError> {
        self.live.lock().unwrap().retain(|p| *p != pid);
        Ok(())
    }
    fn alive(&self, pid: u64) -> bool {
        self.live.lock().unwrap().contains(&pid)
    }
}

fn host(dir: &Path, fake: Arc<Fake>) -> BotHost {
    let grants = Arc::new(
        GrantRegistry::open(dir, Arc::new(ApproverSet::default()), Arc::new(NoJournal)).unwrap(),
    );
    BotHost::build("node-pg", dir, grants, fake, Arc::new(NoJournal), None).unwrap()
}

fn order(name: &str, grants: &[&str]) -> BotStartOrder {
    BotStartOrder {
        uri: BotUri::parse(&format!("weftos://mesh.bot.{name}")).unwrap(),
        definition: "developer".into(),
        definition_version: None,
        engine: clawft_types::mesh_bot::BotEngine::Native,
        grants: grants.iter().map(|g| GrantRequest::auto(g)).collect(),
    }
}

#[tokio::test]
async fn start_installs_grants_lists_the_bot_and_stop_marks_it_dead() {
    let d = tempfile::tempdir().unwrap();
    let fake = Arc::new(Fake::default());
    let h = host(d.path(), fake.clone());
    let rec = h
        .start(&order("dev", &["tool.exec", "fs.read"]), "node-mac")
        .await
        .unwrap();
    assert_eq!(rec.state, BotState::Running);
    assert_eq!(rec.node_id, "node-pg");
    assert_eq!(rec.grants.len(), 2);
    assert!(rec.grants.iter().all(|g| g.grantor
        == Grantor::Controller {
            node_id: "node-mac".into()
        }));
    assert_eq!(
        h.grants.check(&rec.key_id, "tool.exec", None, Utc::now()),
        GrantVerdict::Allow
    );
    assert!(matches!(
        h.grants
            .check(&rec.key_id, "net.egress.any", None, Utc::now()),
        GrantVerdict::Deny { .. }
    ));

    let listed = h.list();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].uri, rec.uri);
    assert!(
        h.start(&order("dev", &[]), "node-mac").await.is_err(),
        "already running"
    );

    let stopped = h.stop(&rec.uri, "node-mac").await.unwrap();
    assert_eq!(stopped.state, BotState::Dead);
    assert!(fake.live.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_bot_keeps_its_key_across_a_host_restart() {
    let d = tempfile::tempdir().unwrap();
    let first = host(d.path(), Arc::new(Fake::default()))
        .start(&order("dev", &[]), "c")
        .await
        .unwrap();
    let second_host = host(d.path(), Arc::new(Fake::default()));
    // After a restart the record is dead until started again.
    assert_eq!(
        second_host.lookup(&first.uri).unwrap().state,
        BotState::Dead
    );
    let second = second_host.start(&order("dev", &[]), "c").await.unwrap();
    assert_eq!(first.key_id, second.key_id);
}

#[tokio::test]
async fn a_start_order_with_a_hard_limit_is_refused_and_nothing_runs() {
    let d = tempfile::tempdir().unwrap();
    let fake = Arc::new(Fake::default());
    let h = host(d.path(), fake.clone());
    let e = h
        .start(&order("dev", &["repo.trunk.write"]), "c")
        .await
        .unwrap_err();
    assert!(e.contains("hard limit"), "{e}");
    assert!(fake.live.lock().unwrap().is_empty());
    assert!(h.list().is_empty());
}

#[tokio::test]
async fn a_dead_process_shows_as_dead_in_the_listing() {
    let d = tempfile::tempdir().unwrap();
    let fake = Arc::new(Fake::default());
    let h = host(d.path(), fake.clone());
    let rec = h.start(&order("dev", &[]), "c").await.unwrap();
    fake.live.lock().unwrap().clear();
    let r = h.lookup(&rec.uri).unwrap();
    assert_eq!(r.state, BotState::Dead);
    assert_eq!(r.reason.as_deref(), Some("process is gone"));
    // It can be started again after it died.
    assert_eq!(
        h.start(&order("dev", &[]), "c").await.unwrap().state,
        BotState::Running
    );
}

#[tokio::test]
async fn tapestry_engine_is_refused_until_phase_c() {
    let d = tempfile::tempdir().unwrap();
    let h = host(d.path(), Arc::new(Fake::default()));
    let mut o = order("t", &[]);
    o.engine = clawft_types::mesh_bot::BotEngine::Tapestry;
    let e = h.start(&o, "c").await.unwrap_err();
    assert!(e.contains("no launcher"), "{e}");
}

/// Missing chain record: a daemon without a chain gets no bot host, so no
/// start, stop or grant can happen unrecorded.
#[test]
fn no_chain_means_no_bot_host() {
    let e = journal_for(None)
        .err()
        .expect("a host without a chain must be refused");
    assert!(e.contains("need the chain"), "{e}");
}

/// Grant escalation across starts: a restart with a narrower order does not
/// keep the wider set of an earlier start, and a stopped bot holds no
/// controller grant.
#[tokio::test]
async fn a_restart_replaces_the_controller_grant_set_and_stop_clears_it() {
    let d = tempfile::tempdir().unwrap();
    let fake = Arc::new(Fake::default());
    let h = host(d.path(), fake.clone());
    let wide = h
        .start(&order("dev", &["tool.exec", "fs.read"]), "c")
        .await
        .unwrap();
    h.stop(&wide.uri, "c").await.unwrap();
    assert!(
        h.grants.list(&wide.key_id, Utc::now()).is_empty(),
        "a stopped bot kept its grants"
    );

    // Re-grant out of band (as a crash would leave them), then restart narrower.
    h.grants
        .grant(
            &Grantor::Controller {
                node_id: "c".into(),
            },
            &wide.key_id,
            &GrantRequest::auto("tool.exec"),
            None,
            Utc::now(),
        )
        .unwrap();
    let narrow = h.start(&order("dev", &["fs.read"]), "c").await.unwrap();
    let held: Vec<String> = h
        .grants
        .list(&narrow.key_id, Utc::now())
        .into_iter()
        .map(|g| g.capability)
        .collect();
    assert_eq!(held, vec!["fs.read".to_string()]);
    assert!(matches!(
        h.grants
            .check(&narrow.key_id, "tool.exec", None, Utc::now()),
        GrantVerdict::Deny { .. }
    ));
}
