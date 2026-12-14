//! Transcript projections over the chain journal (spec 13).
//!
//! v1 keeps one store per agent: the bot's journal plus projections over it. Every call into
//! `bot-journal` goes through [`adapter`].

pub mod adapter;
pub mod cards;
pub mod projection;
pub mod redact;
pub mod transcript;
