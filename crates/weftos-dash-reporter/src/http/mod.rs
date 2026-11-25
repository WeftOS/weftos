//! Legacy HTTP node-API client (feature `http-heartbeat`). **Not the publish path.**
//!
//! Metrics are published on the mesh as a cogbus reading stream (see the crate
//! docs). This module keeps the vsgrp-cp node-API rules under test in case a
//! control-plane HTTP call is ever needed again:
//!
//! - a `409` on a re-sent action final means it was already accepted, so it is
//!   dropped from the unacked queue ([`actions::ActionBook`]);
//! - a `403` is terminal for the node ([`client::Heartbeat::Forbidden`]);
//! - on rotation `413` (body over 1024 bytes) and `400` (malformed) are distinct
//!   ([`client::RotateError`]).

pub mod actions;
pub mod client;
pub mod token;
