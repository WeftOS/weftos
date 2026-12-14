//! Headless bot host (spec 15): acceptance ledger, single-host lock, lane scheduler,
//! commands, event stream and the loopback transport.
//!
//! This crate does not use the name `Gateway`, which `bot-journal` already uses for the CN-20
//! registration gateway.

pub mod commands;
pub mod events;
pub mod journal_adapter;
pub mod ledger;
pub mod lock;
pub mod roster;
pub mod runs;
pub mod scheduler;
pub mod transcripts;
pub mod transport;
