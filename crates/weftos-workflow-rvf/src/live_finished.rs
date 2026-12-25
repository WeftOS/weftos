//! Writes that a finished run, step or wait no longer accepts.
//!
//! Delivery is at least once, so a second delivery can try to record an outcome
//! again. The first outcome stands.

use crate::live_types::{LiveResult, LiveWorldError};

/// Whether a run in `status` has ended.
pub(crate) fn is_terminal_run_status(status: &str) -> bool {
    matches!(status, "completed" | "failed" | "cancelled")
}

/// What the event being written would change.
pub(crate) struct Target<'a> {
    pub(crate) event_type: &'a str,
    pub(crate) run_status: &'a str,
    /// Status of the step named by the event, if there is one.
    pub(crate) step_status: Option<&'a str>,
    /// Status of the wait named by the event, if there is one.
    pub(crate) wait_status: Option<&'a str>,
}

/// Refuses `target` if what it would change has already finished.
///
/// Cancelling a cancelled run is accepted, as upstream Worlds do.
pub(crate) fn refuse_after_finish(target: &Target<'_>) -> LiveResult<()> {
    let Target {
        event_type,
        run_status,
        step_status,
        wait_status,
    } = *target;
    let conflict = |what: &str, status: &str| {
        Err(LiveWorldError::EntityConflict(format!(
            "cannot write {event_type}: {what} is already {status}"
        )))
    };

    if is_terminal_run_status(run_status) {
        match event_type {
            "run_cancelled" if run_status == "cancelled" => {}
            "run_started" | "hook_received" => {
                return Err(LiveWorldError::RunExpired(format!(
                    "cannot write {event_type}: run is already {run_status}"
                )));
            }
            "run_completed" | "run_failed" | "run_cancelled" | "step_created" | "step_retrying"
            | "hook_created" | "wait_created" | "attr_set" => return conflict("run", run_status),
            _ => {}
        }
    }
    if let Some(status @ ("completed" | "failed")) = step_status {
        if matches!(
            event_type,
            "step_started" | "step_completed" | "step_failed" | "step_retrying"
        ) {
            return conflict("step", status);
        }
    }
    if let Some(status @ "completed") = wait_status {
        if event_type == "wait_completed" {
            return conflict("wait", status);
        }
    }
    Ok(())
}
