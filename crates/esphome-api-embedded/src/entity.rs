//! What the device exposes to the client: sensors that report numbers or flags.

use heapless::String;

pub use crate::message::StateClass;

/// Longest entity name a session can announce.
pub const NAME_CAPACITY: usize = 48;

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Sensor {
        unit: &'static str,
        accuracy_decimals: i32,
        device_class: &'static str,
        state_class: StateClass,
    },
    BinarySensor {
        device_class: &'static str,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entity {
    /// Stable identifier the client uses to match states with this entity.
    pub key: u32,
    pub name: String<NAME_CAPACITY>,
    pub diagnostic: bool,
    pub kind: Kind,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Value {
    /// `None` reports the value as missing.
    Sensor(Option<f32>),
    BinarySensor(Option<bool>),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Reading {
    pub key: u32,
    pub value: Value,
}

/// The entities of the device, addressed by an index that stays valid for the whole connection.
pub trait Entities {
    fn count(&self) -> usize;
    fn entity(&self, index: usize) -> Option<Entity>;
    fn reading(&self, index: usize) -> Option<Reading>;
}
