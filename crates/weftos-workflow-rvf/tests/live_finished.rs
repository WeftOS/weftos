//! What recovery relies on: a finished run, step or wait stays finished when a
//! delivery repeats, and listing runs reaches every one.

use serde_json::{json, Value};
use tempfile::TempDir;
use weftos_workflow_rvf::{CreateEventInput, LiveRvfWorld, LiveWorldError};

fn event(run_id: &str, event_type: &str, correlation_id: Option<&str>) -> CreateEventInput {
    CreateEventInput {
        run_id: Some(run_id.to_string()),
        event_type: event_type.to_string(),
        correlation_id: correlation_id.map(str::to_string),
        event_data: None,
        spec_version: Some(9),
        in_band: None,
        expected_seq_in_band: None,
        consumed_through: None,
        resume_id: None,
        resolve_data: None,
        occurred_at: None,
    }
}

fn with_data(mut input: CreateEventInput, data: Value) -> CreateEventInput {
    input.event_data = Some(data);
    input
}

fn create_run(world: &mut LiveRvfWorld, run_id: &str) {
    world
        .create_event(with_data(
            event(run_id, "run_created", None),
            json!({ "workflowName": "finished" }),
        ))
        .unwrap();
}

fn events_of(world: &LiveRvfWorld, run_id: &str) -> Vec<String> {
    let (events, ..) = world.list_events(run_id, None, None, None, None).unwrap();
    events.into_iter().map(|e| e.event_type).collect()
}

#[test]
fn a_finished_run_keeps_its_first_outcome() {
    let dir = TempDir::new().unwrap();
    let mut world = LiveRvfWorld::open_or_create(&dir.path().join("w.rvf"), None).unwrap();
    create_run(&mut world, "wrun_a");
    let done = |output: &str| {
        with_data(
            event("wrun_a", "run_completed", None),
            json!({ "output": output }),
        )
    };
    world.create_event(done("first")).unwrap();
    let log = events_of(&world, "wrun_a");

    for again in [
        done("second"),
        event("wrun_a", "run_failed", None),
        event("wrun_a", "run_cancelled", None),
        event("wrun_a", "attr_set", None),
        event("wrun_a", "step_created", Some("step_late")),
        event("wrun_a", "step_retrying", Some("step_late")),
        event("wrun_a", "wait_created", Some("wait_late")),
    ] {
        let kind = again.event_type.clone();
        let err = world.create_event(again).unwrap_err();
        assert!(
            matches!(err, LiveWorldError::EntityConflict(_)),
            "{kind}: {err:?}"
        );
    }
    let err = world
        .create_event(event("wrun_a", "run_started", None))
        .unwrap_err();
    assert!(matches!(err, LiveWorldError::RunExpired(_)), "{err:?}");

    assert_eq!(events_of(&world, "wrun_a"), log);
    let run = world.get_run("wrun_a", None).unwrap();
    assert_eq!(run.output, Some(json!("first")));
}

#[test]
fn a_finished_step_and_wait_are_not_finished_again() {
    let dir = TempDir::new().unwrap();
    let mut world = LiveRvfWorld::open_or_create(&dir.path().join("w.rvf"), None).unwrap();
    create_run(&mut world, "wrun_a");
    for (kind, id) in [
        ("step_created", "step_1"),
        ("step_started", "step_1"),
        ("step_completed", "step_1"),
        ("wait_created", "wait_1"),
        ("wait_completed", "wait_1"),
    ] {
        world.create_event(event("wrun_a", kind, Some(id))).unwrap();
    }
    for (kind, id) in [
        ("step_started", "step_1"),
        ("step_completed", "step_1"),
        ("step_failed", "step_1"),
        ("step_retrying", "step_1"),
        ("wait_completed", "wait_1"),
    ] {
        let err = world
            .create_event(event("wrun_a", kind, Some(id)))
            .unwrap_err();
        assert!(
            matches!(err, LiveWorldError::EntityConflict(_)),
            "{kind}: {err:?}"
        );
    }
}

#[test]
fn run_pages_reach_every_run_even_when_one_leaves_the_filter() {
    let dir = TempDir::new().unwrap();
    let mut world = LiveRvfWorld::open_or_create(&dir.path().join("w.rvf"), None).unwrap();
    for i in 0..7 {
        create_run(&mut world, &format!("wrun_{i}"));
    }
    let open = vec!["pending".to_string(), "running".to_string()];

    let mut seen = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let (page, next) = world
            .list_runs(None, Some(&open), cursor.as_deref(), 3, None)
            .unwrap();
        // Finishing what was just listed must not skip anything behind it.
        for run in &page {
            world
                .create_event(event(&run.run_id, "run_cancelled", None))
                .unwrap();
        }
        seen.extend(page.into_iter().map(|r| r.run_id));
        match next {
            Some(next) => cursor = Some(next),
            None => break,
        }
    }
    seen.sort();
    assert_eq!(
        seen,
        (0..7).map(|i| format!("wrun_{i}")).collect::<Vec<_>>()
    );

    for bad in ["nope", "x:wrun_1", ""] {
        let err = world.list_runs(None, None, Some(bad), 3, None).unwrap_err();
        assert!(
            matches!(err, LiveWorldError::BadRequest(_)),
            "{bad:?}: {err:?}"
        );
    }
}
