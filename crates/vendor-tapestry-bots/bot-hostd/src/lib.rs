//! `bot-hostd`: the headless bot host (spec 15), node N19.
//!
//! Wires the acceptance ledger and command surface (`bot-host`), the durable turn driver
//! (`bot-runner`), the router's providers and role table (`bot-router`), the journal adapter
//! (`bot-transcript`) and the pure turn policy (`bot-core`) into one process that takes
//! requests on a channel (this snapshot has no listener; see `server`). See [`host`] for the turn worker and [`crash`] for the named crash
//! points the kill -9 harness uses.

pub mod config;
pub mod crash;
pub mod host;
pub mod model;
pub mod outbox;
pub mod pump;
pub mod server;
pub mod wire;

use std::io::Write;

/// Writes one `hostd: <message>` line to stderr (the harnesses read these lines).
pub fn log(message: &str) {
    let mut err = std::io::stderr().lock();
    // Logging is best effort: a closed stderr must not stop the host.
    let _ = writeln!(err, "hostd: {message}");
    let _ = err.flush();
}
