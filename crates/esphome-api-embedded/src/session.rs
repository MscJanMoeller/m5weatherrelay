//! The sans-IO server session.
//!
//! The caller owns the socket and the clock. It copies received bytes into
//! [`Session::receive_buffer`], reports them with [`Session::received`], and
//! writes every frame [`Session::poll_transmit`] hands out until it returns
//! `None`. Requests are only read once the answers to the previous one have
//! been handed out, so the session needs room for a single frame in each
//! direction and never queues responses.

use core::fmt::Write as _;

use femtopb::{EnumValue, Message, Repeated};
use heapless::{String, Vec};
use zeroize::Zeroize;

use crate::base64;
use crate::entity::{Category, Command, Entities, Kind, Text, Value};
use crate::frame::{self, NOISE, NOISE_HEADER_LEN, PLAINTEXT, PLAINTEXT_HEADER_MAX_LEN, Parsed};
use crate::message::{self, ClimateMode, ColorMode, DisconnectReason, EntityCategory, LogLevel};
use crate::noise::{self, HANDSHAKE_LEN, KEY_LEN, TAG_LEN, Transport};
use crate::zstd;

/// The largest frame a client may send; ESPHome clients only send small requests.
const RX_CAPACITY: usize = 256;
/// The largest frame the device sends: the device wizard, a select with many options, or else a
/// device info response.
const TX_CAPACITY: usize = 1024;
/// A Noise frame adds its header, the message header and the authentication tag to a message.
const NOISE_OVERHEAD: usize = NOISE_HEADER_LEN + 4 + TAG_LEN;
/// The wizard's `bytes` field adds its tag and a length of up to two bytes to the zstd frame.
const WIZARD_FIELD_OVERHEAD: usize = 3;
/// The longest wizard JSON the session sends, in bytes.
pub const MAX_WIZARD_LEN: usize =
    TX_CAPACITY - NOISE_OVERHEAD - WIZARD_FIELD_OVERHEAD - zstd::MAX_OVERHEAD;
/// The longest log line the session sends, in bytes; a longer one is cut.
pub const MAX_LOG_LEN: usize = 240;
/// Longest client hello accepted. ESPHome ignores its contents but mixes it into the handshake.
const CLIENT_HELLO_CAPACITY: usize = 32;
const API_VERSION_MAJOR: u32 = 1;
const API_VERSION_MINOR: u32 = 19;
const NOISE_PROLOGUE: &[u8] = b"NoiseAPIInit";
const HANDSHAKE_OK: u8 = 0;
const HANDSHAKE_ERROR: u8 = 1;
/// The features a thermostat announces: it measures the temperature, and maybe reports its action.
const CLIMATE_CURRENT_TEMPERATURE: u32 = 1 << 0;
const CLIMATE_ACTION: u32 = 1 << 5;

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
    /// The JSON of the wizard Home Assistant shows when the device is added, or empty if it has
    /// none. It is sent to clients that proved the key, and at most [`MAX_WIZARD_LEN`] bytes of
    /// it; a longer one is not sent.
    pub wizard: &'a str,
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
    Capabilities,
    Wizard,
    TimeRequest,
    PingRequest,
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
    /// A client's clock reading, in seconds since the Unix epoch.
    Time(u32),
    /// A client wants to change a setting.
    Command(Command),
    /// A client wants log lines up to this level.
    Logs(LogLevel),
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
    /// The number of entities and their layout, as announced to the client, if it asked for them.
    listed: Option<(usize, u32)>,
    subscribed: bool,
    refresh: bool,
    time_requested: bool,
    ping_requested: bool,
    /// The client's clock reading, until [`Session::take_time`] takes it.
    time: Option<u32>,
    /// The client's wish, until [`Session::take_command`] takes it.
    command: Option<Command>,
    log_level: LogLevel,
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
            time_requested: false,
            ping_requested: false,
            time: None,
            command: None,
            log_level: LogLevel::None,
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
    /// If entities appeared or changed since the client listed them, the client is disconnected
    /// instead so that it lists them again after reconnecting.
    pub fn request_states(&mut self) {
        self.refresh = true;
    }

    /// Asks the client for its clock once its hello is answered. Its answer is handed out by
    /// [`Self::take_time`]. An unprovisioned session does not ask, as it does not know the
    /// client.
    pub fn request_time(&mut self) {
        self.time_requested = true;
    }

    /// Asks the client for a sign of life once its hello is answered. Clients only ping a silent
    /// device, so one that keeps sending states has to ping a quiet client itself. The answer
    /// needs no handling, as any received bytes show that the client is there.
    pub fn request_ping(&mut self) {
        self.ping_requested = true;
    }

    /// The latest clock reading a client sent, in seconds since the Unix epoch.
    ///
    /// A client sends it when asked by [`Self::request_time`]. A reading that is not set, or from
    /// a client that did not prove the key, is not handed out.
    pub fn take_time(&mut self) -> Option<u32> {
        self.time.take()
    }

    /// A change of a setting a client asked for, if it proved the key.
    ///
    /// No further request is read until it is taken. The device decides whether to follow it,
    /// then calls [`Self::request_states`] so that the client sees the outcome.
    pub fn take_command(&mut self) -> Option<Command> {
        self.command.take()
    }

    /// The most verbose log lines the client asked for with a log subscription; none by default.
    pub fn log_level(&self) -> LogLevel {
        self.log_level
    }

    /// A frame carrying a log line, if the client asked for lines of this `level`.
    ///
    /// Call it only after [`Self::poll_transmit`] returned `None`, and write the frame before
    /// polling again.
    pub fn log_frame(&mut self, level: LogLevel, line: &[u8]) -> Option<&[u8]> {
        if self.stage != Stage::Open
            || self.job != Job::Idle
            || self.provisionable
            || !self.log_level.admits(level)
        {
            return None;
        }
        let line = &line[..line.len().min(MAX_LOG_LEN)];
        let len = self.send(
            message::SUBSCRIBE_LOGS_RESPONSE,
            &message::SubscribeLogsResponse {
                level: EnumValue::Known(level),
                message: line,
                ..Default::default()
            },
        )?;
        Some(&self.tx[..len])
    }

    /// A frame announcing an event of the entity with this `key`, if the client subscribed to
    /// states. `event_type` is one of the entity's [`Entities::options`].
    ///
    /// Call it like [`Self::log_frame`].
    pub fn event_frame(&mut self, key: u32, event_type: &str) -> Option<&[u8]> {
        // Only a client that proved the key can subscribe.
        if self.stage != Stage::Open || self.job != Job::Idle || !self.subscribed {
            return None;
        }
        let len = self.send(
            message::EVENT_RESPONSE,
            &message::EventResponse {
                key,
                event_type,
                ..Default::default()
            },
        )?;
        Some(&self.tx[..len])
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
            if !matches!(self.key, KeyUpdate::Idle) || self.command.is_some() {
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
            if self.time_requested && self.greeted && !self.provisionable {
                self.time_requested = false;
                self.job = Job::TimeRequest;
                continue;
            }
            if self.ping_requested && self.greeted {
                self.ping_requested = false;
                self.job = Job::PingRequest;
                continue;
            }
            return None;
        }
    }

    fn refresh_states(&mut self, entities: &dyn Entities) {
        if !self.subscribed {
            return;
        }
        let listing = (entities.count(), entities.layout());
        self.job = match self.listed {
            Some(listed) if listed != listing => {
                Job::DisconnectRequest(DisconnectReason::Unspecified)
            }
            _ => Job::States {
                next: 0,
                end: listing.0,
            },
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
            return Some(match id {
                // A client without a valid clock sends zero, which is no time to keep.
                message::GET_TIME_RESPONSE => match message::GetTimeResponse::decode(data) {
                    Ok(response) if response.epoch_seconds != 0 => {
                        Incoming::Time(response.epoch_seconds)
                    }
                    _ => Incoming::Message(id),
                },
                message::SUBSCRIBE_LOGS_REQUEST => {
                    match message::SubscribeLogsRequest::decode(data) {
                        Ok(request) => Incoming::Logs(match request.level {
                            EnumValue::Known(level) => level,
                            EnumValue::Unknown(_) => LogLevel::VeryVerbose,
                        }),
                        Err(_) => Incoming::Message(id),
                    }
                }
                _ => read_command(id, data).map_or(Incoming::Message(id), Incoming::Command),
            });
        }
        let request = message::NoiseEncryptionSetKeyRequest::decode(data).ok()?;
        // Clients send the key as base64 text, as ESPHome decodes it. ESPHome refuses the
        // all-zero key too: it is the one anybody may use to connect.
        let key =
            base64::decode::<KEY_LEN>(request.key).filter(|key| key.iter().any(|&byte| byte != 0));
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
            // Clients of 1.15 and later wait for the capabilities before they connect fully.
            Incoming::Message(message::DEVICE_CAPABILITIES_REQUEST) => {
                self.job = Job::Capabilities;
            }
            Incoming::Message(message::DEVICE_WIZARD_REQUEST) if self.wizard().is_some() => {
                self.job = Job::Wizard;
            }
            // Only a client that proved the key may set the clock, change settings or read logs.
            Incoming::Time(epoch) if !self.provisionable => self.time = Some(epoch),
            Incoming::Command(command) if !self.provisionable => self.command = Some(command),
            Incoming::Logs(level) if !self.provisionable => self.log_level = level,
            Incoming::Message(message::LIST_ENTITIES_REQUEST) => {
                // Home Assistant lists the entities before it provisions a key, so an
                // unprovisioned session answers with an empty list.
                let (end, layout) = if self.provisionable {
                    (0, 0)
                } else {
                    (entities.count(), entities.layout())
                };
                self.listed = Some((end, layout));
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
            Incoming::Message(_) | Incoming::Time(_) | Incoming::Command(_) | Incoming::Logs(_) => {
            }
        }
    }

    /// The wizard JSON, if this session serves one: the client proved the key and the wizard fits.
    fn wizard(&self) -> Option<&'a str> {
        let json = self.identity.wizard;
        (!self.provisionable && !json.is_empty() && json.len() <= MAX_WIZARD_LEN).then_some(json)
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
            Job::Capabilities => {
                let wizard = self.wizard().map(|_| message::WizardCapabilities {
                    configured: true,
                    ..Default::default()
                });
                self.send(
                    message::DEVICE_CAPABILITIES_RESPONSE,
                    &message::DeviceCapabilitiesResponse {
                        wizard,
                        ..Default::default()
                    },
                )
            }
            Job::Wizard => self.write_wizard(),
            Job::TimeRequest => self.send_empty(message::GET_TIME_REQUEST),
            Job::PingRequest => self.send_empty(message::PING_REQUEST),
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

    fn write_wizard(&mut self) -> Option<usize> {
        let json = self.wizard()?.as_bytes();
        let frame_len = zstd::raw_frame_len(json.len())?;
        // The response is the field `data`: its tag, the length as a varint, and the frame.
        let mut prefix = Vec::<u8, 11>::from_slice(&[0x0a]).ok()?;
        prefix.extend_from_slice(&varint(frame_len)).ok()?;
        self.write_message(
            message::DEVICE_WIZARD_RESPONSE,
            prefix.len() + frame_len,
            |buf| {
                buf[..prefix.len()].copy_from_slice(&prefix);
                // The buffer has exactly the length of the frame.
                let _ = zstd::write_raw_frame(json, &mut buf[prefix.len()..]);
            },
        )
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
            Kind::TextSensor { device_class } => self.send(
                message::LIST_ENTITIES_TEXT_SENSOR_RESPONSE,
                &message::ListEntitiesTextSensorResponse {
                    key: entity.key,
                    name: &entity.name,
                    device_class,
                    entity_category,
                    ..Default::default()
                },
            ),
            Kind::Select => self.send_with_options(
                message::LIST_ENTITIES_SELECT_RESPONSE,
                &message::ListEntitiesSelectResponse {
                    key: entity.key,
                    name: &entity.name,
                    entity_category,
                    ..Default::default()
                },
                6,
                entities,
                next,
            ),
            Kind::Text { max_length } => self.send(
                message::LIST_ENTITIES_TEXT_RESPONSE,
                &message::ListEntitiesTextResponse {
                    key: entity.key,
                    name: &entity.name,
                    entity_category,
                    max_length,
                    ..Default::default()
                },
            ),
            Kind::Button { device_class } => self.send(
                message::LIST_ENTITIES_BUTTON_RESPONSE,
                &message::ListEntitiesButtonResponse {
                    key: entity.key,
                    name: &entity.name,
                    entity_category,
                    device_class,
                    ..Default::default()
                },
            ),
            Kind::Switch { device_class } => self.send(
                message::LIST_ENTITIES_SWITCH_RESPONSE,
                &message::ListEntitiesSwitchResponse {
                    key: entity.key,
                    name: &entity.name,
                    entity_category,
                    device_class,
                    ..Default::default()
                },
            ),
            Kind::Number {
                unit,
                device_class,
                min,
                max,
                step,
            } => self.send(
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
                    ..Default::default()
                },
            ),
            Kind::Light { brightness } => {
                let mode = if brightness {
                    ColorMode::Brightness
                } else {
                    ColorMode::OnOff
                };
                self.send(
                    message::LIST_ENTITIES_LIGHT_RESPONSE,
                    &message::ListEntitiesLightResponse {
                        key: entity.key,
                        name: &entity.name,
                        supported_color_modes: Repeated::from_slice(&[EnumValue::Known(mode)]),
                        entity_category,
                        ..Default::default()
                    },
                )
            }
            Kind::Cover {
                device_class,
                position,
                stop,
            } => self.send(
                message::LIST_ENTITIES_COVER_RESPONSE,
                &message::ListEntitiesCoverResponse {
                    key: entity.key,
                    name: &entity.name,
                    supports_position: position,
                    device_class,
                    entity_category,
                    supports_stop: stop,
                    ..Default::default()
                },
            ),
            Kind::Fan { speeds } => self.send(
                message::LIST_ENTITIES_FAN_RESPONSE,
                &message::ListEntitiesFanResponse {
                    key: entity.key,
                    name: &entity.name,
                    supports_speed: speeds > 0,
                    supported_speed_count: i32::from(speeds),
                    entity_category,
                    ..Default::default()
                },
            ),
            Kind::Lock { open } => self.send(
                message::LIST_ENTITIES_LOCK_RESPONSE,
                &message::ListEntitiesLockResponse {
                    key: entity.key,
                    name: &entity.name,
                    entity_category,
                    supports_open: open,
                    ..Default::default()
                },
            ),
            Kind::Event { device_class } => self.send_with_options(
                message::LIST_ENTITIES_EVENT_RESPONSE,
                &message::ListEntitiesEventResponse {
                    key: entity.key,
                    name: &entity.name,
                    entity_category,
                    device_class,
                    ..Default::default()
                },
                9,
                entities,
                next,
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
                self.send(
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
                        ..Default::default()
                    },
                )
            }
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
        let key = reading.key;
        let (id, text) = match reading.value {
            Value::Sensor(value) => {
                return self.send_number_state(message::SENSOR_STATE_RESPONSE, key, value);
            }
            Value::Number(value) => {
                return self.send_number_state(message::NUMBER_STATE_RESPONSE, key, value);
            }
            Value::BinarySensor(value) => {
                return self.send(
                    message::BINARY_SENSOR_STATE_RESPONSE,
                    &message::BinarySensorStateResponse {
                        key,
                        state: value.unwrap_or_default(),
                        missing_state: value.is_none(),
                        ..Default::default()
                    },
                );
            }
            Value::Switch(value) => {
                return self.send(
                    message::SWITCH_STATE_RESPONSE,
                    &message::SwitchStateResponse {
                        key,
                        state: value.unwrap_or_default(),
                        missing_state: value.is_none(),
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
                return self.send(
                    message::LIGHT_STATE_RESPONSE,
                    &message::LightStateResponse {
                        key,
                        state: on,
                        brightness: brightness.unwrap_or_default(),
                        color_mode: EnumValue::Known(mode),
                        ..Default::default()
                    },
                );
            }
            Value::Cover {
                position,
                operation,
            } => {
                return self.send(
                    message::COVER_STATE_RESPONSE,
                    &message::CoverStateResponse {
                        key,
                        position,
                        current_operation: EnumValue::Known(operation),
                        ..Default::default()
                    },
                );
            }
            Value::Fan { on, speed } => {
                return self.send(
                    message::FAN_STATE_RESPONSE,
                    &message::FanStateResponse {
                        key,
                        state: on,
                        speed_level: i32::from(speed),
                        ..Default::default()
                    },
                );
            }
            Value::Lock(state) => {
                return self.send(
                    message::LOCK_STATE_RESPONSE,
                    &message::LockStateResponse {
                        key,
                        state: EnumValue::Known(state),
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
                return self.send(
                    message::CLIMATE_STATE_RESPONSE,
                    &message::ClimateStateResponse {
                        key,
                        mode: EnumValue::Known(mode),
                        // Clients show a temperature that is not a number as unknown.
                        current_temperature: current.unwrap_or(f32::NAN),
                        target_temperature: target,
                        action: EnumValue::Known(action.unwrap_or_default()),
                        ..Default::default()
                    },
                );
            }
            Value::TextSensor(text) => (message::TEXT_SENSOR_STATE_RESPONSE, text),
            Value::Select(text) => (message::SELECT_STATE_RESPONSE, text),
            Value::Text(text) => (message::TEXT_STATE_RESPONSE, text),
        };
        self.send(
            id,
            &message::TextStateResponse {
                key,
                state: text.as_deref().unwrap_or_default(),
                missing_state: text.is_none(),
                ..Default::default()
            },
        )
    }

    fn send_number_state(&mut self, id: u16, key: u32, value: Option<f32>) -> Option<usize> {
        self.send(
            id,
            &message::SensorStateResponse {
                key,
                state: value.unwrap_or_default(),
                missing_state: value.is_none(),
                ..Default::default()
            },
        )
    }

    /// Sends `message` followed by the entity's options in the repeated string field `field`.
    ///
    /// They are not held anywhere: the application hands them out once to learn their length and
    /// once to write them.
    fn send_with_options<'m, M: Message<'m>>(
        &mut self,
        id: u16,
        message: &M,
        field: u8,
        entities: &dyn Entities,
        index: usize,
    ) -> Option<usize> {
        let tag = field << 3 | 2;
        let mut options_len = 0;
        entities.options(index, &mut |option| {
            options_len += 1 + varint(option.len()).len() + option.len();
        });
        let len = message.encoded_len();
        self.write_message(id, len + options_len, |buf| {
            let (head, mut rest) = buf.split_at_mut(len);
            let mut cursor = head;
            // The buffer has exactly the encoded length.
            let _ = message.encode(&mut cursor);
            entities.options(index, &mut |option| {
                for part in [&[tag][..], &varint(option.len()), option.as_bytes()] {
                    if let Some((to, tail)) =
                        core::mem::take(&mut rest).split_at_mut_checked(part.len())
                    {
                        to.copy_from_slice(part);
                        rest = tail;
                    }
                }
            });
        })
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

/// The command in a command request; `None` for another message, one that does not decode, and
/// one whose text is too long to be any option or text of the device.
fn read_command(id: u16, data: &[u8]) -> Option<Command> {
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

/// A protobuf varint.
fn varint(mut value: usize) -> Vec<u8, 10> {
    let mut bytes = Vec::new();
    // Cannot overflow: a `usize` has at most 64 bits.
    while value >= 0x80 {
        let _ = bytes.push(value as u8 | 0x80);
        value >>= 7;
    }
    let _ = bytes.push(value as u8);
    bytes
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
    use crate::entity::{
        ClimateAction, CoverOperation, Entity, LockAction, LockState, Reading, StateClass,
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
    }

    impl Fake {
        fn new(values: &[Value]) -> Self {
            Self {
                layout: 0,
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
                            Value::Switch(_) => {
                                (Kind::Switch { device_class: "" }, Category::Primary)
                            }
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
                                    "First", "Second", "Third", "Fourth", "Fifth", "Sixth",
                                    "Seventh",
                                ][index],
                            )
                            .unwrap(),
                            category: if index == 1 {
                                Category::Diagnostic
                            } else {
                                category
                            },
                            kind,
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

        fn reading(&self, index: usize) -> Option<Reading> {
            let (entity, value) = self.entities.get(index)?;
            (!matches!(entity.kind, Kind::Event { .. })).then(|| Reading {
                key: entity.key,
                value: value.clone(),
            })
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

        fn reading(&self, index: usize) -> Option<Reading> {
            (index == 1).then(|| Reading {
                key: 100,
                value: Value::Sensor(Some(1.0)),
            })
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
        assert!(session.event_frame(107, "single").is_none());

        feed(
            &mut session,
            &client.frame(message::SUBSCRIBE_STATES_REQUEST, &[]),
        );
        client.messages(&drain(&mut session, &entities()));
        let frame = session.event_frame(107, "single").unwrap().to_vec();
        let (id, body) = client.message(&frame);
        assert_eq!(id, message::EVENT_RESPONSE);
        let event = message::EventResponse::decode(&body).unwrap();
        assert_eq!((event.key, event.event_type), (107, "single"));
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

        fn reading(&self, _index: usize) -> Option<Reading> {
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
}
