//! The `tapestry-leader` kind: body validation, registration, refusals.

use serde_json::{Value, json};

use super::*;
use crate::workload_pkg::ManifestEnvelope;

fn good() -> Value {
    json!({"binary": "/opt/tapestry/bin/tapestry", "principal": "bot-sales",
           "env_passthrough": ["HOME", "WEFTOS_RUNTIME_DIR"], "grace_secs": 20})
}
fn env(body: Value) -> ManifestEnvelope {
    ManifestEnvelope::new(KIND_TAPESTRY_LEADER, body)
}
fn with(mut body: Value, key: &str, v: Value) -> Value {
    body[key] = v;
    body
}

#[test]
fn registered_never_migratable_and_restarted_when_unhealthy() {
    let r = KindRegistry::builtin();
    let k = r.require(KIND_TAPESTRY_LEADER).unwrap();
    assert!(
        !k.migratable(),
        "sessions live in the leader's home on this node"
    );
    assert!(
        k.restart_on_unhealthy(),
        "a stalled leader is replaced, not just reported"
    );
    assert!(k.health().miss_limit >= 1);
    assert!(
        r.get("cog").unwrap().migratable(),
        "other kinds are unchanged"
    );
}

#[test]
fn a_valid_body_passes_and_defaults_apply() {
    let r = KindRegistry::builtin();
    validate_envelope(&r, &env(good())).unwrap();
    let min = LeaderBody::parse(&json!({"binary": "/b/t", "principal": "a"})).unwrap();
    assert_eq!(min.grace_secs, DEFAULT_GRACE_SECS);
    assert_eq!(min.startup_secs, DEFAULT_STARTUP_SECS);
    assert!(min.env_passthrough.is_empty());
}

#[test]
fn bad_bodies_are_rejected_with_a_reason() {
    let r = KindRegistry::builtin();
    let cases: Vec<(Value, &str)> = vec![
        (json!({}), "tapestry-leader body"),
        (json!("x"), "tapestry-leader body"),
        // principal
        (with(good(), "principal", json!("")), "principal"),
        (with(good(), "principal", json!("Has Space")), "principal"),
        (with(good(), "principal", json!("../escape")), "principal"),
        (with(good(), "principal", json!("a/b")), "principal"),
        (with(good(), "principal", json!("-lead")), "principal"),
        (
            with(good(), "principal", json!("x".repeat(65))),
            "principal",
        ),
        // binary: absolute, no traversal, no search path, no shell string
        (with(good(), "binary", json!("tapestry")), "absolute"),
        (with(good(), "binary", json!("./tapestry")), "absolute"),
        (with(good(), "binary", json!("/opt/../bin/sh")), ".."),
        (with(good(), "binary", json!("/opt/./t")), "."),
        (with(good(), "binary", json!("")), "binary"),
        (with(good(), "binary", json!("/a\u{0}b")), "binary"),
        // a placed order cannot move the home: only the operator's file can
        (
            with(good(), "home", json!("/data/leaders/bot-sales")),
            "tapestry-leader body",
        ),
        (
            with(
                good(),
                "home",
                json!("/var/lib/other/leaders/leader-x/home"),
            ),
            "tapestry-leader body",
        ),
        // passthrough
        (
            with(good(), "env_passthrough", json!(["lower"])),
            "env_passthrough[0]",
        ),
        (with(good(), "env_passthrough", json!(["A", "A"])), "twice"),
        (
            with(good(), "env_passthrough", json!(["TAPESTRY_HOME"])),
            "supervisor",
        ),
        (
            with(good(), "env_passthrough", json!(["TAPESTRY_LEADER_SOCKET"])),
            "supervisor",
        ),
        (
            with(good(), "env_passthrough", json!(["TAPESTRY_PRINCIPAL"])),
            "supervisor",
        ),
        (
            with(
                good(),
                "env_passthrough",
                json!(["TAPESTRY_LEADER_NO_SPAWN"]),
            ),
            "supervisor",
        ),
        (
            with(good(), "env_passthrough", json!(["LD_PRELOAD"])),
            "loads",
        ),
        (
            with(good(), "env_passthrough", json!(["DYLD_INSERT_LIBRARIES"])),
            "loads",
        ),
        (
            with(good(), "env_passthrough", json!(["DYLD_LIBRARY_PATH"])),
            "loads",
        ),
        // the whole TAPESTRY_ family, not only the four the supervisor sets
        (
            with(
                good(),
                "env_passthrough",
                json!(["TAPESTRY_RELAY_ON_DEMAND"]),
            ),
            "supervisor",
        ),
        (
            with(good(), "env_passthrough", json!(["TAPESTRY_ANYTHING"])),
            "supervisor",
        ),
        // the search path, and the C library's and allocator's hooks
        (with(good(), "env_passthrough", json!(["PATH"])), "loads"),
        (
            with(good(), "env_passthrough", json!(["GLIBC_TUNABLES"])),
            "loads",
        ),
        (
            with(good(), "env_passthrough", json!(["MALLOC_CONF"])),
            "loads",
        ),
        (
            with(good(), "env_passthrough", json!(["GCONV_PATH"])),
            "loads",
        ),
        (
            with(
                good(),
                "env_passthrough",
                json!((0..33).map(|i| format!("V{i}")).collect::<Vec<_>>()),
            ),
            "more than",
        ),
        // bounds
        (with(good(), "grace_secs", json!(0)), "grace_secs"),
        // a stall of the node's instance verbs is bounded at 30 s each way
        (with(good(), "grace_secs", json!(31)), "grace_secs"),
        (with(good(), "grace_secs", json!(120)), "grace_secs"),
        (with(good(), "startup_secs", json!(31)), "startup_secs"),
        (with(good(), "startup_secs", json!(120)), "startup_secs"),
        (with(good(), "startup_secs", json!(0)), "startup_secs"),
        (with(good(), "startup_secs", json!(1000)), "startup_secs"),
        // no argv or other knob: the adapter owns the command line
        (
            with(good(), "args", json!(["--relay-on-demand"])),
            "tapestry-leader body",
        ),
        (
            with(good(), "relay_on_demand", json!(true)),
            "tapestry-leader body",
        ),
    ];
    for (body, want) in cases {
        let e = validate_envelope(&r, &env(body.clone()))
            .unwrap_err()
            .to_string();
        assert!(e.contains(want), "{body}: {e:?} does not mention {want:?}");
    }
}

#[test]
fn another_kinds_envelope_is_refused() {
    let r = KindRegistry::builtin();
    let e = LeaderKind
        .validate(&ManifestEnvelope::new("cog", good()))
        .unwrap_err()
        .to_string();
    assert!(e.contains("is not"), "{e}");
    assert!(validate_envelope(&r, &ManifestEnvelope::new("computer", good())).is_err());
}

#[cfg(all(feature = "workload-runtime", feature = "mesh", unix))]
#[test]
fn the_workload_is_built_from_the_body_and_pinned_to_the_principal() {
    use crate::workload_runtime::WorkloadSource;
    let w = leader_workload(&env(good())).unwrap();
    assert_eq!(
        (w.kind.as_str(), w.id.as_str()),
        (KIND_TAPESTRY_LEADER, "bot-sales")
    );
    let WorkloadSource::Leader(p) = &w.source else {
        panic!("not a leader source")
    };
    assert_eq!(p.binary, std::path::Path::new("/opt/tapestry/bin/tapestry"));
    assert_eq!(p.grace, std::time::Duration::from_secs(20));
    assert_eq!(p.env_passthrough, ["HOME", "WEFTOS_RUNTIME_DIR"]);
    let spec = LeaderKind.spec(&w).unwrap();
    assert!(
        format!("{spec:?}").contains(CAP_LEADER_TAPESTRY),
        "{spec:?}"
    );
    assert_eq!(LeaderKind.adapters(), ["leader"]);
    // A package directory never loads.
    let e = LeaderKind
        .load(
            std::path::Path::new("/nonexistent"),
            &crate::workload_pkg::TrustAnchors::default(),
            &KindRegistry::builtin(),
        )
        .unwrap_err()
        .to_string();
    assert!(e.contains("no signed package"), "{e}");
    assert!(leader_workload(&env(with(good(), "principal", json!("BAD")))).is_err());
}

#[test]
fn the_longest_grace_and_startup_are_accepted_and_one_more_second_is_not() {
    let at = |g: u64, s: u64| {
        LeaderBody::parse(
            &json!({"binary": "/b/t", "principal": "a", "grace_secs": g, "startup_secs": s}),
        )
    };
    assert!(at(MAX_GRACE_SECS, MAX_STARTUP_SECS).is_ok());
    assert!(at(MAX_GRACE_SECS + 1, 1).is_err());
    assert!(at(1, MAX_STARTUP_SECS + 1).is_err());
}

#[test]
fn an_operator_env_name_gets_the_same_checks_as_a_body_name() {
    assert!(check_env_name("env_allow[0]", "ANTHROPIC_API_KEY").is_ok());
    for bad in [
        "PATH",
        "LD_PRELOAD",
        "DYLD_FALLBACK_LIBRARY_PATH",
        "TAPESTRY_X",
        "lower",
        "",
    ] {
        assert!(check_env_name("env_allow[0]", bad).is_err(), "{bad:?}");
    }
}
