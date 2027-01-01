//! Allocation-free, sans-IO server side of the ESPHome Native API.
#![cfg_attr(not(test), no_std)]

mod base64;
pub mod entity;
pub mod frame;
pub mod message;
pub mod noise;
pub mod session;
mod zstd;

pub use entity::{
    Category, ClimateAction, ClimateMode, Command, CoverOperation, Entities, Entity, Kind,
    LockAction, LockState, Reading, StateClass, Text, Value,
};
pub use message::LogLevel;
pub use session::{Identity, MAX_LOG_LEN, MAX_WIZARD_LEN, Session};
