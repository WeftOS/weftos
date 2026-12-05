//! At most one chained `substrate.write.denied` per (author, envelope id)
//! per window (card e965610d).
//!
//! A refused envelope that is sent again, such as a leaf retrying the head
//! of its journal every few seconds, would otherwise chain the same
//! verified denial on every attempt. Only proven identities are keyed: a
//! claimed author and id could be chosen to silence a later real denial.

use std::collections::{HashMap, VecDeque};
use std::num::NonZeroUsize;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use clawft_substrate::signed::weftos_substrate_envelope::EnvelopeId;

/// Default number of (author, envelope id) pairs remembered.
pub const DEFAULT_CAPACITY: NonZeroUsize = NonZeroUsize::new(1024).expect("1024 > 0");
/// Default window: a repeated denial is chained again at most hourly.
pub const DEFAULT_WINDOW: Duration = Duration::from_secs(60 * 60);

type Key = (String, EnvelopeId);

#[derive(Debug)]
struct Seen {
    since: Instant,
    repeats: u64,
}

#[derive(Debug, Default)]
struct State {
    seen: HashMap<Key, Seen>,
    /// Insertion order; the oldest pair is forgotten first.
    order: VecDeque<Key>,
}

/// Remembers recently chained denials, bounded in count and age.
///
/// About 150 bytes per pair, so the default holds at most about 150 KiB.
/// Eviction is by first insertion: a pair re-chained after its window
/// keeps its place, so under pressure it may be forgotten early and be
/// chained once more than strictly needed, never less.
#[derive(Debug)]
pub struct DenialDedup {
    capacity: NonZeroUsize,
    window: Duration,
    state: Mutex<State>,
}

impl Default for DenialDedup {
    fn default() -> Self {
        Self::new(DEFAULT_CAPACITY, DEFAULT_WINDOW)
    }
}

impl DenialDedup {
    /// Remember up to `capacity` pairs, each for `window`.
    pub fn new(capacity: NonZeroUsize, window: Duration) -> Self {
        Self {
            capacity,
            window,
            state: Mutex::new(State::default()),
        }
    }

    /// Record one denial of `(author, id)`.
    ///
    /// `Some(repeats)` when it should be chained: the first time, or the
    /// first time after its window ended, carrying how many repeats were
    /// suppressed in the window before. `None` when it repeats within the
    /// window; the repeat is counted.
    pub fn observe(&self, author: &str, id: EnvelopeId) -> Option<u64> {
        let mut state = self.state.lock().expect("denial dedup lock poisoned");
        let key = (author.to_owned(), id);
        if let Some(seen) = state.seen.get_mut(&key) {
            if seen.since.elapsed() < self.window {
                seen.repeats = seen.repeats.saturating_add(1);
                return None;
            }
            seen.since = Instant::now();
            return Some(std::mem::take(&mut seen.repeats));
        }
        while state.order.len() >= self.capacity.get() {
            let Some(oldest) = state.order.pop_front() else { break };
            state.seen.remove(&oldest);
        }
        state.order.push_back(key.clone());
        state.seen.insert(key, Seen { since: Instant::now(), repeats: 0 });
        Some(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(b: u8) -> EnvelopeId {
        EnvelopeId::from_bytes([b; 32])
    }

    #[test]
    fn repeats_are_counted_and_carried_after_the_window() {
        let window = Duration::from_millis(100);
        let dedup = DenialDedup::new(DEFAULT_CAPACITY, window);
        assert_eq!(dedup.observe("a", id(1)), Some(0));
        assert_eq!(dedup.observe("a", id(1)), None);
        assert_eq!(dedup.observe("a", id(1)), None);
        // Another id or another author is its own pair.
        assert_eq!(dedup.observe("a", id(2)), Some(0));
        assert_eq!(dedup.observe("b", id(1)), Some(0));
        std::thread::sleep(window + Duration::from_millis(20));
        assert_eq!(dedup.observe("a", id(1)), Some(2), "two suppressed in the last window");
        assert_eq!(dedup.observe("a", id(1)), None);
    }

    #[test]
    fn capacity_forgets_the_oldest_pair() {
        let dedup = DenialDedup::new(NonZeroUsize::new(2).expect("2 > 0"), DEFAULT_WINDOW);
        assert_eq!(dedup.observe("a", id(1)), Some(0));
        assert_eq!(dedup.observe("a", id(2)), Some(0));
        assert_eq!(dedup.observe("a", id(3)), Some(0));
        assert_eq!(dedup.observe("a", id(2)), None, "still remembered");
        assert_eq!(dedup.observe("a", id(1)), Some(0), "forgotten, chained again");
    }
}
