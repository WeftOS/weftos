//! The vsgrp-cp node-API client used by the heartbeat ([`crate::heartbeat`]).
//!
//! - [`client`]: `POST /api/nodes/heartbeat`, action results and token
//!   rotation, with status codes mapped to outcomes: 401 and 403 are a rejected
//!   token (the reporter keeps running), 413 an oversize report, 400 an invalid
//!   heartbeat; on rotation 413 (body over 1024 bytes) and 400 (malformed) are
//!   distinct ([`client::RotateError`]).
//! - [`actions`]: delivered actions are answered `failed` (this reporter runs
//!   none); a 409 on a re-sent final means it was already accepted, so it is
//!   dropped from the unacked queue.
//! - [`token`]: the `wft_` token, read from its file, redacted in `Debug`.

pub mod actions;
pub mod client;
pub mod token;
