//! Pure turn logic of the bot host: no file, network, thread, wall-clock or async use.
//!
//! Everything that touches the outside world goes through the port traits in [`ports`]:
//! journal, model, paging, clock, event sink and spill store. The crate builds for
//! `wasm32-unknown-unknown` (the wasm gate).

pub mod completion;
pub mod control;
pub mod delivery;
pub mod epoch;
pub mod lanes;
pub mod ports;
pub mod prompt;
pub mod redacted;
pub mod retry;
pub mod spill;
pub mod turn;
