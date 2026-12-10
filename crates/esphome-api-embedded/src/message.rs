//! The subset of the ESPHome Native API messages a sensor-only device needs.
//!
//! Messages are declared with `femtopb`, which borrows strings from the
//! buffer they are decoded from and encodes without allocating. Messages
//! without fields have no struct; they are sent as empty payloads.

use femtopb::{EnumValue, Enumeration, Repeated, item_encoding};

pub const HELLO_REQUEST: u16 = 1;
pub const HELLO_RESPONSE: u16 = 2;
pub const DISCONNECT_REQUEST: u16 = 5;
pub const DISCONNECT_RESPONSE: u16 = 6;
pub const PING_REQUEST: u16 = 7;
pub const PING_RESPONSE: u16 = 8;
pub const DEVICE_INFO_REQUEST: u16 = 9;
pub const DEVICE_INFO_RESPONSE: u16 = 10;
pub const LIST_ENTITIES_REQUEST: u16 = 11;
pub const LIST_ENTITIES_BINARY_SENSOR_RESPONSE: u16 = 12;
pub const LIST_ENTITIES_SENSOR_RESPONSE: u16 = 16;
pub const LIST_ENTITIES_TEXT_SENSOR_RESPONSE: u16 = 18;
pub const LIST_ENTITIES_DONE_RESPONSE: u16 = 19;
pub const SUBSCRIBE_STATES_REQUEST: u16 = 20;
pub const BINARY_SENSOR_STATE_RESPONSE: u16 = 21;
pub const SENSOR_STATE_RESPONSE: u16 = 25;
pub const TEXT_SENSOR_STATE_RESPONSE: u16 = 27;
pub const SUBSCRIBE_LOGS_REQUEST: u16 = 28;
pub const SUBSCRIBE_LOGS_RESPONSE: u16 = 29;
pub const GET_TIME_REQUEST: u16 = 36;
pub const GET_TIME_RESPONSE: u16 = 37;
pub const LIST_ENTITIES_SELECT_RESPONSE: u16 = 52;
pub const SELECT_STATE_RESPONSE: u16 = 53;
pub const SELECT_COMMAND_REQUEST: u16 = 54;
pub const LIST_ENTITIES_TEXT_RESPONSE: u16 = 97;
pub const TEXT_STATE_RESPONSE: u16 = 98;
pub const TEXT_COMMAND_REQUEST: u16 = 99;
pub const NOISE_ENCRYPTION_SET_KEY_REQUEST: u16 = 124;
pub const NOISE_ENCRYPTION_SET_KEY_RESPONSE: u16 = 125;
pub const DEVICE_CAPABILITIES_REQUEST: u16 = 149;
pub const DEVICE_CAPABILITIES_RESPONSE: u16 = 150;
pub const DEVICE_WIZARD_REQUEST: u16 = 156;
pub const DEVICE_WIZARD_RESPONSE: u16 = 157;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Enumeration)]
pub enum StateClass {
    #[default]
    None = 0,
    Measurement = 1,
    TotalIncreasing = 2,
    Total = 3,
    MeasurementAngle = 4,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Enumeration)]
pub enum EntityCategory {
    #[default]
    None = 0,
    Config = 1,
    Diagnostic = 2,
}

/// How verbose the log lines are that a client wants; each level includes the ones before it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Enumeration)]
pub enum LogLevel {
    /// No lines at all.
    #[default]
    None = 0,
    Error = 1,
    Warn = 2,
    Info = 3,
    Config = 4,
    Debug = 5,
    Verbose = 6,
    VeryVerbose = 7,
}

impl LogLevel {
    /// Whether a client that asked for `self` wants a line logged at `line`.
    pub fn admits(self, line: LogLevel) -> bool {
        line != LogLevel::None && line <= self
    }
}

/// Why the device asks a client to disconnect.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Enumeration)]
pub enum DisconnectReason {
    #[default]
    Unspecified = 0,
    /// The device is not provisioned and no key may be set right now.
    ProvisioningClosed = 1,
}

#[derive(Clone, Debug, PartialEq, femtopb::Message)]
pub struct DisconnectRequest<'a> {
    #[femtopb(enumeration, tag = 1)]
    pub reason: EnumValue<DisconnectReason>,
    #[femtopb(unknown_fields)]
    pub unknown_fields: femtopb::UnknownFields<'a>,
}

#[derive(Clone, Debug, PartialEq, femtopb::Message)]
pub struct HelloResponse<'a> {
    #[femtopb(uint32, tag = 1)]
    pub api_version_major: u32,
    #[femtopb(uint32, tag = 2)]
    pub api_version_minor: u32,
    #[femtopb(string, tag = 3)]
    pub server_info: &'a str,
    #[femtopb(string, tag = 4)]
    pub name: &'a str,
    #[femtopb(unknown_fields)]
    pub unknown_fields: femtopb::UnknownFields<'a>,
}

#[derive(Clone, Debug, PartialEq, femtopb::Message)]
pub struct DeviceInfoResponse<'a> {
    #[femtopb(string, tag = 2)]
    pub name: &'a str,
    #[femtopb(string, tag = 3)]
    pub mac_address: &'a str,
    #[femtopb(string, tag = 4)]
    pub esphome_version: &'a str,
    #[femtopb(string, tag = 5)]
    pub compilation_time: &'a str,
    #[femtopb(string, tag = 6)]
    pub model: &'a str,
    #[femtopb(string, tag = 12)]
    pub manufacturer: &'a str,
    #[femtopb(string, tag = 13)]
    pub friendly_name: &'a str,
    #[femtopb(bool, tag = 19)]
    pub api_encryption_supported: bool,
    #[femtopb(bool, tag = 26)]
    pub api_encryption_provisionable: bool,
    #[femtopb(unknown_fields)]
    pub unknown_fields: femtopb::UnknownFields<'a>,
}

#[derive(Clone, Debug, PartialEq, femtopb::Message)]
pub struct ListEntitiesSensorResponse<'a> {
    #[femtopb(fixed32, tag = 2)]
    pub key: u32,
    #[femtopb(string, tag = 3)]
    pub name: &'a str,
    #[femtopb(string, tag = 6)]
    pub unit_of_measurement: &'a str,
    #[femtopb(int32, tag = 7)]
    pub accuracy_decimals: i32,
    #[femtopb(string, tag = 9)]
    pub device_class: &'a str,
    #[femtopb(enumeration, tag = 10)]
    pub state_class: EnumValue<StateClass>,
    #[femtopb(enumeration, tag = 13)]
    pub entity_category: EnumValue<EntityCategory>,
    #[femtopb(unknown_fields)]
    pub unknown_fields: femtopb::UnknownFields<'a>,
}

#[derive(Clone, Debug, PartialEq, femtopb::Message)]
pub struct ListEntitiesBinarySensorResponse<'a> {
    #[femtopb(fixed32, tag = 2)]
    pub key: u32,
    #[femtopb(string, tag = 3)]
    pub name: &'a str,
    #[femtopb(string, tag = 5)]
    pub device_class: &'a str,
    #[femtopb(enumeration, tag = 9)]
    pub entity_category: EnumValue<EntityCategory>,
    #[femtopb(unknown_fields)]
    pub unknown_fields: femtopb::UnknownFields<'a>,
}

#[derive(Clone, Debug, PartialEq, femtopb::Message)]
pub struct SensorStateResponse<'a> {
    #[femtopb(fixed32, tag = 1)]
    pub key: u32,
    #[femtopb(float, tag = 2)]
    pub state: f32,
    #[femtopb(bool, tag = 3)]
    pub missing_state: bool,
    #[femtopb(unknown_fields)]
    pub unknown_fields: femtopb::UnknownFields<'a>,
}

#[derive(Clone, Debug, PartialEq, femtopb::Message)]
pub struct BinarySensorStateResponse<'a> {
    #[femtopb(fixed32, tag = 1)]
    pub key: u32,
    #[femtopb(bool, tag = 2)]
    pub state: bool,
    #[femtopb(bool, tag = 3)]
    pub missing_state: bool,
    #[femtopb(unknown_fields)]
    pub unknown_fields: femtopb::UnknownFields<'a>,
}

#[derive(Clone, Debug, PartialEq, femtopb::Message)]
pub struct ListEntitiesTextSensorResponse<'a> {
    #[femtopb(fixed32, tag = 2)]
    pub key: u32,
    #[femtopb(string, tag = 3)]
    pub name: &'a str,
    #[femtopb(enumeration, tag = 7)]
    pub entity_category: EnumValue<EntityCategory>,
    #[femtopb(string, tag = 8)]
    pub device_class: &'a str,
    #[femtopb(unknown_fields)]
    pub unknown_fields: femtopb::UnknownFields<'a>,
}

#[derive(Clone, Debug, PartialEq, femtopb::Message)]
pub struct ListEntitiesSelectResponse<'a> {
    #[femtopb(fixed32, tag = 2)]
    pub key: u32,
    #[femtopb(string, tag = 3)]
    pub name: &'a str,
    #[femtopb(string, repeated, tag = 6)]
    pub options: Repeated<'a, &'a str, item_encoding::String>,
    #[femtopb(enumeration, tag = 8)]
    pub entity_category: EnumValue<EntityCategory>,
    #[femtopb(unknown_fields)]
    pub unknown_fields: femtopb::UnknownFields<'a>,
}

#[derive(Clone, Debug, PartialEq, femtopb::Message)]
pub struct ListEntitiesTextResponse<'a> {
    #[femtopb(fixed32, tag = 2)]
    pub key: u32,
    #[femtopb(string, tag = 3)]
    pub name: &'a str,
    #[femtopb(enumeration, tag = 7)]
    pub entity_category: EnumValue<EntityCategory>,
    #[femtopb(uint32, tag = 9)]
    pub max_length: u32,
    #[femtopb(unknown_fields)]
    pub unknown_fields: femtopb::UnknownFields<'a>,
}

/// The state of a text sensor, a select or a text: all three carry their value as a string.
#[derive(Clone, Debug, PartialEq, femtopb::Message)]
pub struct TextStateResponse<'a> {
    #[femtopb(fixed32, tag = 1)]
    pub key: u32,
    #[femtopb(string, tag = 2)]
    pub state: &'a str,
    #[femtopb(bool, tag = 3)]
    pub missing_state: bool,
    #[femtopb(unknown_fields)]
    pub unknown_fields: femtopb::UnknownFields<'a>,
}

/// A client's wish to set a select or a text to `state`.
#[derive(Clone, Debug, PartialEq, femtopb::Message)]
pub struct TextCommandRequest<'a> {
    #[femtopb(fixed32, tag = 1)]
    pub key: u32,
    #[femtopb(string, tag = 2)]
    pub state: &'a str,
    #[femtopb(unknown_fields)]
    pub unknown_fields: femtopb::UnknownFields<'a>,
}

#[derive(Clone, Debug, PartialEq, femtopb::Message)]
pub struct SubscribeLogsRequest<'a> {
    #[femtopb(enumeration, tag = 1)]
    pub level: EnumValue<LogLevel>,
    #[femtopb(unknown_fields)]
    pub unknown_fields: femtopb::UnknownFields<'a>,
}

#[derive(Clone, Debug, PartialEq, femtopb::Message)]
pub struct SubscribeLogsResponse<'a> {
    #[femtopb(enumeration, tag = 1)]
    pub level: EnumValue<LogLevel>,
    #[femtopb(bytes, tag = 3)]
    pub message: &'a [u8],
    #[femtopb(unknown_fields)]
    pub unknown_fields: femtopb::UnknownFields<'a>,
}

/// The client's answer to a time request. Only the epoch is read: the device has no use for the
/// time zone the client sends along.
#[derive(Clone, Debug, PartialEq, femtopb::Message)]
pub struct GetTimeResponse<'a> {
    #[femtopb(fixed32, tag = 1)]
    pub epoch_seconds: u32,
    #[femtopb(unknown_fields)]
    pub unknown_fields: femtopb::UnknownFields<'a>,
}

#[derive(Clone, Debug, PartialEq, femtopb::Message)]
pub struct WizardCapabilities<'a> {
    /// The device has a wizard, so a device wizard request is answered.
    #[femtopb(bool, tag = 1)]
    pub configured: bool,
    #[femtopb(unknown_fields)]
    pub unknown_fields: femtopb::UnknownFields<'a>,
}

#[derive(Clone, Debug, PartialEq, femtopb::Message)]
pub struct DeviceCapabilitiesResponse<'a> {
    #[femtopb(message, optional, tag = 5)]
    pub wizard: Option<WizardCapabilities<'a>>,
    #[femtopb(unknown_fields)]
    pub unknown_fields: femtopb::UnknownFields<'a>,
}

#[derive(Clone, Debug, PartialEq, femtopb::Message)]
pub struct NoiseEncryptionSetKeyRequest<'a> {
    #[femtopb(bytes, tag = 1)]
    pub key: &'a [u8],
    #[femtopb(unknown_fields)]
    pub unknown_fields: femtopb::UnknownFields<'a>,
}

#[derive(Clone, Debug, PartialEq, femtopb::Message)]
pub struct NoiseEncryptionSetKeyResponse<'a> {
    #[femtopb(bool, tag = 1)]
    pub success: bool,
    #[femtopb(unknown_fields)]
    pub unknown_fields: femtopb::UnknownFields<'a>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use femtopb::Message as _;

    fn encode<'a, M: femtopb::Message<'a>>(message: &M) -> Vec<u8> {
        let mut buf = vec![0; message.encoded_len()];
        message.encode(&mut buf.as_mut_slice()).unwrap();
        buf
    }

    // Reference bytes come from `aioesphomeapi.api_pb2`, the client Home Assistant uses.
    #[test]
    fn hello_response_matches_the_reference_encoding() {
        let message = HelloResponse {
            api_version_major: 1,
            api_version_minor: 10,
            server_info: "x",
            name: "ab",
            ..Default::default()
        };
        assert_eq!(
            encode(&message),
            [
                0x08, 0x01, 0x10, 0x0a, 0x1a, 0x01, b'x', 0x22, 0x02, b'a', b'b'
            ]
        );
    }

    #[test]
    fn disconnect_request_carries_the_reason() {
        let message = DisconnectRequest {
            reason: EnumValue::Known(DisconnectReason::ProvisioningClosed),
            ..Default::default()
        };
        assert_eq!(encode(&message), [0x08, 1]);
        assert_eq!(encode(&DisconnectRequest::default()), []);
    }

    #[test]
    fn sensor_listing_matches_the_reference_encoding() {
        let message = ListEntitiesSensorResponse {
            key: 0x0102_0304,
            name: "T",
            unit_of_measurement: "C",
            accuracy_decimals: 1,
            device_class: "temperature",
            state_class: EnumValue::Known(StateClass::Measurement),
            entity_category: EnumValue::Known(EntityCategory::Diagnostic),
            ..Default::default()
        };
        let mut expected = vec![0x15, 4, 3, 2, 1, 0x1a, 1, b'T', 0x32, 1, b'C', 0x38, 1];
        expected.extend([0x4a, 11]);
        expected.extend(b"temperature");
        expected.extend([0x50, 1, 0x68, 2]);
        assert_eq!(encode(&message), expected);
    }

    #[test]
    fn states_use_fixed_width_keys_and_floats() {
        let sensor = SensorStateResponse {
            key: 1,
            state: 1.5,
            ..Default::default()
        };
        assert_eq!(encode(&sensor), [0x0d, 1, 0, 0, 0, 0x15, 0, 0, 0xc0, 0x3f]);

        let missing = SensorStateResponse {
            key: 1,
            missing_state: true,
            ..Default::default()
        };
        assert_eq!(encode(&missing), [0x0d, 1, 0, 0, 0, 0x18, 1]);

        let binary = BinarySensorStateResponse {
            key: 2,
            state: true,
            ..Default::default()
        };
        assert_eq!(encode(&binary), [0x0d, 2, 0, 0, 0, 0x10, 1]);
    }

    #[test]
    fn device_info_flags_encryption_support() {
        let message = DeviceInfoResponse {
            name: "n",
            mac_address: "AA:BB:CC:DD:EE:FF",
            friendly_name: "f",
            api_encryption_supported: true,
            api_encryption_provisionable: true,
            ..Default::default()
        };
        let mut expected = vec![0x12, 1, b'n', 0x1a, 17];
        expected.extend(b"AA:BB:CC:DD:EE:FF");
        expected.extend([0x6a, 1, b'f', 0x98, 0x01, 1, 0xd0, 0x01, 1]);
        assert_eq!(encode(&message), expected);
    }

    #[test]
    fn set_key_request_decodes_the_raw_key() {
        let mut bytes = vec![0x0a, 32];
        bytes.extend([5; 32]);
        let request = NoiseEncryptionSetKeyRequest::decode(&bytes).unwrap();
        assert_eq!(request.key, &[5; 32]);
        assert_eq!(
            encode(&NoiseEncryptionSetKeyResponse {
                success: true,
                ..Default::default()
            }),
            [0x08, 1]
        );
    }

    #[test]
    fn time_response_decodes_the_epoch_and_skips_the_time_zone() {
        let mut bytes = vec![0x0d, 0, 0xf1, 0x53, 0x65, 0x12, 13];
        bytes.extend(b"Europe/Berlin");
        assert_eq!(
            GetTimeResponse::decode(&bytes).unwrap().epoch_seconds,
            1_700_000_000
        );
    }

    #[test]
    fn capabilities_announce_the_wizard_only_when_there_is_one() {
        let wizard = DeviceCapabilitiesResponse {
            wizard: Some(WizardCapabilities {
                configured: true,
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(encode(&wizard), [0x2a, 2, 0x08, 1]);
        assert_eq!(encode(&DeviceCapabilitiesResponse::default()), []);
    }

    #[test]
    fn text_entities_match_the_reference_encoding() {
        let sensor = ListEntitiesTextSensorResponse {
            key: 0x0102_0304,
            name: "Seen",
            device_class: "timestamp",
            entity_category: EnumValue::Known(EntityCategory::Diagnostic),
            ..Default::default()
        };
        let mut expected = vec![0x15, 4, 3, 2, 1, 0x1a, 4];
        expected.extend(b"Seen");
        expected.extend([0x38, 2, 0x42, 9]);
        expected.extend(b"timestamp");
        assert_eq!(encode(&sensor), expected);

        let options = ["None", "A 000001"];
        let select = ListEntitiesSelectResponse {
            key: 0x0102_0304,
            name: "Home",
            options: Repeated::from_slice(&options),
            entity_category: EnumValue::Known(EntityCategory::Config),
            ..Default::default()
        };
        let mut expected = vec![0x15, 4, 3, 2, 1, 0x1a, 4];
        expected.extend(b"Home");
        expected.extend([0x32, 4]);
        expected.extend(b"None");
        expected.extend([0x32, 8]);
        expected.extend(b"A 000001");
        expected.extend([0x40, 1]);
        assert_eq!(encode(&select), expected);

        let text = ListEntitiesTextResponse {
            key: 0x0102_0304,
            name: "Name",
            entity_category: EnumValue::Known(EntityCategory::Config),
            max_length: 22,
            ..Default::default()
        };
        let mut expected = vec![0x15, 4, 3, 2, 1, 0x1a, 4];
        expected.extend(b"Name");
        expected.extend([0x38, 1, 0x48, 22]);
        assert_eq!(encode(&text), expected);
    }

    #[test]
    fn text_states_and_commands_match_the_reference_encoding() {
        let state = TextStateResponse {
            key: 1,
            state: "x",
            ..Default::default()
        };
        assert_eq!(encode(&state), [0x0d, 1, 0, 0, 0, 0x12, 1, b'x']);
        let missing = TextStateResponse {
            key: 1,
            missing_state: true,
            ..Default::default()
        };
        assert_eq!(encode(&missing), [0x0d, 1, 0, 0, 0, 0x18, 1]);

        // A select command carries a device id after the state, which is skipped.
        let command = TextCommandRequest::decode(&[0x0d, 1, 0, 0, 0, 0x12, 1, b'B', 0x18, 0]);
        let command = command.unwrap();
        assert_eq!((command.key, command.state), (1, "B"));
    }

    #[test]
    fn log_messages_match_the_reference_encoding() {
        let request = SubscribeLogsRequest::decode(&[0x08, 5]).unwrap();
        assert_eq!(request.level, EnumValue::Known(LogLevel::Debug));
        let line = SubscribeLogsResponse {
            level: EnumValue::Known(LogLevel::Warn),
            message: b"hi",
            ..Default::default()
        };
        assert_eq!(encode(&line), [0x08, 2, 0x1a, 2, b'h', b'i']);
    }

    #[test]
    fn a_log_level_admits_the_levels_up_to_itself() {
        assert!(LogLevel::Info.admits(LogLevel::Error));
        assert!(LogLevel::Info.admits(LogLevel::Info));
        assert!(!LogLevel::Info.admits(LogLevel::Debug));
        assert!(!LogLevel::None.admits(LogLevel::Error));
        assert!(!LogLevel::VeryVerbose.admits(LogLevel::None));
    }

    #[test]
    fn decoding_tolerates_unknown_fields() {
        let bytes = [0x0a, 1, 9, 0x78, 3];
        assert_eq!(
            NoiseEncryptionSetKeyRequest::decode(&bytes).unwrap().key,
            &[9]
        );
    }
}
