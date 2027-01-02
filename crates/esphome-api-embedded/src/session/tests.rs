use super::*;
use crate::entity::{
    Category, ClimateAction, ClimateMode, CoverOperation, Entity, Kind, LockAction, LockState,
    StateClass, SubDevice, Text, Value,
};
use crate::entity_messages::{CLIMATE_ACTION, CLIMATE_CURRENT_TEMPERATURE};
use crate::message::{ColorMode, EntityCategory};
use crate::noise::TAG_LEN;
use crate::transport::{
    NOISE, PLAINTEXT, PLAINTEXT_HEADER_MAX_LEN, Parsed, parse, write_plaintext_header,
};

const IDENTITY: Identity = Identity {
    name: "node1",
    friendly_name: "Demo device",
    mac: [0xaa, 0xbb, 0xcc, 0x01, 0x02, 0x03],
    manufacturer: "Example",
    model: "Demo",
    version: "0.1.0",
    wizard: WIZARD,
};
const WIZARD: &str = r#"{"version":1,"pages":[{"title":"Demo","description":"Hello"}]}"#;
const KEY: [u8; 32] = [7; 32];

/// A set-key request as clients send it: the key is base64 text.
fn key_request(key: &[u8]) -> std::vec::Vec<u8> {
    let text = base64::encode(key);
    [
        &[0x0a, u8::try_from(text.len()).unwrap()][..],
        text.as_bytes(),
    ]
    .concat()
}

struct Fake {
    entities: std::vec::Vec<(Entity, Value)>,
    layout: u32,
    sub_devices: std::vec::Vec<(u32, &'static str)>,
}

impl Fake {
    fn new(values: &[Value]) -> Self {
        Self {
            layout: 0,
            sub_devices: std::vec::Vec::new(),
            entities: values
                .iter()
                .enumerate()
                .map(|(index, value)| {
                    let (kind, category) = match value {
                        Value::Sensor(_) => (
                            Kind::Sensor {
                                unit: "C",
                                accuracy_decimals: 1,
                                device_class: "temperature",
                                state_class: StateClass::Measurement,
                            },
                            Category::Primary,
                        ),
                        Value::BinarySensor(_) => (
                            Kind::BinarySensor {
                                device_class: "moisture",
                            },
                            Category::Primary,
                        ),
                        Value::TextSensor(_) => (
                            Kind::TextSensor {
                                device_class: "timestamp",
                            },
                            Category::Diagnostic,
                        ),
                        Value::Select(_) => (Kind::Select, Category::Config),
                        Value::Text(_) => (Kind::Text { max_length: 22 }, Category::Config),
                        Value::Switch(_) => (Kind::Switch { device_class: "" }, Category::Primary),
                        Value::Number(_) => (
                            Kind::Number {
                                unit: "C",
                                device_class: "temperature",
                                min: -10.0,
                                max: 30.0,
                                step: 0.5,
                            },
                            Category::Config,
                        ),
                        Value::Light { .. } => {
                            (Kind::Light { brightness: true }, Category::Primary)
                        }
                        Value::Cover { .. } => (
                            Kind::Cover {
                                device_class: "blind",
                                position: true,
                                stop: true,
                            },
                            Category::Primary,
                        ),
                        Value::Fan { .. } => (Kind::Fan { speeds: 3 }, Category::Primary),
                        Value::Lock(_) => (Kind::Lock { open: true }, Category::Primary),
                        Value::Climate { .. } => (
                            Kind::Climate {
                                modes: &[ClimateMode::Off, ClimateMode::Heat],
                                min: 5.0,
                                max: 25.0,
                                step: 0.5,
                                action: true,
                            },
                            Category::Primary,
                        ),
                    };
                    let entity = Entity {
                        key: 100 + index as u32,
                        name: String::try_from(
                            [
                                "First", "Second", "Third", "Fourth", "Fifth", "Sixth", "Seventh",
                            ][index],
                        )
                        .unwrap(),
                        category: if index == 1 {
                            Category::Diagnostic
                        } else {
                            category
                        },
                        kind,
                        device_id: 0,
                    };
                    (entity, value.clone())
                })
                .collect(),
        }
    }
}

impl Entities for Fake {
    fn count(&self) -> usize {
        self.entities.len()
    }

    fn entity(&self, index: usize) -> Option<Entity> {
        self.entities.get(index).map(|(entity, _)| entity.clone())
    }

    fn reading(&self, index: usize) -> Option<Value> {
        let (entity, value) = self.entities.get(index)?;
        (!matches!(entity.kind, Kind::Event { .. })).then(|| value.clone())
    }

    fn options(&self, index: usize, option: &mut dyn FnMut(&str)) {
        match self.entities.get(index).map(|(entity, _)| &entity.kind) {
            Some(Kind::Select) => ["None", "Option 1"].into_iter().for_each(option),
            Some(Kind::Event { .. }) => ["single", "double"].into_iter().for_each(option),
            _ => {}
        }
    }

    fn layout(&self) -> u32 {
        self.layout
    }

    fn sub_device(&self, index: usize) -> Option<SubDevice> {
        let &(id, name) = self.sub_devices.get(index)?;
        Some(SubDevice {
            id,
            name: String::try_from(name).unwrap(),
        })
    }
}

fn entities() -> Fake {
    Fake::new(&[
        Value::Sensor(Some(21.5)),
        Value::Sensor(None),
        Value::BinarySensor(Some(true)),
    ])
}

fn plain_frame(id: u16, body: &[u8]) -> std::vec::Vec<u8> {
    let mut header = [0; PLAINTEXT_HEADER_MAX_LEN];
    let len = write_plaintext_header(&mut header, id, body.len()).unwrap();
    [&header[..len], body].concat()
}

fn feed(session: &mut Session, bytes: &[u8]) {
    session.receive_buffer()[..bytes.len()].copy_from_slice(bytes);
    session.received(bytes.len());
}

fn drain(session: &mut Session, entities: &dyn Entities) -> std::vec::Vec<std::vec::Vec<u8>> {
    let mut frames = std::vec::Vec::new();
    while let Some(frame) = session.poll_transmit(entities) {
        frames.push(frame.to_vec());
    }
    frames
}

fn plain_message(frame: &[u8]) -> (u16, std::vec::Vec<u8>) {
    let Parsed::Frame {
        header_len,
        body_len,
        msg_type,
    } = parse(frame)
    else {
        panic!("not a plaintext frame: {frame:?}");
    };
    assert_eq!(frame.len(), header_len + body_len);
    (msg_type, frame[header_len..].to_vec())
}

fn plain_ids(frames: &[std::vec::Vec<u8>]) -> std::vec::Vec<u16> {
    frames.iter().map(|frame| plain_message(frame).0).collect()
}

#[test]
fn plaintext_connection_setup() {
    let mut session = Session::unprovisioned(&IDENTITY, [9; 32]);
    let entities = entities();

    feed(
        &mut session,
        &plain_frame(message::HELLO_REQUEST, b"\x0a\x02ha"),
    );
    let frames = drain(&mut session, &entities);
    let (id, body) = plain_message(&frames[0]);
    assert_eq!((frames.len(), id), (1, message::HELLO_RESPONSE));
    let hello = message::HelloResponse::decode(&body).unwrap();
    assert_eq!((hello.api_version_major, hello.name), (1, "node1"));

    feed(
        &mut session,
        &plain_frame(message::DEVICE_INFO_REQUEST, &[]),
    );
    let frames = drain(&mut session, &entities);
    let (_, body) = plain_message(&frames[0]);
    let info = message::DeviceInfoResponse::decode(&body).unwrap();
    assert_eq!(info.mac_address, "AA:BB:CC:01:02:03");
    assert_eq!(info.friendly_name, "Demo device");
    assert!(info.api_encryption_supported);
    assert!(info.api_encryption_provisionable);

    // Home Assistant lists the entities before it provisions a key; it learns none.
    feed(
        &mut session,
        &plain_frame(message::LIST_ENTITIES_REQUEST, &[]),
    );
    assert_eq!(
        plain_ids(&drain(&mut session, &entities)),
        [message::LIST_ENTITIES_DONE_RESPONSE]
    );

    feed(
        &mut session,
        &plain_frame(message::SUBSCRIBE_STATES_REQUEST, &[]),
    );
    session.request_states();
    assert!(drain(&mut session, &entities).is_empty());

    feed(&mut session, &plain_frame(message::PING_REQUEST, &[]));
    assert_eq!(
        plain_ids(&drain(&mut session, &entities)),
        [message::PING_RESPONSE]
    );

    feed(&mut session, &plain_frame(message::DISCONNECT_REQUEST, &[]));
    assert_eq!(
        plain_ids(&drain(&mut session, &entities)),
        [message::DISCONNECT_RESPONSE]
    );
    assert!(session.is_closed());
}

#[test]
fn requests_may_arrive_in_pieces_or_all_at_once() {
    let entities = entities();
    let requests = [
        plain_frame(message::PING_REQUEST, &[]),
        plain_frame(message::PING_REQUEST, &[]),
    ]
    .concat();

    let mut session = Session::unprovisioned(&IDENTITY, [9; 32]);
    feed(&mut session, &requests);
    assert_eq!(drain(&mut session, &entities).len(), 2);

    let mut session = Session::unprovisioned(&IDENTITY, [9; 32]);
    for byte in requests {
        assert!(session.poll_transmit(&entities).is_none());
        feed(&mut session, &[byte]);
        if let Some(frame) = session.poll_transmit(&entities) {
            assert_eq!(plain_message(frame).0, message::PING_RESPONSE);
        }
    }
}

#[test]
fn unknown_messages_are_ignored() {
    let mut session = Session::unprovisioned(&IDENTITY, [9; 32]);
    let entities = entities();
    feed(&mut session, &plain_frame(34, &[1, 2, 3]));
    feed(&mut session, &plain_frame(message::PING_REQUEST, &[]));
    assert_eq!(
        plain_ids(&drain(&mut session, &entities)),
        [message::PING_RESPONSE]
    );
    assert!(!session.is_closed());
}

#[test]
fn unprovisioned_session_refuses_unknown_indicators() {
    let mut session = Session::unprovisioned(&IDENTITY, [9; 32]);
    feed(&mut session, &[2, 0, 0]);
    let frames = drain(&mut session, &entities());
    assert_eq!(frames, [b"\0Bad indicator byte".to_vec()]);
    assert!(session.is_closed());
}

#[test]
fn unprovisioned_session_accepts_noise_with_the_zero_key() {
    let mut session = Session::unprovisioned(&IDENTITY, [9; 32]);
    let mut client = Client::new(&[0; 32]);
    connected(&mut client, &mut session);
    let entities = entities();

    feed(
        &mut session,
        &client.frame(message::DEVICE_INFO_REQUEST, &[]),
    );
    let frames = drain(&mut session, &entities);
    let (_, body) = client.message(&frames[0]);
    let info = message::DeviceInfoResponse::decode(&body).unwrap();
    assert!(info.api_encryption_provisionable);

    let request = key_request(&KEY);
    feed(
        &mut session,
        &client.frame(message::NOISE_ENCRYPTION_SET_KEY_REQUEST, &request),
    );
    assert!(drain(&mut session, &entities).is_empty());
    assert_eq!(session.take_key_update(), Some(KEY));
    session.key_stored(true);
    let frames = drain(&mut session, &entities);
    assert_eq!(
        client.message(&frames[0]),
        (message::NOISE_ENCRYPTION_SET_KEY_RESPONSE, vec![0x08, 1])
    );
}

#[test]
fn unprovisioned_session_refuses_noise_with_another_key() {
    let mut session = Session::unprovisioned(&IDENTITY, [9; 32]);
    let mut client = Client::new(&KEY);
    feed(&mut session, &Client::hello());
    drain(&mut session, &entities());
    feed(&mut session, &client.first_message());
    let frames = drain(&mut session, &entities());
    assert_eq!(
        frames,
        [[&[NOISE, 0, 22, 1][..], b"Handshake MAC failure"].concat()]
    );
    assert!(session.is_closed());
}

#[test]
fn oversized_and_malformed_frames_close_the_session() {
    let entities = entities();
    let mut session = Session::unprovisioned(&IDENTITY, [9; 32]);
    feed(
        &mut session,
        &plain_frame(message::PING_REQUEST, &[0; 300])[..8],
    );
    assert!(drain(&mut session, &entities).is_empty());
    assert!(session.is_closed());

    let mut session = Session::unprovisioned(&IDENTITY, [9; 32]);
    feed(&mut session, &[PLAINTEXT, 0x80, 0x80, 0x80, 0x01]);
    assert!(drain(&mut session, &entities).is_empty());
    assert!(session.is_closed());
}

#[test]
fn refresh_resends_states_to_subscribers_only() {
    let mut session = Session::encrypted(&IDENTITY, KEY, [9; 32]);
    let mut client = Client::new(&KEY);
    connected(&mut client, &mut session);
    let entities = entities();
    feed(
        &mut session,
        &client.frame(message::LIST_ENTITIES_REQUEST, &[]),
    );
    drain(&mut session, &entities);

    session.request_states();
    assert!(drain(&mut session, &entities).is_empty());

    feed(
        &mut session,
        &client.frame(message::SUBSCRIBE_STATES_REQUEST, &[]),
    );
    drain(&mut session, &entities);
    session.request_states();
    assert_eq!(drain(&mut session, &entities).len(), 3);
}

#[test]
fn new_entities_disconnect_the_client_so_that_it_lists_again() {
    let mut session = Session::encrypted(&IDENTITY, KEY, [9; 32]);
    let mut client = Client::new(&KEY);
    connected(&mut client, &mut session);
    feed(
        &mut session,
        &client.frame(message::LIST_ENTITIES_REQUEST, &[]),
    );
    client.messages(&drain(&mut session, &entities()));
    feed(
        &mut session,
        &client.frame(message::SUBSCRIBE_STATES_REQUEST, &[]),
    );
    client.messages(&drain(&mut session, &entities()));

    let mut more = Fake::new(&[
        Value::Sensor(None),
        Value::Sensor(None),
        Value::Sensor(None),
    ]);
    more.entities.push(entities().entities[0].clone());
    session.request_states();
    let messages = client.messages(&drain(&mut session, &more));
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].0, message::DISCONNECT_REQUEST);
    assert!(session.is_closed());
}

#[test]
fn key_provisioning_waits_for_the_store() {
    let mut session = Session::unprovisioned(&IDENTITY, [9; 32]);
    let mut client = Client::new(&[0; 32]);
    connected(&mut client, &mut session);
    let entities = entities();
    let request = key_request(&KEY);
    feed(
        &mut session,
        &[
            client.frame(message::NOISE_ENCRYPTION_SET_KEY_REQUEST, &request),
            client.frame(message::PING_REQUEST, &[]),
        ]
        .concat(),
    );

    assert!(drain(&mut session, &entities).is_empty());
    assert_eq!(session.take_key_update(), Some(KEY));
    assert_eq!(session.take_key_update(), None);
    assert!(drain(&mut session, &entities).is_empty());

    session.key_stored(true);
    let frames = drain(&mut session, &entities);
    assert_eq!(frames.len(), 2);
    assert_eq!(
        client.message(&frames[0]),
        (message::NOISE_ENCRYPTION_SET_KEY_RESPONSE, vec![0x08, 1])
    );
    assert_eq!(client.message(&frames[1]).0, message::PING_RESPONSE);
}

#[test]
fn invalid_keys_are_refused_without_asking_the_caller() {
    let entities = entities();
    for request in [
        vec![0x0a, 2, 1, 2],
        key_request(&[0; 32]),
        key_request(&[7; 31]),
        key_request(&[7; 33]),
        // A key of the right length that is not base64 text.
        [&[0x0a, 32][..], &KEY].concat(),
    ] {
        let mut session = Session::unprovisioned(&IDENTITY, [9; 32]);
        let mut client = Client::new(&[0; 32]);
        connected(&mut client, &mut session);
        feed(
            &mut session,
            &client.frame(message::NOISE_ENCRYPTION_SET_KEY_REQUEST, &request),
        );
        let frames = drain(&mut session, &entities);
        assert_eq!(
            client.message(&frames[0]),
            (message::NOISE_ENCRYPTION_SET_KEY_RESPONSE, vec![])
        );
        assert_eq!(session.take_key_update(), None);
    }
}

#[test]
fn keys_are_never_accepted_over_plaintext() {
    let mut session = Session::unprovisioned(&IDENTITY, [9; 32]);
    let request = key_request(&KEY);
    feed(
        &mut session,
        &plain_frame(message::NOISE_ENCRYPTION_SET_KEY_REQUEST, &request),
    );
    let frames = drain(&mut session, &entities());
    assert_eq!(
        plain_message(&frames[0]),
        (message::NOISE_ENCRYPTION_SET_KEY_RESPONSE, vec![])
    );
    assert_eq!(session.take_key_update(), None);
}

fn disconnect_reason(body: &[u8]) -> EnumValue<DisconnectReason> {
    message::DisconnectRequest::decode(body).unwrap().reason
}

#[test]
fn closed_provisioning_disconnects_after_the_hello() {
    let entities = entities();
    let mut session = Session::unprovisioned(&IDENTITY, [9; 32]);
    session.close_provisioning();
    assert!(drain(&mut session, &entities).is_empty());

    feed(&mut session, &plain_frame(message::HELLO_REQUEST, &[]));
    let frames = drain(&mut session, &entities);
    assert_eq!(
        plain_ids(&frames),
        [message::HELLO_RESPONSE, message::DISCONNECT_REQUEST]
    );
    assert_eq!(
        disconnect_reason(&plain_message(&frames[1]).1),
        EnumValue::Known(DisconnectReason::ProvisioningClosed)
    );
    assert!(session.is_closed());
}

#[test]
fn closing_provisioning_ends_an_open_session() {
    let entities = entities();
    let mut session = Session::unprovisioned(&IDENTITY, [9; 32]);
    let mut client = Client::new(&[0; 32]);
    connected(&mut client, &mut session);
    feed(&mut session, &client.frame(message::HELLO_REQUEST, &[]));
    client.messages(&drain(&mut session, &entities));

    session.close_provisioning();
    let messages = client.messages(&drain(&mut session, &entities));
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].0, message::DISCONNECT_REQUEST);
    assert_eq!(
        disconnect_reason(&messages[0].1),
        EnumValue::Known(DisconnectReason::ProvisioningClosed)
    );
    assert!(session.is_closed());
}

#[test]
fn closing_provisioning_leaves_encrypted_sessions_alone() {
    let mut session = Session::encrypted(&IDENTITY, KEY, [9; 32]);
    let mut client = Client::new(&KEY);
    connected(&mut client, &mut session);
    session.close_provisioning();
    feed(&mut session, &client.frame(message::HELLO_REQUEST, &[]));
    let frames = drain(&mut session, &entities());
    assert_eq!(frames.len(), 1);
    assert_eq!(client.message(&frames[0]).0, message::HELLO_RESPONSE);
    assert!(!session.is_closed());
}

/// A client built on `snow`, an independent Noise implementation.
struct Client {
    handshake: Option<snow::HandshakeState>,
    transport: Option<snow::TransportState>,
}

impl Client {
    fn new(psk: &[u8; 32]) -> Self {
        let handshake = snow::Builder::new("Noise_NNpsk0_25519_ChaChaPoly_SHA256".parse().unwrap())
            .psk(0, psk)
            .unwrap()
            .prologue(b"NoiseAPIInit\0\0")
            .unwrap()
            .build_initiator()
            .unwrap();
        Self {
            handshake: Some(handshake),
            transport: None,
        }
    }

    fn hello() -> std::vec::Vec<u8> {
        vec![NOISE, 0, 0]
    }

    fn first_message(&mut self) -> std::vec::Vec<u8> {
        let mut buf = [0; 64];
        let len = self
            .handshake
            .as_mut()
            .unwrap()
            .write_message(&[], &mut buf)
            .unwrap();
        [&[NOISE, 0, 49, 0][..], &buf[..len]].concat()
    }

    fn finish(&mut self, reply: &[u8]) {
        assert_eq!(&reply[..4], &[NOISE, 0, 49, 0]);
        let mut handshake = self.handshake.take().unwrap();
        handshake.read_message(&reply[4..], &mut [0; 64]).unwrap();
        self.transport = Some(handshake.into_transport_mode().unwrap());
    }

    fn frame(&mut self, id: u16, body: &[u8]) -> std::vec::Vec<u8> {
        let plain = [
            &id.to_be_bytes()[..],
            &(body.len() as u16).to_be_bytes(),
            body,
        ]
        .concat();
        let mut sealed = vec![0; plain.len() + TAG_LEN];
        let len = self
            .transport
            .as_mut()
            .unwrap()
            .write_message(&plain, &mut sealed)
            .unwrap();
        [&[NOISE][..], &(len as u16).to_be_bytes(), &sealed[..len]].concat()
    }

    fn message(&mut self, frame: &[u8]) -> (u16, std::vec::Vec<u8>) {
        assert_eq!(frame[0], NOISE);
        assert_eq!(
            usize::from(u16::from_be_bytes([frame[1], frame[2]])),
            frame.len() - 3
        );
        let mut plain = vec![0; frame.len()];
        let len = self
            .transport
            .as_mut()
            .unwrap()
            .read_message(&frame[3..], &mut plain)
            .unwrap();
        let id = u16::from_be_bytes([plain[0], plain[1]]);
        let data_len = usize::from(u16::from_be_bytes([plain[2], plain[3]]));
        assert_eq!(len, 4 + data_len);
        (id, plain[4..len].to_vec())
    }

    /// Reads every frame in order; the transport counts them, so none may be skipped.
    fn messages(
        &mut self,
        frames: &[std::vec::Vec<u8>],
    ) -> std::vec::Vec<(u16, std::vec::Vec<u8>)> {
        frames.iter().map(|frame| self.message(frame)).collect()
    }
}

fn connected(client: &mut Client, session: &mut Session) {
    let entities = entities();
    feed(session, &Client::hello());
    let frames = drain(session, &entities);
    assert_eq!(
        frames,
        [[&[NOISE, 0, 20, 1][..], b"node1\0aabbcc010203\0"].concat()]
    );

    feed(session, &client.first_message());
    let frames = drain(session, &entities);
    assert_eq!(frames.len(), 1);
    client.finish(&frames[0]);
}

#[test]
fn encrypted_connection_setup() {
    let mut session = Session::encrypted(&IDENTITY, KEY, [9; 32]);
    let mut client = Client::new(&KEY);
    connected(&mut client, &mut session);
    let entities = entities();

    feed(&mut session, &client.frame(message::HELLO_REQUEST, &[]));
    let frames = drain(&mut session, &entities);
    assert_eq!(client.message(&frames[0]).0, message::HELLO_RESPONSE);

    feed(
        &mut session,
        &client.frame(message::DEVICE_INFO_REQUEST, &[]),
    );
    let frames = drain(&mut session, &entities);
    let (_, body) = client.message(&frames[0]);
    let info = message::DeviceInfoResponse::decode(&body).unwrap();
    assert!(info.api_encryption_supported && !info.api_encryption_provisionable);

    feed(
        &mut session,
        &client.frame(message::LIST_ENTITIES_REQUEST, &[]),
    );
    let listing = client.messages(&drain(&mut session, &entities));
    let ids: std::vec::Vec<u16> = listing.iter().map(|(id, _)| *id).collect();
    assert_eq!(
        ids,
        [
            message::LIST_ENTITIES_SENSOR_RESPONSE,
            message::LIST_ENTITIES_SENSOR_RESPONSE,
            message::LIST_ENTITIES_BINARY_SENSOR_RESPONSE,
            message::LIST_ENTITIES_DONE_RESPONSE,
        ]
    );
    let sensor = message::ListEntitiesSensorResponse::decode(&listing[1].1).unwrap();
    assert_eq!((sensor.key, sensor.name), (101, "Second"));
    assert_eq!(
        sensor.entity_category,
        EnumValue::Known(EntityCategory::Diagnostic)
    );

    feed(
        &mut session,
        &client.frame(message::SUBSCRIBE_STATES_REQUEST, &[]),
    );
    let states = client.messages(&drain(&mut session, &entities));
    let ids: std::vec::Vec<u16> = states.iter().map(|(id, _)| *id).collect();
    assert_eq!(
        ids,
        [
            message::SENSOR_STATE_RESPONSE,
            message::SENSOR_STATE_RESPONSE,
            message::BINARY_SENSOR_STATE_RESPONSE
        ]
    );
    let state = message::SensorStateResponse::decode(&states[0].1).unwrap();
    assert_eq!(
        (state.key, state.state, state.missing_state),
        (100, 21.5, false)
    );
    let missing = message::SensorStateResponse::decode(&states[1].1).unwrap();
    assert!(missing.missing_state);
    feed(
        &mut session,
        &client.frame(message::DISCONNECT_REQUEST, &[]),
    );
    let frames = drain(&mut session, &entities);
    assert_eq!(client.message(&frames[0]).0, message::DISCONNECT_RESPONSE);
    assert!(session.is_closed());
}

/// Asks for the capabilities and reports whether they announce a wizard.
fn announces_wizard(client: &mut Client, session: &mut Session) -> bool {
    feed(
        session,
        &client.frame(message::DEVICE_CAPABILITIES_REQUEST, &[]),
    );
    let frames = drain(session, &entities());
    assert_eq!(frames.len(), 1);
    let (id, body) = client.message(&frames[0]);
    assert_eq!(id, message::DEVICE_CAPABILITIES_RESPONSE);
    let capabilities = message::DeviceCapabilitiesResponse::decode(&body).unwrap();
    capabilities.wizard.is_some_and(|wizard| wizard.configured)
}

#[test]
fn capabilities_announce_the_wizard_to_clients_that_proved_the_key() {
    let mut session = Session::encrypted(&IDENTITY, KEY, [9; 32]);
    let mut client = Client::new(&KEY);
    connected(&mut client, &mut session);
    assert!(announces_wizard(&mut client, &mut session));

    let without = Identity {
        wizard: "",
        ..IDENTITY
    };
    let mut session = Session::encrypted(&without, KEY, [9; 32]);
    let mut client = Client::new(&KEY);
    connected(&mut client, &mut session);
    assert!(!announces_wizard(&mut client, &mut session));
}

#[test]
fn unprovisioned_session_has_no_capabilities_and_no_wizard() {
    let entities = entities();
    let mut session = Session::unprovisioned(&IDENTITY, [9; 32]);
    feed(
        &mut session,
        &plain_frame(message::DEVICE_CAPABILITIES_REQUEST, &[]),
    );
    let frames = drain(&mut session, &entities);
    assert_eq!(
        plain_message(&frames[0]),
        (message::DEVICE_CAPABILITIES_RESPONSE, vec![])
    );

    feed(
        &mut session,
        &plain_frame(message::DEVICE_WIZARD_REQUEST, &[]),
    );
    assert!(drain(&mut session, &entities).is_empty());
    assert!(!session.is_closed());
}

#[test]
fn wizard_is_sent_as_a_zstd_frame() {
    let mut session = Session::encrypted(&IDENTITY, KEY, [9; 32]);
    let mut client = Client::new(&KEY);
    connected(&mut client, &mut session);
    feed(
        &mut session,
        &client.frame(message::DEVICE_WIZARD_REQUEST, &[]),
    );
    let frames = drain(&mut session, &entities());
    assert_eq!(frames.len(), 1);
    let (id, body) = client.message(&frames[0]);
    assert_eq!(id, message::DEVICE_WIZARD_RESPONSE);

    // The field `data`: its tag, a one byte length and the frame.
    let frame = &body[2..];
    assert_eq!(body[..2], [0x0a, u8::try_from(frame.len()).unwrap()]);
    assert_eq!(frame[..4], [0x28, 0xb5, 0x2f, 0xfd]);
    assert!(frame.ends_with(WIZARD.as_bytes()));
    assert_eq!(frame.len(), WIZARD.len() + 9);
}

#[test]
fn the_longest_wizard_fits_and_a_longer_one_is_not_offered() {
    let longest = "x".repeat(MAX_WIZARD_LEN);
    let identity = Identity {
        wizard: &longest,
        ..IDENTITY
    };
    let mut session = Session::encrypted(&identity, KEY, [9; 32]);
    let mut client = Client::new(&KEY);
    connected(&mut client, &mut session);
    feed(
        &mut session,
        &client.frame(message::DEVICE_WIZARD_REQUEST, &[]),
    );
    let frames = drain(&mut session, &entities());
    assert_eq!(frames.len(), 1);
    assert!(frames[0].len() <= TX_CAPACITY);
    assert_eq!(
        client.message(&frames[0]).0,
        message::DEVICE_WIZARD_RESPONSE
    );
    assert!(!session.is_closed());

    let too_long = "x".repeat(MAX_WIZARD_LEN + 1);
    let identity = Identity {
        wizard: &too_long,
        ..IDENTITY
    };
    let mut session = Session::encrypted(&identity, KEY, [9; 32]);
    let mut client = Client::new(&KEY);
    connected(&mut client, &mut session);
    assert!(!announces_wizard(&mut client, &mut session));
    feed(
        &mut session,
        &client.frame(message::DEVICE_WIZARD_REQUEST, &[]),
    );
    assert!(drain(&mut session, &entities()).is_empty());
}

fn time_response(epoch: u32) -> std::vec::Vec<u8> {
    // As Home Assistant sends it: the epoch and the zone name.
    [&[0x0d][..], &epoch.to_le_bytes(), &[0x12, 3], b"UTC"].concat()
}

#[test]
fn time_is_requested_after_the_hello_and_handed_out_once() {
    let entities = entities();
    let mut session = Session::encrypted(&IDENTITY, KEY, [9; 32]);
    let mut client = Client::new(&KEY);
    connected(&mut client, &mut session);

    session.request_time();
    assert!(drain(&mut session, &entities).is_empty());

    feed(&mut session, &client.frame(message::HELLO_REQUEST, &[]));
    let messages = client.messages(&drain(&mut session, &entities));
    let ids: std::vec::Vec<u16> = messages.iter().map(|(id, _)| *id).collect();
    assert_eq!(ids, [message::HELLO_RESPONSE, message::GET_TIME_REQUEST]);
    assert!(messages[1].1.is_empty());
    assert!(drain(&mut session, &entities).is_empty());

    assert_eq!(session.take_time(), None);
    feed(
        &mut session,
        &client.frame(message::GET_TIME_RESPONSE, &time_response(1_700_000_000)),
    );
    assert!(drain(&mut session, &entities).is_empty());
    assert_eq!(session.take_time(), Some(1_700_000_000));
    assert_eq!(session.take_time(), None);
}

#[test]
fn unusable_time_responses_are_ignored() {
    let entities = entities();
    let mut session = Session::encrypted(&IDENTITY, KEY, [9; 32]);
    let mut client = Client::new(&KEY);
    connected(&mut client, &mut session);
    for body in [time_response(0), vec![0x0d, 1], vec![]] {
        feed(
            &mut session,
            &client.frame(message::GET_TIME_RESPONSE, &body),
        );
        assert!(drain(&mut session, &entities).is_empty());
        assert_eq!(session.take_time(), None);
    }
    assert!(!session.is_closed());
}

#[test]
fn unprovisioned_session_neither_asks_for_nor_accepts_the_time() {
    let entities = entities();
    let mut session = Session::unprovisioned(&IDENTITY, [9; 32]);
    session.request_time();
    feed(&mut session, &plain_frame(message::HELLO_REQUEST, &[]));
    assert_eq!(
        plain_ids(&drain(&mut session, &entities)),
        [message::HELLO_RESPONSE]
    );

    feed(
        &mut session,
        &plain_frame(message::GET_TIME_RESPONSE, &time_response(1_700_000_000)),
    );
    assert!(drain(&mut session, &entities).is_empty());
    assert_eq!(session.take_time(), None);
}

#[test]
fn a_ping_is_sent_after_the_hello_and_its_answer_is_accepted() {
    let entities = entities();
    let mut session = Session::encrypted(&IDENTITY, KEY, [9; 32]);
    let mut client = Client::new(&KEY);
    connected(&mut client, &mut session);

    session.request_ping();
    assert!(drain(&mut session, &entities).is_empty());

    feed(&mut session, &client.frame(message::HELLO_REQUEST, &[]));
    let messages = client.messages(&drain(&mut session, &entities));
    let ids: std::vec::Vec<u16> = messages.iter().map(|(id, _)| *id).collect();
    assert_eq!(ids, [message::HELLO_RESPONSE, message::PING_REQUEST]);

    feed(&mut session, &client.frame(message::PING_RESPONSE, &[]));
    assert!(drain(&mut session, &entities).is_empty());
    assert!(!session.is_closed());
}

fn command_body(key: u32, state: &str) -> std::vec::Vec<u8> {
    [
        &[0x0d][..],
        &key.to_le_bytes(),
        &[0x12, state.len() as u8],
        state.as_bytes(),
    ]
    .concat()
}

fn settings() -> Fake {
    Fake::new(&[
        Value::Sensor(Some(21.5)),
        Value::TextSensor(Some(Text::try_from("2026-01-02T03:04:05+00:00").unwrap())),
        Value::Select(Some(Text::try_from("None").unwrap())),
        Value::Text(Some(Text::try_from("Demo device").unwrap())),
        Value::TextSensor(None),
    ])
}

#[test]
fn text_sensors_selects_and_texts_are_listed_and_stated() {
    let entities = settings();
    let mut session = Session::encrypted(&IDENTITY, KEY, [9; 32]);
    let mut client = Client::new(&KEY);
    connected(&mut client, &mut session);

    feed(
        &mut session,
        &client.frame(message::LIST_ENTITIES_REQUEST, &[]),
    );
    let listing = client.messages(&drain(&mut session, &entities));
    let ids: std::vec::Vec<u16> = listing.iter().map(|(id, _)| *id).collect();
    assert_eq!(
        ids,
        [
            message::LIST_ENTITIES_SENSOR_RESPONSE,
            message::LIST_ENTITIES_TEXT_SENSOR_RESPONSE,
            message::LIST_ENTITIES_SELECT_RESPONSE,
            message::LIST_ENTITIES_TEXT_RESPONSE,
            message::LIST_ENTITIES_TEXT_SENSOR_RESPONSE,
            message::LIST_ENTITIES_DONE_RESPONSE,
        ]
    );
    let seen = message::ListEntitiesTextSensorResponse::decode(&listing[1].1).unwrap();
    assert_eq!((seen.key, seen.device_class), (101, "timestamp"));
    assert_eq!(
        seen.entity_category,
        EnumValue::Known(EntityCategory::Diagnostic)
    );
    let select = message::ListEntitiesSelectResponse::decode(&listing[2].1).unwrap();
    let options: std::vec::Vec<&str> = select.options.iter().map(Result::unwrap).collect();
    assert_eq!(options, ["None", "Option 1"]);
    assert_eq!(
        select.entity_category,
        EnumValue::Known(EntityCategory::Config)
    );
    let text = message::ListEntitiesTextResponse::decode(&listing[3].1).unwrap();
    assert_eq!((text.key, text.max_length), (103, 22));

    feed(
        &mut session,
        &client.frame(message::SUBSCRIBE_STATES_REQUEST, &[]),
    );
    let states = client.messages(&drain(&mut session, &entities));
    let ids: std::vec::Vec<u16> = states.iter().map(|(id, _)| *id).collect();
    assert_eq!(
        ids,
        [
            message::SENSOR_STATE_RESPONSE,
            message::TEXT_SENSOR_STATE_RESPONSE,
            message::SELECT_STATE_RESPONSE,
            message::TEXT_STATE_RESPONSE,
            message::TEXT_SENSOR_STATE_RESPONSE,
        ]
    );
    let seen = message::TextStateResponse::decode(&states[1].1).unwrap();
    assert_eq!(
        (seen.key, seen.state, seen.missing_state),
        (101, "2026-01-02T03:04:05+00:00", false)
    );
    let missing = message::TextStateResponse::decode(&states[4].1).unwrap();
    assert!(missing.missing_state);
}

#[test]
fn commands_are_handed_out_and_hold_back_later_requests() {
    let entities = settings();
    let mut session = Session::encrypted(&IDENTITY, KEY, [9; 32]);
    let mut client = Client::new(&KEY);
    connected(&mut client, &mut session);

    feed(
        &mut session,
        &[
            client.frame(
                message::SELECT_COMMAND_REQUEST,
                &command_body(102, "Option 1"),
            ),
            client.frame(message::TEXT_COMMAND_REQUEST, &command_body(103, "Garden")),
            client.frame(message::PING_REQUEST, &[]),
        ]
        .concat(),
    );
    assert!(drain(&mut session, &entities).is_empty());
    assert_eq!(
        session.take_command(),
        Some(Command::Select {
            key: 102,
            option: Text::try_from("Option 1").unwrap()
        })
    );
    assert_eq!(session.take_command(), None);
    assert!(drain(&mut session, &entities).is_empty());
    assert_eq!(
        session.take_command(),
        Some(Command::Text {
            key: 103,
            text: Text::try_from("Garden").unwrap()
        })
    );
    let frames = drain(&mut session, &entities);
    assert_eq!(client.message(&frames[0]).0, message::PING_RESPONSE);
    assert_eq!(session.take_command(), None);
}

#[test]
fn commands_that_cannot_be_read_or_come_from_unproven_clients_are_ignored() {
    let entities = settings();
    let mut session = Session::encrypted(&IDENTITY, KEY, [9; 32]);
    let mut client = Client::new(&KEY);
    connected(&mut client, &mut session);
    let too_long = "x".repeat(49);
    feed(
        &mut session,
        &[
            client.frame(message::TEXT_COMMAND_REQUEST, &command_body(103, &too_long)),
            client.frame(message::SELECT_COMMAND_REQUEST, &[0x12]),
            client.frame(message::PING_REQUEST, &[]),
        ]
        .concat(),
    );
    let frames = drain(&mut session, &entities);
    assert_eq!(frames.len(), 1);
    assert_eq!(session.take_command(), None);
    assert!(!session.is_closed());

    let mut session = Session::unprovisioned(&IDENTITY, [9; 32]);
    feed(
        &mut session,
        &plain_frame(message::TEXT_COMMAND_REQUEST, &command_body(103, "Garden")),
    );
    assert!(drain(&mut session, &entities).is_empty());
    assert_eq!(session.take_command(), None);
}

/// A button followed by a sensor: the button has no state to report.
struct WithButton;

impl Entities for WithButton {
    fn count(&self) -> usize {
        2
    }

    fn entity(&self, index: usize) -> Option<Entity> {
        let mut entity = Fake::new(&[Value::Sensor(None)]).entity(0)?;
        if index == 0 {
            entity.key = 7;
            entity.kind = Kind::Button {
                device_class: "restart",
            };
        }
        Some(entity)
    }

    fn reading(&self, index: usize) -> Option<Value> {
        (index == 1).then_some(Value::Sensor(Some(1.0)))
    }
}

#[test]
fn buttons_are_listed_and_pressed_but_have_no_state() {
    let mut session = Session::encrypted(&IDENTITY, KEY, [9; 32]);
    let mut client = Client::new(&KEY);
    connected(&mut client, &mut session);

    feed(
        &mut session,
        &client.frame(message::LIST_ENTITIES_REQUEST, &[]),
    );
    let listing = client.messages(&drain(&mut session, &WithButton));
    assert_eq!(listing[0].0, message::LIST_ENTITIES_BUTTON_RESPONSE);
    let button = message::ListEntitiesButtonResponse::decode(&listing[0].1).unwrap();
    assert_eq!((button.key, button.device_class), (7, "restart"));

    feed(
        &mut session,
        &client.frame(message::SUBSCRIBE_STATES_REQUEST, &[]),
    );
    let states = client.messages(&drain(&mut session, &WithButton));
    let ids: std::vec::Vec<u16> = states.iter().map(|(id, _)| *id).collect();
    assert_eq!(ids, [message::SENSOR_STATE_RESPONSE]);

    let press = [&[0x0d][..], &7u32.to_le_bytes()].concat();
    feed(
        &mut session,
        &client.frame(message::BUTTON_COMMAND_REQUEST, &press),
    );
    assert!(drain(&mut session, &WithButton).is_empty());
    assert_eq!(session.take_command(), Some(Command::Button { key: 7 }));
}

/// One entity of every further kind, with the keys 100 to 107; the last is an event.
fn devices() -> Fake {
    let mut devices = Fake::new(&[
        Value::Switch(Some(true)),
        Value::Number(None),
        Value::Light {
            on: true,
            brightness: Some(0.5),
        },
        Value::Cover {
            position: 0.25,
            operation: CoverOperation::Opening,
        },
        Value::Fan { on: true, speed: 2 },
        Value::Lock(LockState::Locked),
        Value::Climate {
            mode: ClimateMode::Heat,
            target: 21.0,
            current: None,
            action: Some(ClimateAction::Heating),
        },
    ]);
    let mut event = devices.entities[0].clone();
    event.0.key = 107;
    event.0.kind = Kind::Event {
        device_class: "doorbell",
    };
    devices.entities.push(event);
    devices
}

#[test]
fn devices_are_listed_and_stated() {
    let entities = devices();
    let mut session = Session::encrypted(&IDENTITY, KEY, [9; 32]);
    let mut client = Client::new(&KEY);
    connected(&mut client, &mut session);

    feed(
        &mut session,
        &client.frame(message::LIST_ENTITIES_REQUEST, &[]),
    );
    let listing = client.messages(&drain(&mut session, &entities));
    let ids: std::vec::Vec<u16> = listing.iter().map(|(id, _)| *id).collect();
    assert_eq!(
        ids,
        [
            message::LIST_ENTITIES_SWITCH_RESPONSE,
            message::LIST_ENTITIES_NUMBER_RESPONSE,
            message::LIST_ENTITIES_LIGHT_RESPONSE,
            message::LIST_ENTITIES_COVER_RESPONSE,
            message::LIST_ENTITIES_FAN_RESPONSE,
            message::LIST_ENTITIES_LOCK_RESPONSE,
            message::LIST_ENTITIES_CLIMATE_RESPONSE,
            message::LIST_ENTITIES_EVENT_RESPONSE,
            message::LIST_ENTITIES_DONE_RESPONSE,
        ]
    );
    let number = message::ListEntitiesNumberResponse::decode(&listing[1].1).unwrap();
    assert_eq!(
        (number.min_value, number.max_value, number.step),
        (-10.0, 30.0, 0.5)
    );
    let light = message::ListEntitiesLightResponse::decode(&listing[2].1).unwrap();
    let modes: std::vec::Vec<_> = light
        .supported_color_modes
        .iter()
        .map(Result::unwrap)
        .collect();
    assert_eq!(modes, [EnumValue::Known(ColorMode::Brightness)]);
    let climate = message::ListEntitiesClimateResponse::decode(&listing[6].1).unwrap();
    let modes: std::vec::Vec<_> = climate.supported_modes.iter().map(Result::unwrap).collect();
    assert_eq!(
        modes,
        [
            EnumValue::Known(ClimateMode::Off),
            EnumValue::Known(ClimateMode::Heat)
        ]
    );
    assert_eq!(
        climate.feature_flags,
        CLIMATE_CURRENT_TEMPERATURE | CLIMATE_ACTION
    );
    let event = message::ListEntitiesEventResponse::decode(&listing[7].1).unwrap();
    let types: std::vec::Vec<&str> = event.event_types.iter().map(Result::unwrap).collect();
    assert_eq!((event.key, event.device_class), (107, "doorbell"));
    assert_eq!(types, ["single", "double"]);

    feed(
        &mut session,
        &client.frame(message::SUBSCRIBE_STATES_REQUEST, &[]),
    );
    let states = client.messages(&drain(&mut session, &entities));
    let ids: std::vec::Vec<u16> = states.iter().map(|(id, _)| *id).collect();
    assert_eq!(
        ids,
        [
            message::SWITCH_STATE_RESPONSE,
            message::NUMBER_STATE_RESPONSE,
            message::LIGHT_STATE_RESPONSE,
            message::COVER_STATE_RESPONSE,
            message::FAN_STATE_RESPONSE,
            message::LOCK_STATE_RESPONSE,
            message::CLIMATE_STATE_RESPONSE,
        ]
    );
    let number = message::SensorStateResponse::decode(&states[1].1).unwrap();
    assert!(number.missing_state);
    let light = message::LightStateResponse::decode(&states[2].1).unwrap();
    assert_eq!((light.state, light.brightness), (true, 0.5));
    assert_eq!(light.color_mode, EnumValue::Known(ColorMode::Brightness));
    let climate = message::ClimateStateResponse::decode(&states[6].1).unwrap();
    assert!(climate.current_temperature.is_nan());
    assert_eq!(climate.target_temperature, 21.0);
}

#[test]
fn commands_for_devices_are_decoded() {
    let mut session = Session::encrypted(&IDENTITY, KEY, [9; 32]);
    let mut client = Client::new(&KEY);
    connected(&mut client, &mut session);

    // The bodies as `aioesphomeapi` encodes them.
    let cases: &[(u16, &[u8], Command)] = &[
        (
            message::SWITCH_COMMAND_REQUEST,
            &[0x0d, 1, 0, 0, 0, 0x10, 1],
            Command::Switch { key: 1, on: true },
        ),
        (
            message::NUMBER_COMMAND_REQUEST,
            &[0x0d, 2, 0, 0, 0, 0x15, 0, 0, 0xac, 0x41],
            Command::Number {
                key: 2,
                value: 21.5,
            },
        ),
        (
            message::LIGHT_COMMAND_REQUEST,
            &[
                0x0d, 3, 0, 0, 0, 0x10, 1, 0x18, 1, 0x20, 1, 0x2d, 0, 0, 0, 0x3f,
            ],
            Command::Light {
                key: 3,
                on: Some(true),
                brightness: Some(0.5),
            },
        ),
        (
            message::LIGHT_COMMAND_REQUEST,
            &[0x0d, 3, 0, 0, 0, 0x10, 1],
            Command::Light {
                key: 3,
                on: Some(false),
                brightness: None,
            },
        ),
        (
            message::COVER_COMMAND_REQUEST,
            &[0x0d, 4, 0, 0, 0, 0x20, 1, 0x2d, 0, 0, 0x80, 0x3e],
            Command::CoverPosition {
                key: 4,
                position: 0.25,
            },
        ),
        (
            message::COVER_COMMAND_REQUEST,
            &[0x0d, 4, 0, 0, 0, 0x40, 1],
            Command::CoverStop { key: 4 },
        ),
        (
            message::FAN_COMMAND_REQUEST,
            &[0x0d, 5, 0, 0, 0, 0x10, 1, 0x18, 1, 0x50, 1, 0x58, 2],
            Command::Fan {
                key: 5,
                on: Some(true),
                speed: Some(2),
            },
        ),
        (
            message::LOCK_COMMAND_REQUEST,
            &[0x0d, 6, 0, 0, 0, 0x10, 2],
            Command::Lock {
                key: 6,
                action: LockAction::Open,
            },
        ),
        (
            message::LOCK_COMMAND_REQUEST,
            &[0x0d, 6, 0, 0, 0],
            Command::Lock {
                key: 6,
                action: LockAction::Unlock,
            },
        ),
        (
            message::CLIMATE_COMMAND_REQUEST,
            &[
                0x0d, 7, 0, 0, 0, 0x10, 1, 0x18, 3, 0x20, 1, 0x2d, 0, 0, 0xac, 0x41,
            ],
            Command::Climate {
                key: 7,
                mode: Some(ClimateMode::Heat),
                target: Some(21.5),
            },
        ),
    ];
    for (id, body, command) in cases {
        feed(&mut session, &client.frame(*id, body));
        assert!(drain(&mut session, &entities()).is_empty());
        assert_eq!(session.take_command().as_ref(), Some(command));
    }
}

#[test]
fn events_go_to_subscribers() {
    let mut session = Session::encrypted(&IDENTITY, KEY, [9; 32]);
    let mut client = Client::new(&KEY);
    connected(&mut client, &mut session);
    assert!(session.event_frame(0, 107, "single").is_none());

    feed(
        &mut session,
        &client.frame(message::SUBSCRIBE_STATES_REQUEST, &[]),
    );
    client.messages(&drain(&mut session, &entities()));
    let frame = session.event_frame(0, 107, "single").unwrap().to_vec();
    let (id, body) = client.message(&frame);
    assert_eq!(id, message::EVENT_RESPONSE);
    let event = message::EventResponse::decode(&body).unwrap();
    assert_eq!((event.key, event.event_type), (107, "single"));
}

/// Of `entities()`, the first on one sub-device, the last on another, and one on the device.
fn with_sub_devices() -> Fake {
    let mut fake = entities();
    fake.sub_devices = vec![(0xa1b2_c3d4, "Garden"), (7, "Shed")];
    fake.entities[0].0.device_id = 0xa1b2_c3d4;
    fake.entities[2].0.device_id = 7;
    fake
}

#[test]
fn sub_devices_are_announced_and_named_by_their_entities() {
    let entities = with_sub_devices();
    // The repeated field `devices` of the device info, with a `DeviceInfo` each.
    let devices: &[u8] = &[
        0xa2, 0x01, 14, 0x08, 0xd4, 0x87, 0xcb, 0x8d, 0x0a, 0x12, 6, b'G', b'a', b'r', b'd', b'e',
        b'n', 0xa2, 0x01, 8, 0x08, 7, 0x12, 4, b'S', b'h', b'e', b'd',
    ];
    let mut session = Session::encrypted(&IDENTITY, KEY, [9; 32]);
    let mut client = Client::new(&KEY);
    connected(&mut client, &mut session);

    feed(
        &mut session,
        &client.frame(message::DEVICE_INFO_REQUEST, &[]),
    );
    let info = client.messages(&drain(&mut session, &entities));
    assert!(info[0].1.ends_with(devices), "{:02x?}", info[0].1);
    message::DeviceInfoResponse::decode(&info[0].1).unwrap();

    feed(
        &mut session,
        &client.frame(message::LIST_ENTITIES_REQUEST, &[]),
    );
    let listing = client.messages(&drain(&mut session, &entities));
    let listed: std::vec::Vec<u32> = listing[..2]
        .iter()
        .map(|(_, body)| {
            message::ListEntitiesSensorResponse::decode(body)
                .unwrap()
                .device_id
        })
        .collect();
    assert_eq!(listed, [0xa1b2_c3d4, 0]);
    let binary = message::ListEntitiesBinarySensorResponse::decode(&listing[2].1).unwrap();
    assert_eq!(binary.device_id, 7);

    feed(
        &mut session,
        &client.frame(message::SUBSCRIBE_STATES_REQUEST, &[]),
    );
    let states = client.messages(&drain(&mut session, &entities));
    let sensor = message::SensorStateResponse::decode(&states[0].1).unwrap();
    assert_eq!(sensor.device_id, 0xa1b2_c3d4);
    let binary = message::BinarySensorStateResponse::decode(&states[2].1).unwrap();
    assert_eq!(binary.device_id, 7);

    let frame = session.event_frame(7, 102, "single").unwrap().to_vec();
    let (_, body) = client.message(&frame);
    assert_eq!(message::EventResponse::decode(&body).unwrap().device_id, 7);

    // Sub-devices are not told to a client that did not prove the key.
    let mut session = Session::unprovisioned(&IDENTITY, [9; 32]);
    feed(
        &mut session,
        &plain_frame(message::DEVICE_INFO_REQUEST, &[]),
    );
    let (_, body) = plain_message(&drain(&mut session, &entities)[0]);
    assert!(!body.windows(6).any(|bytes| bytes == b"Garden"));
}

/// A select with this many options of 24 bytes and one long one.
struct ManyOptions(usize);

impl Entities for ManyOptions {
    fn count(&self) -> usize {
        1
    }

    fn entity(&self, _index: usize) -> Option<Entity> {
        Fake::new(&[Value::Select(None)]).entity(0)
    }

    fn reading(&self, _index: usize) -> Option<Value> {
        None
    }

    fn options(&self, _index: usize, option: &mut dyn FnMut(&str)) {
        option(&"x".repeat(200));
        for index in 0..self.0 {
            option(&std::format!("{index:024}"));
        }
    }
}

#[test]
fn options_are_limited_only_by_the_frame() {
    let mut session = Session::encrypted(&IDENTITY, KEY, [9; 32]);
    let mut client = Client::new(&KEY);
    connected(&mut client, &mut session);
    feed(
        &mut session,
        &client.frame(message::LIST_ENTITIES_REQUEST, &[]),
    );
    let listing = client.messages(&drain(&mut session, &ManyOptions(25)));
    let select = message::ListEntitiesSelectResponse::decode(&listing[0].1).unwrap();
    let options: std::vec::Vec<&str> = select.options.iter().map(Result::unwrap).collect();
    assert_eq!(options.len(), 26);
    assert_eq!(options[0].len(), 200);
    assert_eq!(options[25], std::format!("{:024}", 24));

    feed(
        &mut session,
        &client.frame(message::LIST_ENTITIES_REQUEST, &[]),
    );
    assert!(drain(&mut session, &ManyOptions(100)).is_empty());
    assert!(session.is_closed());
}

#[test]
fn log_lines_go_to_subscribers_up_to_their_level() {
    let entities = entities();
    let mut session = Session::encrypted(&IDENTITY, KEY, [9; 32]);
    let mut client = Client::new(&KEY);
    connected(&mut client, &mut session);
    assert_eq!(session.log_level(), LogLevel::None);
    assert!(session.log_frame(LogLevel::Error, b"early").is_none());

    feed(
        &mut session,
        &client.frame(message::SUBSCRIBE_LOGS_REQUEST, &[0x08, 3]),
    );
    assert!(drain(&mut session, &entities).is_empty());
    assert_eq!(session.log_level(), LogLevel::Info);
    assert!(session.log_frame(LogLevel::Debug, b"too verbose").is_none());
    assert!(session.log_frame(LogLevel::None, b"no level").is_none());

    let frame = session.log_frame(LogLevel::Warn, b"hi").unwrap().to_vec();
    assert_eq!(
        client.message(&frame),
        (
            message::SUBSCRIBE_LOGS_RESPONSE,
            vec![0x08, 2, 0x1a, 2, b'h', b'i']
        )
    );

    let long = [b'x'; MAX_LOG_LEN + 50];
    let frame = session.log_frame(LogLevel::Info, &long).unwrap().to_vec();
    let (_, body) = client.message(&frame);
    let line = message::SubscribeLogsResponse::decode(&body).unwrap();
    assert_eq!(line.message.len(), MAX_LOG_LEN);

    // A client may unsubscribe.
    feed(
        &mut session,
        &client.frame(message::SUBSCRIBE_LOGS_REQUEST, &[]),
    );
    drain(&mut session, &entities);
    assert!(session.log_frame(LogLevel::Error, b"late").is_none());
}

#[test]
fn unprovisioned_sessions_send_no_logs() {
    let mut session = Session::unprovisioned(&IDENTITY, [9; 32]);
    feed(
        &mut session,
        &plain_frame(message::SUBSCRIBE_LOGS_REQUEST, &[0x08, 7]),
    );
    assert!(drain(&mut session, &entities()).is_empty());
    assert_eq!(session.log_level(), LogLevel::None);
    assert!(session.log_frame(LogLevel::Error, b"secret").is_none());
}

#[test]
fn a_changed_layout_disconnects_the_client_so_that_it_lists_again() {
    let mut entities = settings();
    let mut session = Session::encrypted(&IDENTITY, KEY, [9; 32]);
    let mut client = Client::new(&KEY);
    connected(&mut client, &mut session);
    feed(
        &mut session,
        &client.frame(message::LIST_ENTITIES_REQUEST, &[]),
    );
    client.messages(&drain(&mut session, &entities));
    feed(
        &mut session,
        &client.frame(message::SUBSCRIBE_STATES_REQUEST, &[]),
    );
    client.messages(&drain(&mut session, &entities));

    session.request_states();
    assert_eq!(client.messages(&drain(&mut session, &entities)).len(), 5);

    entities.layout = 1;
    session.request_states();
    let messages = client.messages(&drain(&mut session, &entities));
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].0, message::DISCONNECT_REQUEST);
    assert!(session.is_closed());
}

#[test]
fn encrypted_session_accepts_the_handshake_in_one_write() {
    let mut session = Session::encrypted(&IDENTITY, KEY, [9; 32]);
    let mut client = Client::new(&KEY);
    let first = client.first_message();
    feed(&mut session, &[Client::hello(), first].concat());
    let frames = drain(&mut session, &entities());
    assert_eq!(frames.len(), 2);
    client.finish(&frames[1]);
    feed(&mut session, &client.frame(message::PING_REQUEST, &[]));
    let frames = drain(&mut session, &entities());
    assert_eq!(client.message(&frames[0]).0, message::PING_RESPONSE);
}

#[test]
fn encrypted_session_can_replace_its_key() {
    let mut session = Session::encrypted(&IDENTITY, KEY, [9; 32]);
    let mut client = Client::new(&KEY);
    connected(&mut client, &mut session);
    let request = key_request(&[3; 32]);
    feed(
        &mut session,
        &client.frame(message::NOISE_ENCRYPTION_SET_KEY_REQUEST, &request),
    );
    let entities = entities();
    assert!(drain(&mut session, &entities).is_empty());
    assert_eq!(session.take_key_update(), Some([3; 32]));
    session.key_stored(false);
    let frames = drain(&mut session, &entities);
    assert_eq!(
        client.message(&frames[0]),
        (message::NOISE_ENCRYPTION_SET_KEY_RESPONSE, vec![])
    );
}

#[test]
fn encrypted_session_refuses_plaintext_clients() {
    let mut session = Session::encrypted(&IDENTITY, KEY, [9; 32]);
    feed(&mut session, &plain_frame(message::HELLO_REQUEST, &[]));
    let frames = drain(&mut session, &entities());
    assert_eq!(
        frames,
        [[&[NOISE, 0, 19, 1][..], b"Bad indicator byte"].concat()]
    );
    assert!(session.is_closed());
}

#[test]
fn wrong_key_is_reported_as_a_mac_failure() {
    let mut session = Session::encrypted(&IDENTITY, KEY, [9; 32]);
    let mut client = Client::new(&[1; 32]);
    let entities = entities();
    feed(&mut session, &Client::hello());
    drain(&mut session, &entities);
    feed(&mut session, &client.first_message());
    let frames = drain(&mut session, &entities);
    assert_eq!(
        frames,
        [[&[NOISE, 0, 22, 1][..], b"Handshake MAC failure"].concat()]
    );
    assert!(session.is_closed());
}

#[test]
fn tampered_encrypted_frames_close_the_session() {
    let mut session = Session::encrypted(&IDENTITY, KEY, [9; 32]);
    let mut client = Client::new(&KEY);
    connected(&mut client, &mut session);
    let mut frame = client.frame(message::PING_REQUEST, &[]);
    *frame.last_mut().unwrap() ^= 1;
    feed(&mut session, &frame);
    assert!(drain(&mut session, &entities()).is_empty());
    assert!(session.is_closed());
}
