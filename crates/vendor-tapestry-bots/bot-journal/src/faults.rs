//! Test hooks: a crash at a named step, and failing blob or quarantine deletions.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use crate::Error;

#[derive(Debug, Default)]
struct Inner {
    crash_at: Option<String>,
    fail_blob_delete: BTreeSet<String>,
    fail_quarantine_delete: BTreeSet<String>,
    fail_quarantine_put: BTreeSet<String>,
    fail_all_blob_delete: bool,
    fail_memory_rewrite: BTreeSet<String>,
    /// Appends still to let through before the failing one; `None` when no failure is armed.
    fail_append_midwrite: Option<u32>,
    transient_open_failures: u32,
}

/// Fault plan shared by a test host's stores. Cloning shares the plan.
#[derive(Debug, Clone, Default)]
pub struct Faults(Arc<Mutex<Inner>>);

impl Faults {
    fn with<R>(&self, f: impl FnOnce(&mut Inner) -> R) -> R {
        f(&mut self.0.lock().expect("fault plan lock poisoned"))
    }

    /// Stops the next operation that reaches `step` with [`Error::Crashed`]. The store is then
    /// dropped and reopened by the test, which is a restart.
    pub fn crash_at(&self, step: &str) {
        self.with(|i| i.crash_at = Some(step.to_owned()));
    }

    /// Whether a crash is still armed (the step was not reached).
    #[must_use]
    pub fn crash_pending(&self) -> bool {
        self.with(|i| i.crash_at.is_some())
    }

    /// Makes deletion of the blob at `addr` fail until [`Faults::heal_blob_delete`].
    pub fn fail_blob_delete(&self, addr: &str) {
        self.with(|i| i.fail_blob_delete.insert(addr.to_owned()));
    }

    /// Makes every blob deletion fail.
    pub fn fail_every_blob_delete(&self) {
        self.with(|i| i.fail_all_blob_delete = true);
    }

    /// Lets blob deletions succeed again.
    pub fn heal_blob_delete(&self) {
        self.with(|i| {
            i.fail_blob_delete.clear();
            i.fail_all_blob_delete = false;
        });
    }

    /// Makes deletion of quarantine item `id` fail (`*` for every item).
    pub fn fail_quarantine_delete(&self, id: &str) {
        self.with(|i| i.fail_quarantine_delete.insert(id.to_owned()));
    }

    /// Lets quarantine deletions succeed again.
    pub fn heal_quarantine_delete(&self) {
        self.with(|i| i.fail_quarantine_delete.clear());
    }

    /// Makes a quarantine copy with reason code `reason` fail as if the quarantine key were
    /// unavailable (`*` for every reason), until [`Faults::heal_quarantine_put`].
    pub fn fail_quarantine_put(&self, reason: &str) {
        self.with(|i| i.fail_quarantine_put.insert(reason.to_owned()));
    }

    /// Lets quarantine copies succeed again.
    pub fn heal_quarantine_put(&self) {
        self.with(|i| i.fail_quarantine_put.clear());
    }

    pub(crate) fn quarantine_put_fails(&self, reason: &str) -> bool {
        self.with(|i| i.fail_quarantine_put.contains(reason) || i.fail_quarantine_put.contains("*"))
    }

    /// Makes every in-place rewrite of memory item `id` fail until
    /// [`Faults::heal_memory_rewrite`].
    pub fn fail_memory_rewrite(&self, id: &str) {
        self.with(|i| i.fail_memory_rewrite.insert(id.to_owned()));
    }

    /// Lets memory rewrites succeed again.
    pub fn heal_memory_rewrite(&self) {
        self.with(|i| i.fail_memory_rewrite.clear());
    }

    pub(crate) fn memory_rewrite_fails(&self, id: &str) -> bool {
        self.with(|i| i.fail_memory_rewrite.contains(id))
    }

    /// Makes the next journal append write half of its line and then fail with an I/O error,
    /// as a full disk would. The store is poisoned afterwards.
    pub fn fail_next_append_midwrite(&self) {
        self.fail_nth_append_midwrite(1);
    }

    /// As [`Faults::fail_next_append_midwrite`] for the `n`th journal line write from now (1 is
    /// the next one). One append writes a prepare line and then a commit line, so the `n`th
    /// append of a run of plain appends is line `2n - 1`.
    pub fn fail_nth_append_midwrite(&self, n: u32) {
        self.with(|i| i.fail_append_midwrite = Some(n.saturating_sub(1)));
    }

    /// Makes the next `count` attempts to read the journal at open fail with a transient I/O
    /// error (`Interrupted`), as a busy file or a brief access failure would.
    pub fn fail_open_transiently(&self, count: u32) {
        self.with(|i| i.transient_open_failures = count);
    }

    pub(crate) fn take_transient_open(&self) -> bool {
        self.with(|i| {
            let more = i.transient_open_failures > 0;
            i.transient_open_failures = i.transient_open_failures.saturating_sub(1);
            more
        })
    }

    pub(crate) fn take_append_midwrite(&self) -> bool {
        self.with(|i| match i.fail_append_midwrite {
            Some(0) => {
                i.fail_append_midwrite = None;
                true
            }
            Some(n) => {
                i.fail_append_midwrite = Some(n - 1);
                false
            }
            None => false,
        })
    }

    /// Stops with [`Error::Crashed`] if a crash is armed at `step`. Shared with the paging
    /// index so one fault plan drives every crash point.
    ///
    /// # Errors
    ///
    /// [`Error::Crashed`] at the armed step.
    pub fn hit(&self, step: &str) -> Result<(), Error> {
        self.hit_suffixed(step, "")
    }

    /// [`Faults::hit`] for the step named `{step}.{suffix}`, compared without building the
    /// name: the append path calls this for every record, with no plan armed.
    ///
    /// # Errors
    ///
    /// [`Error::Crashed`] at the armed step.
    pub fn hit_suffixed(&self, step: &str, suffix: &str) -> Result<(), Error> {
        self.with(|i| {
            let armed = i.crash_at.as_deref().is_some_and(|armed| {
                if suffix.is_empty() {
                    armed == step
                } else {
                    armed
                        .strip_prefix(step)
                        .and_then(|rest| rest.strip_prefix('.'))
                        == Some(suffix)
                }
            });
            if armed {
                let name = i.crash_at.take().unwrap_or_default();
                Err(Error::Crashed(name))
            } else {
                Ok(())
            }
        })
    }

    pub(crate) fn blob_delete_fails(&self, addr: &str) -> bool {
        self.with(|i| i.fail_all_blob_delete || i.fail_blob_delete.contains(addr))
    }

    pub(crate) fn quarantine_delete_fails(&self, id: &str) -> bool {
        self.with(|i| {
            i.fail_quarantine_delete.contains(id) || i.fail_quarantine_delete.contains("*")
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The suffixed hit compares the joined name without building it.
    #[test]
    fn hit_suffixed_matches_only_the_joined_name() {
        let f = Faults::default();
        f.crash_at("write.torn");
        for (step, suffix) in [
            ("write", "after_prepare"),
            ("writer", "torn"),
            ("wri", "torn"),
        ] {
            assert!(f.hit_suffixed(step, suffix).is_ok(), "{step}.{suffix}");
        }
        assert!(
            f.hit("write").is_ok(),
            "the bare step is not the joined name"
        );
        assert!(matches!(
            f.hit_suffixed("write", "torn"),
            Err(Error::Crashed(name)) if name == "write.torn"
        ));
        assert!(
            f.hit_suffixed("write", "torn").is_ok(),
            "a hit disarms the plan"
        );
    }
}
