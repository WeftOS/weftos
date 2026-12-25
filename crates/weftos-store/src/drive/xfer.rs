//! Transfers in flight side by side: workers do the store's work, the calling thread alone records
//! what happened (in the index, the report and the logs).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, mpsc};
use std::time::{Duration, Instant};

use super::Result;
use crate::lock_ext::LockExt;

/// Transfers in flight at once. Each holds at most one piece of a file in memory.
pub const DEFAULT_JOBS: usize = 8;

/// Run `work` on each item from `jobs` threads and hand each result to `done` on this thread, in
/// completion order. Once `done` fails no further item is started and its error is returned.
pub(crate) fn run_jobs<T, R>(
    items: Vec<T>,
    jobs: usize,
    work: impl Fn(&T) -> R + Sync,
    mut done: impl FnMut(T, R) -> Result<()>,
) -> Result<()>
where
    T: Send,
    R: Send,
{
    let jobs = jobs.max(1).min(items.len());
    if jobs == 0 {
        return Ok(());
    }
    let queue = Mutex::new(items.into_iter());
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let (tx, rx) = mpsc::sync_channel::<(T, R)>(jobs);
        for _ in 0..jobs {
            let (tx, queue, stop, work) = (tx.clone(), &queue, &stop, &work);
            scope.spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    let Some(item) = queue.lock_or_die("drive jobs").next() else { break };
                    let out = work(&item);
                    if tx.send((item, out)).is_err() {
                        break;
                    }
                }
            });
        }
        drop(tx);
        let mut first = Ok(());
        // Every finished transfer is recorded, including those in flight when one failed.
        for (item, out) in rx {
            let r = done(item, out);
            if r.is_err() && first.is_ok() {
                stop.store(true, Ordering::Relaxed);
                first = r;
            }
        }
        first
    })
}

/// When a long run next saves its index, so a stop part way loses little. The wait grows with the
/// cost of a save, which keeps saving a huge index to a small share of the run.
pub(crate) struct Checkpoint {
    last: Instant,
    every: Duration,
}

impl Checkpoint {
    const FLOOR: Duration = Duration::from_secs(30);

    pub(crate) fn new() -> Self {
        Self { last: Instant::now(), every: Self::FLOOR }
    }

    /// Call after each recorded result.
    pub(crate) fn tick(&mut self, save: impl FnOnce() -> Result<()>) -> Result<()> {
        if self.last.elapsed() < self.every {
            return Ok(());
        }
        let started = Instant::now();
        save()?;
        self.every = Self::FLOOR.max(started.elapsed() * 20);
        self.last = Instant::now();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drive::DriveError;

    #[test]
    fn every_item_is_worked_and_recorded_once() {
        let mut seen = Vec::new();
        run_jobs((0..1000).collect(), 8, |n: &u32| n * 2, |n, d| {
            assert_eq!(d, n * 2);
            seen.push(n);
            Ok(())
        })
        .unwrap();
        seen.sort_unstable();
        assert_eq!(seen, (0..1000).collect::<Vec<_>>());
    }

    #[test]
    fn a_failure_stops_new_work_and_is_returned() {
        let started = std::sync::atomic::AtomicUsize::new(0);
        let r = run_jobs(
            (0..10_000).collect(),
            4,
            |_: &u32| started.fetch_add(1, Ordering::Relaxed),
            |n, _| if n == 5 { Err(DriveError::Invalid("stop".into())) } else { Ok(()) },
        );
        assert!(matches!(r, Err(DriveError::Invalid(m)) if m == "stop"));
        assert!(started.load(Ordering::Relaxed) < 10_000);
    }

    #[test]
    fn nothing_to_do_is_done() {
        run_jobs(Vec::<u8>::new(), 8, |_| (), |_, ()| Ok(())).unwrap();
    }
}
