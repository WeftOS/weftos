//! The in-process side of the event stream.
//!
//! The standalone host serves a loopback TCP listener and can push event lines on a
//! connection. This snapshot has no listener: requests arrive on a channel, and the daemon
//! that embeds the host reads events by polling (`mesh.bot.subscribe` with a resume cursor).
//! [`Sink`] keeps the host's request shape, but it never has a connection, so
//! [`Sink::attach`] always refuses and a subscribe that asks for `push` fails closed.
//!
//! [`CloseReason`], [`Offer`] and [`EventFeed`] are unchanged: the pump is generic over
//! [`EventFeed`] and its own tests use a fake.

use std::io;
use std::sync::atomic::{AtomicU64, Ordering};

/// Why the host closed an event connection. The wire form is [`CloseReason::as_str`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseReason {
    /// The client stopped reading: its queue stayed full past the stall bound.
    SlowConsumer,
    /// The replay window moved past the client's position; it must take a snapshot.
    BehindWindow,
}

impl CloseReason {
    /// The reason as it appears on the wire.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            CloseReason::SlowConsumer => "slow_consumer",
            CloseReason::BehindWindow => "behind_window",
        }
    }
}

/// What offering a line to a feed did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Offer {
    /// The line is queued for the writer.
    Queued,
    /// The queue is full; nothing was queued.
    Full,
    /// The connection is gone; the feed is finished.
    Gone,
}

/// The host side of one event connection, as the host's pump sees it.
pub trait EventFeed {
    /// Whether the subscribe reply has been written, so events may follow it.
    fn armed(&self) -> bool;
    /// Queues `line` without blocking.
    fn offer(&self, line: String) -> Offer;
    /// Ends the feed: queued lines are written, then the close line, then the connection
    /// closes.
    fn close(self, reason: CloseReason);
}

static NEXT_SINK: AtomicU64 = AtomicU64::new(1);

/// A request's write side. In-process requests have none: it only carries an id.
#[derive(Debug, Clone)]
pub struct Sink {
    id: u64,
}

impl Sink {
    /// A sink with no connection behind it.
    #[must_use]
    pub fn detached() -> Self {
        Self {
            id: NEXT_SINK.fetch_add(1, Ordering::Relaxed),
        }
    }

    /// This sink's number, unique in the process.
    #[must_use]
    pub fn id(&self) -> u64 {
        self.id
    }

    /// Always refuses: an in-process request cannot be pushed events.
    ///
    /// # Errors
    ///
    /// Always [`io::ErrorKind::Unsupported`].
    pub fn attach(&self, _capacity: usize) -> io::Result<Feed> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "push is not offered on the in-process transport; poll with resume",
        ))
    }
}

/// A push feed. It cannot be created here, so no value of this type exists.
#[derive(Debug)]
pub enum Feed {}

impl EventFeed for Feed {
    fn armed(&self) -> bool {
        match *self {}
    }

    fn offer(&self, _line: String) -> Offer {
        match *self {}
    }

    fn close(self, _reason: CloseReason) {
        match self {}
    }
}
