//! The sans-IO server session.
//!
//! The caller owns the socket and the clock. It copies received bytes into
//! [`Session::receive_buffer`], reports them with [`Session::received`], and
//! writes every frame [`Session::poll_transmit`] hands out until it returns
//! `None`. Requests are only read once the answers to the previous one have
//! been handed out, so the session needs room for a single frame in each
//! direction and never queues responses.

use core::fmt::Write as _;

use femtopb::{EnumValue, Message};
use heapless::{String, Vec};
use zeroize::Zeroize;

use crate::entity::{Entities, Kind, Value};
use crate::frame::{self, NOISE, NOISE_HEADER_LEN, PLAINTEXT, PLAINTEXT_HEADER_MAX_LEN, Parsed};
use crate::message::{self, DisconnectReason, EntityCategory};
use crate::noise::{self, HANDSHAKE_LEN, KEY_LEN, TAG_LEN, Transport};

/// The largest frame a client may send; ESPHome clients only send small requests.
const RX_CAPACITY: usize = 256;
/// The largest frame the device sends: a device info response is the biggest message.
const TX_CAPACITY: usize = 384;
/// Longest client hello accepted. ESPHome ignores its contents but mixes it into the handshake.
const CLIENT_HELLO_CAPACITY: usize = 32;
const API_VERSION_MAJOR: u32 = 1;
const API_VERSION_MINOR: u32 = 10;
const NOISE_PROLOGUE: &[u8] = b"NoiseAPIInit";
const HANDSHAKE_OK: u8 = 0;
const HANDSHAKE_ERROR: u8 = 1;

/// Who the device says it is.
pub struct Identity<'a> {
    /// Node name, which clients use to derive host names and entity ids.
    pub name: &'a str,
    /// Name shown to people, prefixed to the entity names.
    pub friendly_name: &'a str,
    pub mac: [u8; 6],
    pub manufacturer: &'a str,
    pub model: &'a str,
    pub version: &'a str,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// Unprovisioned only: the first byte tells whether the client encrypts.
    Undecided,
    /// Noise only: waiting for the client's hello frame.
    ClientHello,
    /// Noise only: waiting for the first handshake message.
    Handshake,
    Open,
    Closed,
}

/// The frames to hand out next. A request produces one job, which may span many frames.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Job {
    Idle,
    Reject(&'static str),
    ServerHello,
    HandshakeReply,
    Hello,
    DeviceInfo,
    Pong,
    List { next: usize, end: usize },
    States { next: usize, end: usize },
    KeyResponse(bool),
    DisconnectRequest(DisconnectReason),
    DisconnectResponse,
}

enum KeyUpdate {
    Idle,
    Requested([u8; KEY_LEN]),
    /// Handed to the caller; the response waits for [`Session::key_stored`].
    Storing,
}

enum Incoming {
    Message(u16),
    /// `None` if the key in the request has the wrong length or is all zeros.
    SetKey(Option<[u8; KEY_LEN]>),
}

pub struct Session<'a> {
    identity: &'a Identity<'a>,
    /// `None` until an unprovisioned session sees a Noise client, then all zeros.
    psk: Option<[u8; KEY_LEN]>,
    provisionable: bool,
    provisioning_closed: bool,
    /// The client's hello was answered.
    greeted: bool,
    ephemeral: [u8; KEY_LEN],
    stage: Stage,
    job: Job,
    key: KeyUpdate,
    transport: Option<Transport>,
    client_hello: Vec<u8, CLIENT_HELLO_CAPACITY>,
    handshake_reply: [u8; 1 + HANDSHAKE_LEN],
    /// Entities announced to the client, if it asked for them.
    listed: Option<usize>,
    subscribed: bool,
    refresh: bool,
    rx: [u8; RX_CAPACITY],
    rx_len: usize,
    tx: [u8; TX_CAPACITY],
}

impl<'a> Session<'a> {
    /// A session for a device that has no key yet.
    ///
    /// It speaks plaintext, or Noise with the well-known all-zeros key, and only to get a key
    /// provisioned: it answers the hello and the device info, lists no entities and sends no
    /// states, as a client that proved no key learns nothing about the measurements. Over Noise
    /// a client may also set the key, which stops passive sniffing but not an active attacker;
    /// over plaintext the key is refused. [`Self::close_provisioning`] ends all of this.
    ///
    /// `ephemeral` must be fresh random bytes; it is the handshake's private key.
    pub fn unprovisioned(identity: &'a Identity<'a>, ephemeral: [u8; KEY_LEN]) -> Self {
        Self::new(identity, None, ephemeral)
    }

    /// A session that requires Noise encryption with the pre-shared `key`.
    ///
    /// `ephemeral` must be fresh random bytes; it is the handshake's private key.
    pub fn encrypted(
        identity: &'a Identity<'a>,
        key: [u8; KEY_LEN],
        ephemeral: [u8; KEY_LEN],
    ) -> Self {
        Self::new(identity, Some(key), ephemeral)
    }

    fn new(
        identity: &'a Identity<'a>,
        psk: Option<[u8; KEY_LEN]>,
        ephemeral: [u8; KEY_LEN],
    ) -> Self {
        Self {
            identity,
            provisionable: psk.is_none(),
            provisioning_closed: false,
            greeted: false,
            stage: if psk.is_some() {
                Stage::ClientHello
            } else {
                Stage::Undecided
            },
            psk,
            ephemeral,
            job: Job::Idle,
            key: KeyUpdate::Idle,
            transport: None,
            client_hello: Vec::new(),
            handshake_reply: [0; 1 + HANDSHAKE_LEN],
            listed: None,
            subscribed: false,
            refresh: false,
            rx: [0; RX_CAPACITY],
            rx_len: 0,
            tx: [0; TX_CAPACITY],
        }
    }

    /// Free space for the next bytes read from the connection.
    ///
    /// It is never empty while the session is open and [`Self::poll_transmit`] has returned `None`.
    pub fn receive_buffer(&mut self) -> &mut [u8] {
        &mut self.rx[self.rx_len..]
    }

    /// Reports that `len` bytes were written to the start of [`Self::receive_buffer`].
    pub fn received(&mut self, len: usize) {
        self.rx_len = (self.rx_len + len).min(RX_CAPACITY);
    }

    /// The session is done: write the last frame handed out, then close the connection.
    pub fn is_closed(&self) -> bool {
        self.stage == Stage::Closed
    }

    /// Asks for all states to be sent again to a client that subscribed to them.
    ///
    /// If entities appeared since the client listed them, the client is disconnected
    /// instead so that it lists them again after reconnecting.
    pub fn request_states(&mut self) {
        self.refresh = true;
    }

    /// A key a client asked to store. Answer with [`Self::key_stored`].
    pub fn take_key_update(&mut self) -> Option<[u8; KEY_LEN]> {
        match core::mem::replace(&mut self.key, KeyUpdate::Storing) {
            KeyUpdate::Requested(key) => Some(key),
            other => {
                self.key = other;
                None
            }
        }
    }

    /// Reports whether the key from [`Self::take_key_update`] was stored.
    /// It applies to connections made afterwards, and the caller should end every session
    /// that was made before it, as ESPHome does.
    pub fn key_stored(&mut self, success: bool) {
        if matches!(self.key, KeyUpdate::Storing) {
            self.key = KeyUpdate::Idle;
            self.job = Job::KeyResponse(success);
        }
    }

    /// Ends the provisioning of an unprovisioned session; it has no effect on others.
    ///
    /// The client is disconnected with [`DisconnectReason::ProvisioningClosed`] once its hello
    /// is answered, as ESPHome does. Refusing a key that is being stored is up to the caller.
    pub fn close_provisioning(&mut self) {
        self.provisioning_closed |= self.provisionable;
    }

    /// The next frame to write, or `None` when more input or time has to pass.
    pub fn poll_transmit(&mut self, entities: &dyn Entities) -> Option<&[u8]> {
        loop {
            if self.stage == Stage::Closed {
                return None;
            }
            if self.job != Job::Idle {
                if let Some(len) = self.emit(entities) {
                    return Some(&self.tx[..len]);
                }
                continue;
            }
            if !matches!(self.key, KeyUpdate::Idle) {
                return None;
            }
            if self.provisioning_closed && self.greeted {
                self.job = Job::DisconnectRequest(DisconnectReason::ProvisioningClosed);
                continue;
            }
            if self.receive(entities) {
                continue;
            }
            if self.refresh {
                self.refresh = false;
                self.refresh_states(entities);
                continue;
            }
            return None;
        }
    }

    fn refresh_states(&mut self, entities: &dyn Entities) {
        if !self.subscribed {
            return;
        }
        let end = entities.count();
        self.job = match self.listed {
            Some(listed) if listed != end => Job::DisconnectRequest(DisconnectReason::Unspecified),
            _ => Job::States { next: 0, end },
        };
    }

    fn close(&mut self) {
        self.stage = Stage::Closed;
    }

    /// Reads one frame from the receive buffer. Returns `false` if it is not complete yet.
    fn receive(&mut self, entities: &dyn Entities) -> bool {
        let Some(&indicator) = self.rx[..self.rx_len].first() else {
            return false;
        };
        if self.stage == Stage::Undecided {
            match indicator {
                PLAINTEXT => self.stage = Stage::Open,
                NOISE => {
                    self.psk = Some([0; KEY_LEN]);
                    self.stage = Stage::ClientHello;
                }
                _ => {}
            }
        }
        let expected = if self.psk.is_some() { NOISE } else { PLAINTEXT };
        if indicator != expected {
            self.fail("Bad indicator byte");
            return true;
        }
        let (header_len, body_len, msg_type) = match frame::parse(&self.rx[..self.rx_len]) {
            Parsed::Incomplete => return false,
            Parsed::Invalid => {
                self.close();
                return true;
            }
            Parsed::Frame {
                header_len,
                body_len,
                msg_type,
            } => (header_len, body_len, msg_type),
        };
        let total = header_len + body_len;
        if total > RX_CAPACITY {
            self.close();
            return true;
        }
        if self.rx_len < total {
            return false;
        }

        match self.stage {
            Stage::ClientHello => self.read_client_hello(header_len, total),
            Stage::Handshake => self.read_handshake(header_len, total),
            Stage::Open => match self.read_message(header_len, total, msg_type) {
                Some(incoming) => self.dispatch(incoming, entities),
                None => self.close(),
            },
            Stage::Undecided | Stage::Closed => {}
        }
        self.rx.copy_within(total..self.rx_len, 0);
        self.rx_len -= total;
        true
    }

    /// Refuses the client with a reason it can show, as ESPHome does, before the handshake is done.
    fn fail(&mut self, reason: &'static str) {
        if self.transport.is_some() {
            self.close();
        } else {
            self.job = Job::Reject(reason);
        }
    }

    fn read_client_hello(&mut self, header_len: usize, total: usize) {
        self.client_hello.clear();
        if self
            .client_hello
            .extend_from_slice(&self.rx[header_len..total])
            .is_err()
        {
            return self.fail("Bad handshake packet len");
        }
        self.job = Job::ServerHello;
        self.stage = Stage::Handshake;
    }

    fn read_handshake(&mut self, header_len: usize, total: usize) {
        let [status, message @ ..] = &self.rx[header_len..total] else {
            return self.fail("Empty handshake message");
        };
        if *status != HANDSHAKE_OK {
            return self.fail("Bad handshake error byte");
        }
        if message.len() != HANDSHAKE_LEN {
            return self.fail("Bad handshake packet len");
        }
        let Some(psk) = &self.psk else {
            return self.close();
        };
        let hello_len = u16::try_from(self.client_hello.len())
            .unwrap_or_default()
            .to_be_bytes();
        let prologue: [&[u8]; 3] = [NOISE_PROLOGUE, &hello_len, &self.client_hello];
        match noise::respond(psk, &prologue, &self.ephemeral, message) {
            Ok((reply, transport)) => {
                self.handshake_reply[0] = HANDSHAKE_OK;
                self.handshake_reply[1..].copy_from_slice(&reply);
                self.transport = Some(transport);
                self.ephemeral.zeroize();
                self.job = Job::HandshakeReply;
                self.stage = Stage::Open;
            }
            Err(_) => self.fail("Handshake MAC failure"),
        }
    }

    /// Decrypts a frame if needed and extracts the message it carries.
    fn read_message(&mut self, header_len: usize, total: usize, msg_type: u16) -> Option<Incoming> {
        let body = &mut self.rx[header_len..total];
        let (id, data): (u16, &[u8]) = match &mut self.transport {
            None => (msg_type, body),
            Some(transport) => {
                let len = transport.open(body).ok()?;
                let plain = &body[..len];
                let id = u16::from_be_bytes([*plain.first()?, *plain.get(1)?]);
                let data_len = usize::from(u16::from_be_bytes([*plain.get(2)?, *plain.get(3)?]));
                (id, plain.get(4..4 + data_len)?)
            }
        };
        if id != message::NOISE_ENCRYPTION_SET_KEY_REQUEST {
            return Some(Incoming::Message(id));
        }
        let request = message::NoiseEncryptionSetKeyRequest::decode(data).ok()?;
        // ESPHome refuses the all-zero key too: it is the one anybody may use to connect.
        let key = <[u8; KEY_LEN]>::try_from(request.key)
            .ok()
            .filter(|key| key.iter().any(|&byte| byte != 0));
        Some(Incoming::SetKey(key))
    }

    fn dispatch(&mut self, incoming: Incoming, entities: &dyn Entities) {
        match incoming {
            // Only a Noise connection may carry a key, so that it is never sent in clear text.
            Incoming::SetKey(_) if self.transport.is_none() => self.job = Job::KeyResponse(false),
            Incoming::SetKey(Some(key)) => self.key = KeyUpdate::Requested(key),
            Incoming::SetKey(None) => self.job = Job::KeyResponse(false),
            Incoming::Message(message::HELLO_REQUEST) => self.job = Job::Hello,
            Incoming::Message(message::DEVICE_INFO_REQUEST) => self.job = Job::DeviceInfo,
            Incoming::Message(message::PING_REQUEST) => self.job = Job::Pong,
            Incoming::Message(message::LIST_ENTITIES_REQUEST) => {
                // Home Assistant lists the entities before it provisions a key, so an
                // unprovisioned session answers with an empty list.
                let end = if self.provisionable {
                    0
                } else {
                    entities.count()
                };
                self.listed = Some(end);
                self.job = Job::List { next: 0, end };
            }
            Incoming::Message(message::SUBSCRIBE_STATES_REQUEST) if !self.provisionable => {
                self.subscribed = true;
                self.job = Job::States {
                    next: 0,
                    end: entities.count(),
                };
            }
            Incoming::Message(message::DISCONNECT_REQUEST) => self.job = Job::DisconnectResponse,
            Incoming::Message(message::DISCONNECT_RESPONSE) => self.close(),
            // Messages for features this device does not have are ignored, as ESPHome does.
            Incoming::Message(_) => {}
        }
    }

    /// Builds the next frame of the current job into the transmit buffer.
    ///
    /// Returns `None` if the job produced no frame; the job has advanced or the session closed.
    fn emit(&mut self, entities: &dyn Entities) -> Option<usize> {
        let job = core::mem::replace(&mut self.job, Job::Idle);
        match job {
            Job::Idle => None,
            Job::Reject(reason) => {
                self.close();
                self.write_reject(reason)
            }
            Job::ServerHello => self.write_server_hello(),
            Job::HandshakeReply => {
                let reply = self.handshake_reply;
                self.write_noise_frame(&reply)
            }
            Job::Hello => {
                self.greeted = true;
                self.send(
                    message::HELLO_RESPONSE,
                    &message::HelloResponse {
                        api_version_major: API_VERSION_MAJOR,
                        api_version_minor: API_VERSION_MINOR,
                        server_info: self.identity.version,
                        name: self.identity.name,
                        ..Default::default()
                    },
                )
            }
            Job::DeviceInfo => self.write_device_info(),
            Job::Pong => self.send_empty(message::PING_RESPONSE),
            Job::List { next, end } => self.write_listing(entities, next, end),
            Job::States { next, end } => self.write_state(entities, next, end),
            Job::KeyResponse(success) => self.send(
                message::NOISE_ENCRYPTION_SET_KEY_RESPONSE,
                &message::NoiseEncryptionSetKeyResponse {
                    success,
                    ..Default::default()
                },
            ),
            Job::DisconnectRequest(reason) => {
                self.close();
                self.send(
                    message::DISCONNECT_REQUEST,
                    &message::DisconnectRequest {
                        reason: EnumValue::Known(reason),
                        ..Default::default()
                    },
                )
            }
            Job::DisconnectResponse => {
                self.close();
                self.send_empty(message::DISCONNECT_RESPONSE)
            }
        }
    }

    fn write_device_info(&mut self) -> Option<usize> {
        let mut mac = String::<17>::new();
        let [a, b, c, d, e, f] = self.identity.mac;
        write!(mac, "{a:02X}:{b:02X}:{c:02X}:{d:02X}:{e:02X}:{f:02X}").ok()?;
        self.send(
            message::DEVICE_INFO_RESPONSE,
            &message::DeviceInfoResponse {
                name: self.identity.name,
                mac_address: &mac,
                esphome_version: self.identity.version,
                model: self.identity.model,
                manufacturer: self.identity.manufacturer,
                friendly_name: self.identity.friendly_name,
                api_encryption_supported: true,
                api_encryption_provisionable: self.provisionable,
                ..Default::default()
            },
        )
    }

    fn write_listing(&mut self, entities: &dyn Entities, next: usize, end: usize) -> Option<usize> {
        if next >= end {
            return self.send_empty(message::LIST_ENTITIES_DONE_RESPONSE);
        }
        self.job = Job::List {
            next: next + 1,
            end,
        };
        let entity = entities.entity(next)?;
        let entity_category = EnumValue::Known(if entity.diagnostic {
            EntityCategory::Diagnostic
        } else {
            EntityCategory::None
        });
        match entity.kind {
            Kind::Sensor {
                unit,
                accuracy_decimals,
                device_class,
                state_class,
            } => self.send(
                message::LIST_ENTITIES_SENSOR_RESPONSE,
                &message::ListEntitiesSensorResponse {
                    key: entity.key,
                    name: &entity.name,
                    unit_of_measurement: unit,
                    accuracy_decimals,
                    device_class,
                    state_class: EnumValue::Known(state_class),
                    entity_category,
                    ..Default::default()
                },
            ),
            Kind::BinarySensor { device_class } => self.send(
                message::LIST_ENTITIES_BINARY_SENSOR_RESPONSE,
                &message::ListEntitiesBinarySensorResponse {
                    key: entity.key,
                    name: &entity.name,
                    device_class,
                    entity_category,
                    ..Default::default()
                },
            ),
        }
    }

    fn write_state(&mut self, entities: &dyn Entities, next: usize, end: usize) -> Option<usize> {
        if next >= end {
            return None;
        }
        self.job = Job::States {
            next: next + 1,
            end,
        };
        let reading = entities.reading(next)?;
        match reading.value {
            Value::Sensor(value) => self.send(
                message::SENSOR_STATE_RESPONSE,
                &message::SensorStateResponse {
                    key: reading.key,
                    state: value.unwrap_or_default(),
                    missing_state: value.is_none(),
                    ..Default::default()
                },
            ),
            Value::BinarySensor(value) => self.send(
                message::BINARY_SENSOR_STATE_RESPONSE,
                &message::BinarySensorStateResponse {
                    key: reading.key,
                    state: value.unwrap_or_default(),
                    missing_state: value.is_none(),
                    ..Default::default()
                },
            ),
        }
    }

    fn write_server_hello(&mut self) -> Option<usize> {
        // Node name, NUL, the MAC as 12 lowercase hex digits, NUL.
        let mut payload = Vec::<u8, 96>::new();
        payload.push(1).ok()?;
        payload
            .extend_from_slice(self.identity.name.as_bytes())
            .ok()?;
        payload.push(0).ok()?;
        for byte in self.identity.mac {
            let mut hex = String::<2>::new();
            write!(hex, "{byte:02x}").ok()?;
            payload.extend_from_slice(hex.as_bytes()).ok()?;
        }
        payload.push(0).ok()?;
        self.write_noise_frame(&payload)
    }

    fn write_reject(&mut self, reason: &str) -> Option<usize> {
        if self.psk.is_none() {
            // A plaintext device answers with the plaintext indicator, which tells a
            // Noise client that this device does not encrypt.
            let total = 1 + reason.len();
            let tx = self.tx.get_mut(..total)?;
            tx[0] = PLAINTEXT;
            tx[1..].copy_from_slice(reason.as_bytes());
            return Some(total);
        }
        let mut payload = Vec::<u8, 32>::new();
        payload.push(HANDSHAKE_ERROR).ok()?;
        payload.extend_from_slice(reason.as_bytes()).ok()?;
        self.write_noise_frame(&payload)
    }

    /// Writes an unencrypted Noise frame, used during the handshake.
    fn write_noise_frame(&mut self, payload: &[u8]) -> Option<usize> {
        let total = NOISE_HEADER_LEN + payload.len();
        let len = u16::try_from(payload.len()).ok()?;
        let tx = self.tx.get_mut(..total)?;
        tx[0] = NOISE;
        tx[1..NOISE_HEADER_LEN].copy_from_slice(&len.to_be_bytes());
        tx[NOISE_HEADER_LEN..].copy_from_slice(payload);
        Some(total)
    }

    fn send<'m, M: Message<'m>>(&mut self, id: u16, message: &M) -> Option<usize> {
        self.write_message(id, message.encoded_len(), |buf| {
            let mut cursor = buf;
            // The buffer has exactly the encoded length.
            let _ = message.encode(&mut cursor);
        })
    }

    fn send_empty(&mut self, id: u16) -> Option<usize> {
        self.write_message(id, 0, |_| {})
    }

    /// Frames a message of `len` bytes that `fill` writes. Closes the session if it does not fit.
    fn write_message(
        &mut self,
        id: u16,
        len: usize,
        fill: impl FnOnce(&mut [u8]),
    ) -> Option<usize> {
        let built = match &mut self.transport {
            None => {
                let mut header = [0; PLAINTEXT_HEADER_MAX_LEN];
                let header_len = frame::write_plaintext_header(&mut header, id, len)?;
                let total = header_len + len;
                self.tx.get_mut(..total).map(|tx| {
                    tx[..header_len].copy_from_slice(&header[..header_len]);
                    fill(&mut tx[header_len..]);
                    total
                })
            }
            Some(transport) => {
                // Encrypted body: message type, data length, data, authentication tag.
                let plain_len = 4 + len;
                let sealed_len = plain_len + TAG_LEN;
                let total = NOISE_HEADER_LEN + sealed_len;
                match (
                    u16::try_from(sealed_len),
                    u16::try_from(len),
                    self.tx.get_mut(..total),
                ) {
                    (Ok(frame_len), Ok(data_len), Some(tx)) => {
                        tx[0] = NOISE;
                        tx[1..NOISE_HEADER_LEN].copy_from_slice(&frame_len.to_be_bytes());
                        let body = &mut tx[NOISE_HEADER_LEN..];
                        body[..2].copy_from_slice(&id.to_be_bytes());
                        body[2..4].copy_from_slice(&data_len.to_be_bytes());
                        fill(&mut body[4..plain_len]);
                        transport.seal(body, plain_len).ok().map(|_| total)
                    }
                    _ => None,
                }
            }
        };
        if built.is_none() {
            self.close();
        }
        built
    }
}

impl Drop for Session<'_> {
    fn drop(&mut self) {
        if let Some(psk) = &mut self.psk {
            psk.zeroize();
        }
        self.ephemeral.zeroize();
        if let KeyUpdate::Requested(key) = &mut self.key {
            key.zeroize();
        }
        // Noise frames are decrypted in place, so a key from a client is left here.
        self.rx.zeroize();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::{Entity, Reading, StateClass};

    const IDENTITY: Identity = Identity {
        name: "relay",
        friendly_name: "Weather relay",
        mac: [0xaa, 0xbb, 0xcc, 0x01, 0x02, 0x03],
        manufacturer: "M5Stack",
        model: "Unit C6L",
        version: "0.1.0",
    };
    const KEY: [u8; 32] = [7; 32];

    struct Fake(std::vec::Vec<(Entity, Value)>);

    impl Fake {
        fn new(values: &[Value]) -> Self {
            Self(
                values
                    .iter()
                    .enumerate()
                    .map(|(index, value)| {
                        let kind = match value {
                            Value::Sensor(_) => Kind::Sensor {
                                unit: "C",
                                accuracy_decimals: 1,
                                device_class: "temperature",
                                state_class: StateClass::Measurement,
                            },
                            Value::BinarySensor(_) => Kind::BinarySensor {
                                device_class: "moisture",
                            },
                        };
                        let entity = Entity {
                            key: 100 + index as u32,
                            name: String::try_from(["First", "Second", "Third"][index]).unwrap(),
                            diagnostic: index == 1,
                            kind,
                        };
                        (entity, *value)
                    })
                    .collect(),
            )
        }
    }

    impl Entities for Fake {
        fn count(&self) -> usize {
            self.0.len()
        }

        fn entity(&self, index: usize) -> Option<Entity> {
            self.0.get(index).map(|(entity, _)| entity.clone())
        }

        fn reading(&self, index: usize) -> Option<Reading> {
            self.0.get(index).map(|(entity, value)| Reading {
                key: entity.key,
                value: *value,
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
        let len = frame::write_plaintext_header(&mut header, id, body.len()).unwrap();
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
        } = frame::parse(frame)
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
        assert_eq!((hello.api_version_major, hello.name), (1, "relay"));

        feed(
            &mut session,
            &plain_frame(message::DEVICE_INFO_REQUEST, &[]),
        );
        let frames = drain(&mut session, &entities);
        let (_, body) = plain_message(&frames[0]);
        let info = message::DeviceInfoResponse::decode(&body).unwrap();
        assert_eq!(info.mac_address, "AA:BB:CC:01:02:03");
        assert_eq!(info.friendly_name, "Weather relay");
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

        let mut request = vec![0x0a, 32];
        request.extend(KEY);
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

        let more = Fake::new(&[Value::Sensor(None); 3]);
        let mut more = more;
        more.0.push(entities().0[0].clone());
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
        let mut request = vec![0x0a, 32];
        request.extend(KEY);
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
        for request in [vec![0x0a, 2, 1, 2], [&[0x0a, 32][..], &[0; 32]].concat()] {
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
        let mut request = vec![0x0a, 32];
        request.extend(KEY);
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
            let handshake =
                snow::Builder::new("Noise_NNpsk0_25519_ChaChaPoly_SHA256".parse().unwrap())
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
            [[&[NOISE, 0, 20, 1][..], b"relay\0aabbcc010203\0"].concat()]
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
        let mut request = vec![0x0a, 32];
        request.extend([3; 32]);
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
}
