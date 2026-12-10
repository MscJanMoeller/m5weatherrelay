//! What the device exposes to the client: sensors that report values, and settings it may change.

use heapless::{String, Vec};

pub use crate::message::StateClass;

/// Longest entity name a session can announce.
pub const NAME_CAPACITY: usize = 48;
/// Longest text a state or a command can carry.
pub const TEXT_CAPACITY: usize = 48;
/// Longest option of a select.
pub const OPTION_CAPACITY: usize = 24;
/// Most options a select can have.
pub const MAX_OPTIONS: usize = 17;

/// A string value: the state of a text sensor, a select or a text.
pub type Text = String<TEXT_CAPACITY>;
pub type Options = Vec<String<OPTION_CAPACITY>, MAX_OPTIONS>;

/// Entities are built on demand and written out at once, so the size of the largest kind does not
/// add up.
#[allow(clippy::large_enum_variant)]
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
    /// Reports a string, such as a time stamp or an address.
    TextSensor {
        device_class: &'static str,
    },
    /// Offers a choice of `options`; the client may command one of them.
    Select {
        options: Options,
    },
    /// A string the client may command; at most `max_length` bytes of it are accepted.
    Text {
        max_length: u32,
    },
}

/// Where a client shows the entity.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Category {
    #[default]
    Primary,
    /// Settings of the device.
    Config,
    /// Information about the device itself.
    Diagnostic,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entity {
    /// Stable identifier the client uses to match states with this entity.
    pub key: u32,
    pub name: String<NAME_CAPACITY>,
    pub category: Category,
    pub kind: Kind,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    /// `None` reports the value as missing.
    Sensor(Option<f32>),
    BinarySensor(Option<bool>),
    TextSensor(Option<Text>),
    /// The chosen option.
    Select(Option<Text>),
    Text(Option<Text>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Reading {
    pub key: u32,
    pub value: Value,
}

/// A client's wish to change a setting. The device decides whether to follow it, and tells the
/// client the outcome by sending the states again.
#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    /// Choose an `option` of the select with this `key`.
    Select { key: u32, option: Text },
    /// Set the text with this `key`.
    Text { key: u32, text: Text },
}

/// The entities of the device, addressed by an index that stays valid for the whole connection.
pub trait Entities {
    fn count(&self) -> usize;
    fn entity(&self, index: usize) -> Option<Entity>;
    fn reading(&self, index: usize) -> Option<Reading>;

    /// Changes whenever something a client learned when it listed the entities changes, other
    /// than their number: a client that has listed other entities is disconnected, so that it
    /// lists them again.
    fn layout(&self) -> u32 {
        0
    }
}
