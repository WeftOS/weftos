//! At most one chained `substrate.write.denied` per (author, envelope id)
//! per window (card e965610d).
//!
//! A refused envelope that is sent again, such as a leaf retrying the head
//! of its journal every few seconds, would otherwise chain the same
//! verified denial on every attempt. Only proven identities are keyed: a
//! claimed author and id could be chosen to silence a later real denial.

use std::collections::{HashMap, VecDeque};
use std::hash::Hash;
use std::num::NonZeroUsize;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use clawft_substrate::signed::weftos_substrate_envelope::EnvelopeId;

/// Default number of (author, envelope id) pairs remembered.
pub const DEFAULT_CAPACITY: NonZeroUsize = NonZeroUsize::new(1024).expect("1024 > 0");
/// Default window: a repeated denial is chained again at most hourly.
pub const DEFAULT_WINDOW: Duration = Duration::from_secs(60 * 60);

#[derive(Debug)]
struct Seen {
    since: Instant,
    repeats: u64,
}

#[derive(Debug)]
struct State<K> {
    seen: HashMap<K, Seen>,
    /// Insertion order; the oldest key is forgotten first.
    order: VecDeque<K>,
}

impl<K> Default for State<K> {
    fn default() -> Self {
        Self {
            seen: HashMap::new(),
            order: VecDeque::new(),
        }
    }
}

/// Remembers recently chained keys, bounded in count and age.
///
/// Two steps, so a caller can put a budget between them:
/// [`KeyedDedup::repeat`] asks whether a key was chained within its window
/// (and counts the repeat), and [`KeyedDedup::mark`] records that it was
/// chained now. A key whose event was not chained (a budget suppressed it)
/// is never marked, so its next occurrence is chained.
///
/// Eviction is by first insertion: a key re-chained after its window keeps
/// its place, so under pressure it may be forgotten early and be chained
/// once more than strictly needed, never less. Two callers racing between
/// the steps can both chain the same key once; never fewer than one.
#[derive(Debug)]
pub(crate) struct KeyedDedup<K> {
    capacity: NonZeroUsize,
    window: Duration,
    state: Mutex<State<K>>,
}

impl<K: Clone + Eq + Hash> KeyedDedup<K> {
    /// Remember up to `capacity` keys, each for `window`.
    pub(crate) fn new(capacity: NonZeroUsize, window: Duration) -> Self {
        Self {
            capacity,
            window,
            state: Mutex::new(State::default()),
        }
    }

    /// True when `key` was chained within its window: the repeat is
    /// counted and must not be chained. False otherwise; nothing changes.
    pub(crate) fn repeat(&self, key: &K) -> bool {
        let mut state = self.state.lock().expect("dedup lock poisoned");
        match state.seen.get_mut(key) {
            Some(seen) if seen.since.elapsed() < self.window => {
                seen.repeats = seen.repeats.saturating_add(1);
                true
            }
            _ => false,
        }
    }

    /// Record that `key` was chained now. Returns how many repeats were
    /// suppressed in its previous window, for the chained event to carry.
    pub(crate) fn mark(&self, key: K) -> u64 {
        let mut state = self.state.lock().expect("dedup lock poisoned");
        if let Some(seen) = state.seen.get_mut(&key) {
            seen.since = Instant::now();
            return std::mem::take(&mut seen.repeats);
        }
        while state.order.len() >= self.capacity.get() {
            let Some(oldest) = state.order.pop_front() else { break };
            state.seen.remove(&oldest);
        }
        state.order.push_back(key.clone());
        state.seen.insert(key, Seen { since: Instant::now(), repeats: 0 });
        0
    }

    /// Age every key out of its window now, so tests need not sleep.
    #[cfg(test)]
    fn end_window(&self) {
        let mut state = self.state.lock().expect("dedup lock poisoned");
        for seen in state.seen.values_mut() {
            seen.since = seen
                .since
                .checked_sub(self.window)
                .expect("the clock is older than the window");
        }
    }
}

/// Remembers recently chained denials, bounded in count and age.
///
/// About 150 bytes per pair, so the default holds at most about 150 KiB.
/// See [`KeyedDedup`] for the two-step use and the eviction order.
#[derive(Debug)]
pub struct DenialDedup(KeyedDedup<(String, EnvelopeId)>);

impl Default for DenialDedup {
    fn default() -> Self {
        Self::new(DEFAULT_CAPACITY, DEFAULT_WINDOW)
    }
}

impl DenialDedup {
    /// Remember up to `capacity` pairs, each for `window`.
    pub fn new(capacity: NonZeroUsize, window: Duration) -> Self {
        Self(KeyedDedup::new(capacity, window))
    }

    /// True when a denial of `(author, id)` was chained within the window:
    /// this one is counted and must not be chained. False: chain it if the
    /// budget allows, then call [`DenialDedup::chained`].
    pub fn is_repeat(&self, author: &str, id: EnvelopeId) -> bool {
        self.0.repeat(&(author.to_owned(), id))
    }

    /// Record that a denial of `(author, id)` was chained now. Returns how
    /// many repeats were suppressed in the window before, for the event.
    pub fn chained(&self, author: &str, id: EnvelopeId) -> u64 {
        self.0.mark((author.to_owned(), id))
    }

    /// [`KeyedDedup::end_window`] for tests of the denial sink.
    #[cfg(test)]
    pub(crate) fn end_window(&self) {
        self.0.end_window();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(b: u8) -> EnvelopeId {
        EnvelopeId::from_bytes([b; 32])
    }

    /// Chain whenever the dedup allows it (no budget in between).
    fn observe(dedup: &DenialDedup, author: &str, id: EnvelopeId) -> Option<u64> {
        (!dedup.is_repeat(author, id)).then(|| dedup.chained(author, id))
    }

    #[test]
    fn a_denial_never_chained_is_not_a_repeat() {
        let dedup = DenialDedup::default();
        // A budget suppressed it: asked, never marked.
        assert!(!dedup.is_repeat("a", id(1)));
        assert!(!dedup.is_repeat("a", id(1)), "still not a repeat: chain it when the budget allows");
        assert_eq!(dedup.chained("a", id(1)), 0);
        assert!(dedup.is_repeat("a", id(1)));
    }

    #[test]
    fn repeats_are_counted_and_carried_after_the_window() {
        let dedup = DenialDedup::new(DEFAULT_CAPACITY, Duration::from_secs(30));
        assert_eq!(observe(&dedup, "a", id(1)), Some(0));
        assert_eq!(observe(&dedup, "a", id(1)), None);
        assert_eq!(observe(&dedup, "a", id(1)), None);
        // Another id or another author is its own pair.
        assert_eq!(observe(&dedup, "a", id(2)), Some(0));
        assert_eq!(observe(&dedup, "b", id(1)), Some(0));
        dedup.end_window();
        assert_eq!(observe(&dedup, "a", id(1)), Some(2), "two suppressed in the last window");
        assert_eq!(observe(&dedup, "a", id(1)), None);
    }

    #[test]
    fn capacity_forgets_the_oldest_pair() {
        let dedup = DenialDedup::new(NonZeroUsize::new(2).expect("2 > 0"), DEFAULT_WINDOW);
        assert_eq!(observe(&dedup, "a", id(1)), Some(0));
        assert_eq!(observe(&dedup, "a", id(2)), Some(0));
        assert_eq!(observe(&dedup, "a", id(3)), Some(0));
        assert_eq!(observe(&dedup, "a", id(2)), None, "still remembered");
        assert_eq!(observe(&dedup, "a", id(1)), Some(0), "forgotten, chained again");
    }
}
