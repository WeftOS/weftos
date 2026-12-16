//! `weftos-venq-xensiv`: Linux-side owner of the VENTUNO Q MCU's XENSIV sensor
//! bridge. arduino-router msgpack-RPC in; stamped SenML to a WeftOS kernel
//! topic and an MQTT mirror out.

pub mod cli;
pub mod mesh;
pub mod mqtt;
pub mod msgpack;
pub mod out;
pub mod router;
pub mod senml;
pub mod stats;
pub mod topics;
