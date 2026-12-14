//! Typed wire schema for the `mesh.bot.*` service.
//!
//! Pure types and pure rules only: no I/O, no clock, no async runtime. Every message, task,
//! approval, memory item, transcript entry and digest input carries the human it belongs to
//! (`principal`) and the bot acting (`actor_bot`). v1 admits one principal, the owner; that
//! limit is enforced by [`policy::V1Policy`], not by missing fields.

pub mod wire;

pub mod approval;
pub mod canonical;
pub mod card;
pub mod command;
pub mod computer;
pub mod connector;
pub mod control;
pub mod delivery;
pub mod directory;
pub mod entry;
pub mod error;
pub mod event;
pub mod ids;
pub mod journal;
pub mod lane;
pub mod locality;
pub mod memory;
pub mod policy;
pub mod room;
pub mod roster;
pub mod routine;
pub mod secret;
pub mod send;
pub mod task;
pub mod topics;
pub mod turn;
pub mod version;

pub use version::{PROTO_VERSION, ProtoVersion};
