//! Allocation-free, sans-IO server side of the ESPHome Native API.
#![cfg_attr(not(test), no_std)]

mod base64;
mod entity;
mod entity_messages;
mod message;
mod noise;
mod session;
mod transport;
mod zstd;

pub use entity::{
    Category, ClimateAction, ClimateMode, Command, CoverOperation, Entities, Entity, Kind,
    LockAction, LockState, NAME_CAPACITY, StateClass, SubDevice, TEXT_CAPACITY, Text, Value,
};
pub use message::LogLevel;
pub use noise::KEY_LEN;
pub use session::{Identity, MAX_LOG_LEN, MAX_WIZARD_LEN, Session};
