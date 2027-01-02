//! What the device exposes to the client: what it reports, and what the client may control.

use femtopb::Enumeration;
use heapless::String;

/// Longest entity name a session can announce.
pub const NAME_CAPACITY: usize = 48;
/// Longest text a state or a command can carry.
pub const TEXT_CAPACITY: usize = 48;

/// A string value: the state of a text sensor, a select or a text.
pub type Text = String<TEXT_CAPACITY>;

/// How the values of a sensor develop over time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Enumeration)]
pub enum StateClass {
    #[default]
    None = 0,
    Measurement = 1,
    TotalIncreasing = 2,
    Total = 3,
    MeasurementAngle = 4,
}

/// How a cover moves.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Enumeration)]
pub enum CoverOperation {
    #[default]
    Idle = 0,
    Opening = 1,
    Closing = 2,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Enumeration)]
pub enum LockState {
    #[default]
    Unknown = 0,
    Locked = 1,
    Unlocked = 2,
    Jammed = 3,
    Locking = 4,
    Unlocking = 5,
    Opening = 6,
    Open = 7,
}

/// What a client wants a lock to do.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Enumeration)]
pub enum LockAction {
    #[default]
    Unlock = 0,
    Lock = 1,
    /// Unlatch the door.
    Open = 2,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Enumeration)]
pub enum ClimateMode {
    #[default]
    Off = 0,
    HeatCool = 1,
    Cool = 2,
    Heat = 3,
    FanOnly = 4,
    Dry = 5,
    Auto = 6,
}

/// What a thermostat is doing right now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Enumeration)]
pub enum ClimateAction {
    #[default]
    Off = 0,
    Cooling = 2,
    Heating = 3,
    Idle = 4,
    Drying = 5,
    Fan = 6,
    Defrosting = 7,
}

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
    /// Offers a choice of its [`Entities::options`]; the client may command one of them.
    Select,
    /// A string the client may command; at most `max_length` bytes of it are accepted.
    Text {
        max_length: u32,
    },
    /// Something the client may trigger. It has no state.
    Button {
        device_class: &'static str,
    },
    /// Something the client may turn on and off.
    Switch {
        device_class: &'static str,
    },
    /// A number the client may set, from `min` to `max` in steps of `step`.
    Number {
        unit: &'static str,
        device_class: &'static str,
        min: f32,
        max: f32,
        step: f32,
    },
    /// A light, which may be dimmable. Colors are not supported.
    Light {
        brightness: bool,
    },
    /// A blind, door or gate. Tilt is not supported.
    Cover {
        device_class: &'static str,
        /// It can be moved to any position, not only opened and closed.
        position: bool,
        stop: bool,
    },
    /// A fan with `speeds` speed levels, or one that is only on or off if zero.
    Fan {
        speeds: u8,
    },
    Lock {
        /// It can also unlatch the door.
        open: bool,
    },
    /// Something that happens, such as a press of a doorbell, of one of the types that are its
    /// [`Entities::options`]. It has no state; announce it with
    /// [`Session::event_frame`](crate::Session::event_frame).
    Event {
        device_class: &'static str,
    },
    /// A thermostat with one target temperature, in °C.
    Climate {
        modes: &'static [ClimateMode],
        min: f32,
        max: f32,
        step: f32,
        /// It reports what it is doing, such as heating.
        action: bool,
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
    /// Stable identifier the client uses to match states with this entity. Unique among all
    /// entities, also those of different sub-devices, as commands carry only the key.
    pub key: u32,
    pub name: String<NAME_CAPACITY>,
    pub category: Category,
    pub kind: Kind,
    /// The [`SubDevice::id`] of the sub-device it belongs to, or 0 for the device itself.
    pub device_id: u32,
}

/// A further device that the device serves, such as a sensor it receives. Clients show it as a
/// device of its own with its entities.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubDevice {
    /// Not zero. Clients keep what a user set up for it, such as its room, by this number.
    pub id: u32,
    pub name: String<NAME_CAPACITY>,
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
    Switch(Option<bool>),
    Number(Option<f32>),
    Light {
        on: bool,
        /// From 0 to 1; `None` for a light that cannot be dimmed.
        brightness: Option<f32>,
    },
    Cover {
        /// 0 is closed, 1 is open.
        position: f32,
        operation: CoverOperation,
    },
    Fan {
        on: bool,
        /// From 1 to the number of speeds; 0 for a fan without speeds.
        speed: u8,
    },
    Lock(LockState),
    Climate {
        mode: ClimateMode,
        target: f32,
        /// The measured temperature; `None` while unknown.
        current: Option<f32>,
        /// `None` if the thermostat does not report what it does.
        action: Option<ClimateAction>,
    },
}

/// A client's wish to control the entity with this `key`; a part that is `None` stays as it is.
/// The session does not check a command against the entity: the device decides whether to follow
/// it, and tells the client the outcome by sending the states again.
#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    /// Choose an `option` of a select.
    Select {
        key: u32,
        option: Text,
    },
    /// Set a text.
    Text {
        key: u32,
        text: Text,
    },
    /// Press a button.
    Button {
        key: u32,
    },
    Switch {
        key: u32,
        on: bool,
    },
    Number {
        key: u32,
        value: f32,
    },
    Light {
        key: u32,
        on: Option<bool>,
        brightness: Option<f32>,
    },
    /// Move a cover: 0 closes it, 1 opens it.
    CoverPosition {
        key: u32,
        position: f32,
    },
    CoverStop {
        key: u32,
    },
    Fan {
        key: u32,
        on: Option<bool>,
        speed: Option<u8>,
    },
    Lock {
        key: u32,
        action: LockAction,
    },
    Climate {
        key: u32,
        mode: Option<ClimateMode>,
        target: Option<f32>,
    },
}

/// The entities of the device, addressed by an index that stays valid for the whole connection.
pub trait Entities {
    fn count(&self) -> usize;
    fn entity(&self, index: usize) -> Option<Entity>;
    /// The state of the entity; `None` for one without, such as a button or an event.
    fn reading(&self, index: usize) -> Option<Value>;

    /// Hands out the options of a select, or the types of an event, one by one. The session may
    /// ask more than once and expects the same each time.
    ///
    /// All of an entity's options must fit one 1024-byte frame together with its name, or the
    /// session closes. A client can only choose options up to [`TEXT_CAPACITY`] bytes.
    fn options(&self, _index: usize, _option: &mut dyn FnMut(&str)) {}

    /// The sub-device at `index`, counted from 0 without gaps. The session may ask more than once
    /// and expects the same each time. All sub-devices must fit one 1024-byte frame together
    /// with the rest of the device info, or the session closes.
    fn sub_device(&self, _index: usize) -> Option<SubDevice> {
        None
    }

    /// Changes whenever something a client learned when it listed the entities or asked for the
    /// device info changes, other than the number of entities: a client that has listed other
    /// entities is disconnected, so that it lists them again.
    fn layout(&self) -> u32 {
        0
    }
}
