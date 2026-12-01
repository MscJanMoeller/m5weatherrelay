//! Allocation-free, sans-IO server side of the ESPHome Native API.
#![cfg_attr(not(test), no_std)]

pub mod entity;
pub mod frame;
pub mod message;
pub mod noise;
pub mod session;

pub use entity::{Entities, Entity, Kind, Reading, StateClass, Value};
pub use session::{Identity, Session};
