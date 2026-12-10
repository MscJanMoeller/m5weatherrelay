//! Allocation-free, sans-IO server side of the ESPHome Native API.
#![cfg_attr(not(test), no_std)]

pub mod entity;
pub mod frame;
pub mod message;
pub mod noise;
pub mod session;
mod zstd;

pub use entity::{
    Category, Command, Entities, Entity, Kind, Options, Reading, StateClass, Text, Value,
};
pub use message::LogLevel;
pub use session::{Identity, MAX_LOG_LEN, MAX_WIZARD_LEN, Session};
