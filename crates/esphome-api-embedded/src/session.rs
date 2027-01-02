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

use crate::base64;
use crate::entity::{Command, Entities};
use crate::entity_messages;
use crate::message::{self, DisconnectReason, LogLevel};
use crate::noise::KEY_LEN;
use crate::transport::{NOISE_OVERHEAD, Read, TX_CAPACITY, Transport};
use crate::zstd;

/// The wizard's `bytes` field adds its tag and a length of up to two bytes to the zstd frame.
const WIZARD_FIELD_OVERHEAD: usize = 3;
/// The longest wizard JSON the session sends, in bytes.
pub const MAX_WIZARD_LEN: usize =
    TX_CAPACITY - NOISE_OVERHEAD - WIZARD_FIELD_OVERHEAD - zstd::MAX_OVERHEAD;
/// The longest log line the session sends, in bytes; a longer one is cut.
pub const MAX_LOG_LEN: usize = 240;
const API_VERSION_MAJOR: u32 = 1;
const API_VERSION_MINOR: u32 = 19;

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

/// The messages to send next. A request produces one job, which may span many frames.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Job {
    Idle,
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

pub struct Session<'a> {
    identity: &'a Identity<'a>,
    transport: Transport,
    provisionable: bool,
    provisioning_closed: bool,
    /// The client's hello was answered.
    greeted: bool,
    job: Job,
    key: KeyUpdate,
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
            transport: Transport::new(psk, ephemeral),
            provisioning_closed: false,
            greeted: false,
            job: Job::Idle,
            key: KeyUpdate::Idle,
            listed: None,
            subscribed: false,
            refresh: false,
            time_requested: false,
            ping_requested: false,
            time: None,
            command: None,
            log_level: LogLevel::None,
        }
    }

    /// Free space for the next bytes read from the connection.
    ///
    /// It is never empty while the session is open and [`Self::poll_transmit`] has returned `None`.
    pub fn receive_buffer(&mut self) -> &mut [u8] {
        self.transport.receive_buffer()
    }

    /// Reports that `len` bytes were written to the start of [`Self::receive_buffer`].
    pub fn received(&mut self, len: usize) {
        self.transport.received(len);
    }

    /// The session is done: write the last frame handed out, then close the connection.
    pub fn is_closed(&self) -> bool {
        self.transport.is_closed()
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
        if !self.transport.is_open()
            || self.job != Job::Idle
            || self.provisionable
            || !self.log_level.admits(level)
        {
            return None;
        }
        let line = &line[..line.len().min(MAX_LOG_LEN)];
        let len = self.transport.send(
            message::SUBSCRIBE_LOGS_RESPONSE,
            &message::SubscribeLogsResponse {
                level: EnumValue::Known(level),
                message: line,
                ..Default::default()
            },
        )?;
        Some(self.transport.frame(len))
    }

    /// A frame announcing an event of the entity with this `key` on the sub-device `device_id`,
    /// if the client subscribed to states. `event_type` is one of the entity's
    /// [`Entities::options`].
    ///
    /// Call it like [`Self::log_frame`].
    pub fn event_frame(&mut self, device_id: u32, key: u32, event_type: &str) -> Option<&[u8]> {
        // Only a client that proved the key can subscribe.
        if !self.transport.is_open() || self.job != Job::Idle || !self.subscribed {
            return None;
        }
        let len = entity_messages::write_event(&mut self.transport, device_id, key, event_type)?;
        Some(self.transport.frame(len))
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
    /// The client is told that provisioning closed and disconnected once its hello is
    /// answered, as ESPHome does. Refusing a key that is being stored is up to the caller.
    pub fn close_provisioning(&mut self) {
        self.provisioning_closed |= self.provisionable;
    }

    /// The next frame to write, or `None` when more input or time has to pass.
    pub fn poll_transmit(&mut self, entities: &dyn Entities) -> Option<&[u8]> {
        loop {
            if self.transport.is_closed() {
                return None;
            }
            if let Some(len) = self
                .transport
                .write_handshake(self.identity.name, self.identity.mac)
            {
                return Some(self.transport.frame(len));
            }
            if self.job != Job::Idle {
                if let Some(len) = self.emit(entities) {
                    return Some(self.transport.frame(len));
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
            match self.transport.read() {
                Read::Message(id) => {
                    self.handle(id, entities);
                    self.transport.consume();
                    continue;
                }
                Read::Handled => continue,
                Read::Incomplete => {}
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

    /// Acts on the message of type `id` that the transport just read.
    fn handle(&mut self, id: u16, entities: &dyn Entities) {
        let data = self.transport.payload();
        // Only a client that proved the key may see states, set the clock, change settings or
        // read logs.
        let proven = !self.provisionable;
        match id {
            message::HELLO_REQUEST => self.job = Job::Hello,
            message::DEVICE_INFO_REQUEST => self.job = Job::DeviceInfo,
            message::PING_REQUEST => self.job = Job::Pong,
            // Clients of 1.15 and later wait for the capabilities before they connect fully.
            message::DEVICE_CAPABILITIES_REQUEST => self.job = Job::Capabilities,
            message::DEVICE_WIZARD_REQUEST if self.wizard().is_some() => self.job = Job::Wizard,
            message::DISCONNECT_REQUEST => self.job = Job::DisconnectResponse,
            message::DISCONNECT_RESPONSE => self.transport.close(),
            message::LIST_ENTITIES_REQUEST => {
                // Home Assistant lists the entities before it provisions a key, so an
                // unprovisioned session answers with an empty list.
                let (end, layout) = if proven {
                    (entities.count(), entities.layout())
                } else {
                    (0, 0)
                };
                self.listed = Some((end, layout));
                self.job = Job::List { next: 0, end };
            }
            message::SUBSCRIBE_STATES_REQUEST if proven => {
                self.subscribed = true;
                self.job = Job::States {
                    next: 0,
                    end: entities.count(),
                };
            }
            message::NOISE_ENCRYPTION_SET_KEY_REQUEST => {
                let Ok(request) = message::NoiseEncryptionSetKeyRequest::decode(data) else {
                    return self.transport.close();
                };
                // Clients send the key as base64 text, as ESPHome decodes it. ESPHome refuses
                // the all-zero key too: it is the one anybody may use to connect.
                let key = base64::decode::<KEY_LEN>(request.key)
                    .filter(|key| key.iter().any(|&byte| byte != 0));
                // Only a Noise connection may carry a key, so that it is never sent in clear text.
                match key {
                    Some(key) if self.transport.is_encrypted() => {
                        self.key = KeyUpdate::Requested(key);
                    }
                    _ => self.job = Job::KeyResponse(false),
                }
            }
            message::GET_TIME_RESPONSE if proven => {
                // A client without a valid clock sends zero, which is no time to keep.
                if let Ok(response) = message::GetTimeResponse::decode(data)
                    && response.epoch_seconds != 0
                {
                    self.time = Some(response.epoch_seconds);
                }
            }
            message::SUBSCRIBE_LOGS_REQUEST if proven => {
                if let Ok(request) = message::SubscribeLogsRequest::decode(data) {
                    self.log_level = match request.level {
                        EnumValue::Known(level) => level,
                        EnumValue::Unknown(_) => LogLevel::VeryVerbose,
                    };
                }
            }
            _ if proven => self.command = entity_messages::read_command(id, data),
            // Messages for features this device does not have are ignored, as ESPHome does.
            _ => {}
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
            Job::Hello => {
                self.greeted = true;
                self.transport.send(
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
            Job::DeviceInfo => self.write_device_info(entities),
            Job::Capabilities => {
                let wizard = self.wizard().map(|_| message::WizardCapabilities {
                    configured: true,
                    ..Default::default()
                });
                self.transport.send(
                    message::DEVICE_CAPABILITIES_RESPONSE,
                    &message::DeviceCapabilitiesResponse {
                        wizard,
                        ..Default::default()
                    },
                )
            }
            Job::Wizard => self.write_wizard(),
            Job::TimeRequest => self.transport.send_empty(message::GET_TIME_REQUEST),
            Job::PingRequest => self.transport.send_empty(message::PING_REQUEST),
            Job::Pong => self.transport.send_empty(message::PING_RESPONSE),
            Job::List { next, end } if next < end => {
                self.job = Job::List {
                    next: next + 1,
                    end,
                };
                entity_messages::write_listing(&mut self.transport, entities, next)
            }
            Job::List { .. } => self
                .transport
                .send_empty(message::LIST_ENTITIES_DONE_RESPONSE),
            Job::States { next, end } if next < end => {
                self.job = Job::States {
                    next: next + 1,
                    end,
                };
                entity_messages::write_state(&mut self.transport, entities, next)
            }
            Job::States { .. } => None,
            Job::KeyResponse(success) => self.transport.send(
                message::NOISE_ENCRYPTION_SET_KEY_RESPONSE,
                &message::NoiseEncryptionSetKeyResponse {
                    success,
                    ..Default::default()
                },
            ),
            Job::DisconnectRequest(reason) => {
                self.transport.close();
                self.transport.send(
                    message::DISCONNECT_REQUEST,
                    &message::DisconnectRequest {
                        reason: EnumValue::Known(reason),
                        ..Default::default()
                    },
                )
            }
            Job::DisconnectResponse => {
                self.transport.close();
                self.transport.send_empty(message::DISCONNECT_RESPONSE)
            }
        }
    }

    fn write_wizard(&mut self) -> Option<usize> {
        let json = self.wizard()?.as_bytes();
        let frame_len = zstd::raw_frame_len(json.len())?;
        // The response is the field `data`: its tag, the length as a varint, and the frame.
        let mut prefix = Vec::<u8, 11>::from_slice(&[0x0a]).ok()?;
        prefix.extend_from_slice(&message::varint(frame_len)).ok()?;
        self.transport.write_message(
            message::DEVICE_WIZARD_RESPONSE,
            prefix.len() + frame_len,
            |buf| {
                buf[..prefix.len()].copy_from_slice(&prefix);
                // The buffer has exactly the length of the frame.
                let _ = zstd::write_raw_frame(json, &mut buf[prefix.len()..]);
            },
        )
    }

    fn write_device_info(&mut self, entities: &dyn Entities) -> Option<usize> {
        let mut mac = String::<17>::new();
        let [a, b, c, d, e, f] = self.identity.mac;
        write!(mac, "{a:02X}:{b:02X}:{c:02X}:{d:02X}:{e:02X}:{f:02X}").ok()?;
        // Sub-devices tell of what the device receives, which only a client that proved the key
        // may learn.
        let entities = (!self.provisionable).then_some(entities);
        entity_messages::write_device_info(
            &mut self.transport,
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
            entities,
        )
    }
}

impl Drop for Session<'_> {
    fn drop(&mut self) {
        if let KeyUpdate::Requested(key) = &mut self.key {
            key.zeroize();
        }
    }
}

#[cfg(test)]
mod tests;
