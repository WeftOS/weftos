//! Library half of `weftos-router-leaf`, split out so the protocol client
//! is testable against an in-process fake parent.

pub mod envelope;
pub mod identity;
pub mod journal;
pub mod link;
pub mod telemetry;
