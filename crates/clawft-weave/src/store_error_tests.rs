use std::collections::HashSet;

use serde_json::json;
use weftos_store::drive::DriveError;

use super::*;

/// The table Tapestry matches on (`VIEW_CODES` in `scoped_view_weaver.rs`). Changing a string here
/// breaks every client, so this list is a copy of the wire contract, not derived from the enum.
const WIRE: [&str; 20] = [
    "drive",
    "spec",
    "root",
    "already_open",
    "not_a_view",
    "lease_held",
    "lease_lost",
    "lease_expired",
    "lease_takeover_unsupported",
    "read_only",
    "over_budget",
    "tampered",
    "unpublished",
    "unsupported",
    "archived",
    "wrong_store",
    "path_refused",
    "invalid_params",
    "missing_flag",
    "store_not_running",
];

#[test]
fn the_code_table_is_the_published_closed_set() {
    let got: Vec<&str> = ErrorCode::ALL.iter().map(|c| c.as_str()).collect();
    assert_eq!(got, WIRE);
    assert_eq!(got.iter().collect::<HashSet<_>>().len(), WIRE.len(), "codes are unique");
    for c in WIRE {
        assert!(c.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'), "{c} is lowercase snake_case");
    }
    assert_eq!(ErrorCode::LeaseHeld.to_string(), "lease_held");
}

#[test]
fn a_coded_failure_becomes_error_kind_plus_a_code_message_payload() {
    let r = Fail::coded(ErrorCode::LeaseHeld, "the work prefix is leased by bob until 9").into_response();
    assert!(!r.ok);
    assert_eq!(r.error_kind.as_deref(), Some("lease_held"));
    assert_eq!(r.error.as_deref(), Some("the work prefix is leased by bob until 9"));
    assert_eq!(r.data, Some(json!({"code": "lease_held", "message": "the work prefix is leased by bob until 9"})));
}

#[test]
fn an_uncoded_failure_keeps_the_old_untyped_shape() {
    let r = Fail::from("something else").into_response();
    assert_eq!((r.ok, r.error.as_deref(), r.error_kind, r.data), (false, Some("something else"), None, None));
}

#[cfg(unix)]
#[test]
fn each_view_error_variant_maps_to_its_own_code_and_message() {
    use weftos_store::drive::view::ViewError as V;
    let cases: Vec<(V, ErrorCode)> = vec![
        (V::Drive(DriveError::Io("x".into())), ErrorCode::Drive),
        (V::Spec("s".into()), ErrorCode::Spec),
        (V::Root("/r".into(), "why".into()), ErrorCode::Root),
        (V::AlreadyOpen("/r".into()), ErrorCode::AlreadyOpen),
        (V::NotAView("/r".into()), ErrorCode::NotAView),
        (V::LeaseHeld { holder: "bob".into(), expires_ms: 5 }, ErrorCode::LeaseHeld),
        (V::LeaseLost("gone".into()), ErrorCode::LeaseLost),
        (V::LeaseExpired(5), ErrorCode::LeaseExpired),
        (V::LeaseTakeoverUnsupported, ErrorCode::LeaseTakeoverUnsupported),
        (V::ReadOnly, ErrorCode::ReadOnly),
        (V::OverBudget("big".into()), ErrorCode::OverBudget),
        (V::Tampered(vec!["a".into()]), ErrorCode::Tampered),
        (V::Unpublished(2), ErrorCode::Unpublished),
        (V::Unsupported("nope".into()), ErrorCode::Unsupported),
    ];
    let seen: HashSet<ErrorCode> = cases.iter().map(|(_, c)| *c).collect();
    assert_eq!(seen.len(), cases.len(), "one code per variant");
    for (err, want) in cases {
        let text = err.to_string();
        let f = Fail::from(err);
        assert_eq!((f.code, f.msg.as_str()), (Some(want), text.as_str()), "{want}");
    }
}

#[test]
fn a_read_only_drive_is_read_only_and_other_drive_failures_are_drive() {
    assert_eq!(ErrorCode::from(&DriveError::ReadOnly("d".into())), ErrorCode::ReadOnly);
    for e in [DriveError::Io("i".into()), DriveError::Json("j".into()), DriveError::Invalid("v".into())] {
        assert_eq!(ErrorCode::from(&e), ErrorCode::Drive, "{e}");
    }
}
