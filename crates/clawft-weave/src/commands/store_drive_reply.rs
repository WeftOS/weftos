//! Whether a `store.drive.*` reply is a success. The report is printed either way; this decides the
//! exit status.

use serde_json::Value;

/// Why the reply must not look like success, if it must not.
pub(super) fn failure(v: &Value) -> Option<String> {
    let n = v["unsynced"].as_u64().filter(|n| *n > 0)?;
    Some(format!(
        "{n} file(s) did not sync; see \"skipped\" in the report above"
    ))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::failure;

    #[test]
    fn files_left_behind_are_a_failure_and_a_clean_reply_is_not() {
        assert!(failure(&json!({"unsynced": 2})).is_some());
        assert_eq!(failure(&json!({"unsynced": 0})), None);
        assert_eq!(failure(&json!({"put": []})), None);
    }
}
