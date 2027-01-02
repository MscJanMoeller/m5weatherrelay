//! The messages about entities: listing them, stating their values and reading commands.

use femtopb::{EnumValue, Message, Repeated};

use crate::entity::{Category, ClimateMode, Command, Entities, Entity, Kind, Text, Value};
use crate::message::{self, ColorMode, EntityCategory};
use crate::transport::Transport;

/// The features a thermostat announces: it measures the temperature, and maybe reports its action.
pub const CLIMATE_CURRENT_TEMPERATURE: u32 = 1 << 0;
pub const CLIMATE_ACTION: u32 = 1 << 5;

/// Announces the entity at `index`.
pub fn write_listing(
    transport: &mut Transport,
    entities: &dyn Entities,
    index: usize,
) -> Option<usize> {
    let entity = entities.entity(index)?;
    let device_id = entity.device_id;
    let entity_category = EnumValue::Known(match entity.category {
        Category::Primary => EntityCategory::None,
        Category::Config => EntityCategory::Config,
        Category::Diagnostic => EntityCategory::Diagnostic,
    });
    match entity.kind {
        Kind::Sensor {
            unit,
            accuracy_decimals,
            device_class,
            state_class,
        } => transport.send(
            message::LIST_ENTITIES_SENSOR_RESPONSE,
            &message::ListEntitiesSensorResponse {
                key: entity.key,
                name: &entity.name,
                unit_of_measurement: unit,
                accuracy_decimals,
                device_class,
                state_class: EnumValue::Known(state_class),
                entity_category,
                device_id,
                ..Default::default()
            },
        ),
        Kind::BinarySensor { device_class } => transport.send(
            message::LIST_ENTITIES_BINARY_SENSOR_RESPONSE,
            &message::ListEntitiesBinarySensorResponse {
                key: entity.key,
                name: &entity.name,
                device_class,
                entity_category,
                device_id,
                ..Default::default()
            },
        ),
        Kind::TextSensor { device_class } => transport.send(
            message::LIST_ENTITIES_TEXT_SENSOR_RESPONSE,
            &message::ListEntitiesTextSensorResponse {
                key: entity.key,
                name: &entity.name,
                device_class,
                entity_category,
                device_id,
                ..Default::default()
            },
        ),
        Kind::Select => send_with_options(
            transport,
            message::LIST_ENTITIES_SELECT_RESPONSE,
            &message::ListEntitiesSelectResponse {
                key: entity.key,
                name: &entity.name,
                entity_category,
                device_id,
                ..Default::default()
            },
            message::ListEntitiesSelectResponse::OPTIONS_FIELD,
            entities,
            index,
        ),
        Kind::Text { max_length } => transport.send(
            message::LIST_ENTITIES_TEXT_RESPONSE,
            &message::ListEntitiesTextResponse {
                key: entity.key,
                name: &entity.name,
                entity_category,
                max_length,
                device_id,
                ..Default::default()
            },
        ),
        Kind::Button { device_class } => transport.send(
            message::LIST_ENTITIES_BUTTON_RESPONSE,
            &message::ListEntitiesButtonResponse {
                key: entity.key,
                name: &entity.name,
                entity_category,
                device_class,
                device_id,
                ..Default::default()
            },
        ),
        Kind::Switch { device_class } => transport.send(
            message::LIST_ENTITIES_SWITCH_RESPONSE,
            &message::ListEntitiesSwitchResponse {
                key: entity.key,
                name: &entity.name,
                entity_category,
                device_class,
                device_id,
                ..Default::default()
            },
        ),
        Kind::Number {
            unit,
            device_class,
            min,
            max,
            step,
        } => transport.send(
            message::LIST_ENTITIES_NUMBER_RESPONSE,
            &message::ListEntitiesNumberResponse {
                key: entity.key,
                name: &entity.name,
                min_value: min,
                max_value: max,
                step,
                entity_category,
                unit_of_measurement: unit,
                device_class,
                device_id,
                ..Default::default()
            },
        ),
        Kind::Light { brightness } => {
            let mode = if brightness {
                ColorMode::Brightness
            } else {
                ColorMode::OnOff
            };
            transport.send(
                message::LIST_ENTITIES_LIGHT_RESPONSE,
                &message::ListEntitiesLightResponse {
                    key: entity.key,
                    name: &entity.name,
                    supported_color_modes: Repeated::from_slice(&[EnumValue::Known(mode)]),
                    entity_category,
                    device_id,
                    ..Default::default()
                },
            )
        }
        Kind::Cover {
            device_class,
            position,
            stop,
        } => transport.send(
            message::LIST_ENTITIES_COVER_RESPONSE,
            &message::ListEntitiesCoverResponse {
                key: entity.key,
                name: &entity.name,
                supports_position: position,
                device_class,
                entity_category,
                supports_stop: stop,
                device_id,
                ..Default::default()
            },
        ),
        Kind::Fan { speeds } => transport.send(
            message::LIST_ENTITIES_FAN_RESPONSE,
            &message::ListEntitiesFanResponse {
                key: entity.key,
                name: &entity.name,
                supports_speed: speeds > 0,
                supported_speed_count: i32::from(speeds),
                entity_category,
                device_id,
                ..Default::default()
            },
        ),
        Kind::Lock { open } => transport.send(
            message::LIST_ENTITIES_LOCK_RESPONSE,
            &message::ListEntitiesLockResponse {
                key: entity.key,
                name: &entity.name,
                entity_category,
                supports_open: open,
                device_id,
                ..Default::default()
            },
        ),
        Kind::Event { device_class } => send_with_options(
            transport,
            message::LIST_ENTITIES_EVENT_RESPONSE,
            &message::ListEntitiesEventResponse {
                key: entity.key,
                name: &entity.name,
                entity_category,
                device_class,
                device_id,
                ..Default::default()
            },
            message::ListEntitiesEventResponse::OPTIONS_FIELD,
            entities,
            index,
        ),
        Kind::Climate {
            modes,
            min,
            max,
            step,
            action,
        } => {
            let mut supported = [EnumValue::Known(ClimateMode::Off); 7];
            for (to, &mode) in supported.iter_mut().zip(modes) {
                *to = EnumValue::Known(mode);
            }
            let mut feature_flags = CLIMATE_CURRENT_TEMPERATURE;
            if action {
                feature_flags |= CLIMATE_ACTION;
            }
            transport.send(
                message::LIST_ENTITIES_CLIMATE_RESPONSE,
                &message::ListEntitiesClimateResponse {
                    key: entity.key,
                    name: &entity.name,
                    supported_modes: Repeated::from_slice(
                        &supported[..modes.len().min(supported.len())],
                    ),
                    visual_min_temperature: min,
                    visual_max_temperature: max,
                    visual_target_temperature_step: step,
                    entity_category,
                    feature_flags,
                    device_id,
                    ..Default::default()
                },
            )
        }
    }
}

/// States the value of the entity at `index`, if it has one.
pub fn write_state(
    transport: &mut Transport,
    entities: &dyn Entities,
    index: usize,
) -> Option<usize> {
    let value = entities.reading(index)?;
    let Entity { key, device_id, .. } = entities.entity(index)?;
    let (id, text) = match value {
        Value::Sensor(value) => {
            let id = message::SENSOR_STATE_RESPONSE;
            return send_number_state(transport, id, key, device_id, value);
        }
        Value::Number(value) => {
            let id = message::NUMBER_STATE_RESPONSE;
            return send_number_state(transport, id, key, device_id, value);
        }
        Value::BinarySensor(value) => {
            return transport.send(
                message::BINARY_SENSOR_STATE_RESPONSE,
                &message::BinarySensorStateResponse {
                    key,
                    state: value.unwrap_or_default(),
                    missing_state: value.is_none(),
                    device_id,
                    ..Default::default()
                },
            );
        }
        Value::Switch(value) => {
            return transport.send(
                message::SWITCH_STATE_RESPONSE,
                &message::SwitchStateResponse {
                    key,
                    state: value.unwrap_or_default(),
                    missing_state: value.is_none(),
                    device_id,
                    ..Default::default()
                },
            );
        }
        Value::Light { on, brightness } => {
            let mode = if brightness.is_some() {
                ColorMode::Brightness
            } else {
                ColorMode::OnOff
            };
            return transport.send(
                message::LIGHT_STATE_RESPONSE,
                &message::LightStateResponse {
                    key,
                    state: on,
                    brightness: brightness.unwrap_or_default(),
                    color_mode: EnumValue::Known(mode),
                    device_id,
                    ..Default::default()
                },
            );
        }
        Value::Cover {
            position,
            operation,
        } => {
            return transport.send(
                message::COVER_STATE_RESPONSE,
                &message::CoverStateResponse {
                    key,
                    position,
                    current_operation: EnumValue::Known(operation),
                    device_id,
                    ..Default::default()
                },
            );
        }
        Value::Fan { on, speed } => {
            return transport.send(
                message::FAN_STATE_RESPONSE,
                &message::FanStateResponse {
                    key,
                    state: on,
                    speed_level: i32::from(speed),
                    device_id,
                    ..Default::default()
                },
            );
        }
        Value::Lock(state) => {
            return transport.send(
                message::LOCK_STATE_RESPONSE,
                &message::LockStateResponse {
                    key,
                    state: EnumValue::Known(state),
                    device_id,
                    ..Default::default()
                },
            );
        }
        Value::Climate {
            mode,
            target,
            current,
            action,
        } => {
            return transport.send(
                message::CLIMATE_STATE_RESPONSE,
                &message::ClimateStateResponse {
                    key,
                    mode: EnumValue::Known(mode),
                    // Clients show a temperature that is not a number as unknown.
                    current_temperature: current.unwrap_or(f32::NAN),
                    target_temperature: target,
                    action: EnumValue::Known(action.unwrap_or_default()),
                    device_id,
                    ..Default::default()
                },
            );
        }
        Value::TextSensor(text) => (message::TEXT_SENSOR_STATE_RESPONSE, text),
        Value::Select(text) => (message::SELECT_STATE_RESPONSE, text),
        Value::Text(text) => (message::TEXT_STATE_RESPONSE, text),
    };
    transport.send(
        id,
        &message::TextStateResponse {
            key,
            state: text.as_deref().unwrap_or_default(),
            missing_state: text.is_none(),
            device_id,
            ..Default::default()
        },
    )
}

/// Announces that an event of one of the entity's types happened.
pub fn write_event(
    transport: &mut Transport,
    device_id: u32,
    key: u32,
    event_type: &str,
) -> Option<usize> {
    transport.send(
        message::EVENT_RESPONSE,
        &message::EventResponse {
            key,
            event_type,
            device_id,
            ..Default::default()
        },
    )
}

/// The command in a command request; `None` for another message, one that does not decode, and
/// one whose text is too long to be any option or text of the device.
pub fn read_command(id: u16, data: &[u8]) -> Option<Command> {
    Some(match id {
        message::SELECT_COMMAND_REQUEST => {
            let request = message::TextCommandRequest::decode(data).ok()?;
            Command::Select {
                key: request.key,
                option: Text::try_from(request.state).ok()?,
            }
        }
        message::TEXT_COMMAND_REQUEST => {
            let request = message::TextCommandRequest::decode(data).ok()?;
            Command::Text {
                key: request.key,
                text: Text::try_from(request.state).ok()?,
            }
        }
        message::BUTTON_COMMAND_REQUEST => Command::Button {
            key: message::ButtonCommandRequest::decode(data).ok()?.key,
        },
        message::SWITCH_COMMAND_REQUEST => {
            let request = message::SwitchCommandRequest::decode(data).ok()?;
            Command::Switch {
                key: request.key,
                on: request.state,
            }
        }
        message::NUMBER_COMMAND_REQUEST => {
            let request = message::NumberCommandRequest::decode(data).ok()?;
            Command::Number {
                key: request.key,
                value: request.state,
            }
        }
        message::LIGHT_COMMAND_REQUEST => {
            let request = message::LightCommandRequest::decode(data).ok()?;
            Command::Light {
                key: request.key,
                on: request.has_state.then_some(request.state),
                brightness: request.has_brightness.then_some(request.brightness),
            }
        }
        message::COVER_COMMAND_REQUEST => {
            let request = message::CoverCommandRequest::decode(data).ok()?;
            if request.stop {
                Command::CoverStop { key: request.key }
            } else {
                Command::CoverPosition {
                    key: request.key,
                    position: request.has_position.then_some(request.position)?,
                }
            }
        }
        message::FAN_COMMAND_REQUEST => {
            let request = message::FanCommandRequest::decode(data).ok()?;
            let speed = request.has_speed_level.then_some(request.speed_level);
            Command::Fan {
                key: request.key,
                on: request.has_state.then_some(request.state),
                speed: speed.and_then(|speed| u8::try_from(speed).ok()),
            }
        }
        message::LOCK_COMMAND_REQUEST => {
            let request = message::LockCommandRequest::decode(data).ok()?;
            let EnumValue::Known(action) = request.command else {
                return None;
            };
            Command::Lock {
                key: request.key,
                action,
            }
        }
        message::CLIMATE_COMMAND_REQUEST => {
            let request = message::ClimateCommandRequest::decode(data).ok()?;
            let mode = match request.mode {
                EnumValue::Known(mode) if request.has_mode => Some(mode),
                _ => None,
            };
            Command::Climate {
                key: request.key,
                mode,
                target: request
                    .has_target_temperature
                    .then_some(request.target_temperature),
            }
        }
        _ => return None,
    })
}

fn send_number_state(
    transport: &mut Transport,
    id: u16,
    key: u32,
    device_id: u32,
    value: Option<f32>,
) -> Option<usize> {
    transport.send(
        id,
        &message::SensorStateResponse {
            key,
            state: value.unwrap_or_default(),
            missing_state: value.is_none(),
            device_id,
            ..Default::default()
        },
    )
}

/// Sends the device info followed by the sub-devices.
///
/// Like options, they are not held anywhere: the application hands them out once to learn their
/// length and once to write them.
pub fn write_device_info(
    transport: &mut Transport,
    info: &message::DeviceInfoResponse<'_>,
    entities: Option<&dyn Entities>,
) -> Option<usize> {
    let tag = message::varint(message::DeviceInfoResponse::DEVICES_FIELD << 3 | 2);
    let each = |write: &mut dyn FnMut(&message::SubDeviceInfo<'_>)| {
        let Some(entities) = entities else { return };
        let mut index = 0;
        while let Some(device) = entities.sub_device(index) {
            write(&message::SubDeviceInfo {
                device_id: device.id,
                name: &device.name,
                ..Default::default()
            });
            index += 1;
        }
    };
    let mut devices_len = 0;
    each(&mut |device| {
        let len = device.encoded_len();
        devices_len += tag.len() + message::varint(len).len() + len;
    });
    let len = info.encoded_len();
    transport.write_message(message::DEVICE_INFO_RESPONSE, len + devices_len, |buf| {
        let (head, mut rest) = buf.split_at_mut(len);
        let mut cursor = head;
        // The buffer has exactly the encoded length.
        let _ = info.encode(&mut cursor);
        each(&mut |device| {
            let length = message::varint(device.encoded_len());
            put(&mut rest, &tag);
            put(&mut rest, &length);
            if let Some((to, tail)) =
                core::mem::take(&mut rest).split_at_mut_checked(device.encoded_len())
            {
                let mut cursor = to;
                let _ = device.encode(&mut cursor);
                rest = tail;
            }
        });
    })
}

/// Writes `part` to the start of `rest`, if it fits, and moves past it.
fn put(rest: &mut &mut [u8], part: &[u8]) {
    if let Some((to, tail)) = core::mem::take(rest).split_at_mut_checked(part.len()) {
        to.copy_from_slice(part);
        *rest = tail;
    }
}

/// Sends `message` followed by the entity's options in the repeated string field `field`.
///
/// They are not held anywhere: the application hands them out once to learn their length and
/// once to write them.
fn send_with_options<'m, M: Message<'m>>(
    transport: &mut Transport,
    id: u16,
    message: &M,
    field: u8,
    entities: &dyn Entities,
    index: usize,
) -> Option<usize> {
    let tag = field << 3 | 2;
    let mut options_len = 0;
    entities.options(index, &mut |option| {
        options_len += 1 + message::varint(option.len()).len() + option.len();
    });
    let len = message.encoded_len();
    transport.write_message(id, len + options_len, |buf| {
        let (head, mut rest) = buf.split_at_mut(len);
        let mut cursor = head;
        // The buffer has exactly the encoded length.
        let _ = message.encode(&mut cursor);
        entities.options(index, &mut |option| {
            let length = message::varint(option.len());
            for part in [&[tag][..], &length, option.as_bytes()] {
                put(&mut rest, part);
            }
        });
    })
}
