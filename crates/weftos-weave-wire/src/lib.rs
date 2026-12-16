//! Wire shapes of the WeftOS weave socket. No I/O, no WeftOS runtime crates: `serde` and
//! `serde_json` only.
//!
//! * `line`: the framing (request line, reply line, errors).
//! * `chain`: `chain.append`, `chain.get`, `chain.get_range`, `chain.checkpoint`.
//! * `governance`: `governance.check`.
//! * `agent`: `agent.sources`, `agent.directory`.

pub mod agent;
pub mod chain;
pub mod governance;
pub mod line;

pub use line::{LOCAL_SCOPE, PROTO_VERSION, Reply, RequestLine, WireError};
