//! Allocation-free Improv Wi-Fi credential parsing and authorization.
#![cfg_attr(not(test), no_std)]

#[cfg(feature = "ble")]
pub mod ble;

use core::fmt;
use heapless::{String, Vec};
use zeroize::Zeroize;

pub const AUTHORIZATION_MS: u64 = 60_000;
pub const MAX_SSID_LEN: usize = 32;
pub const MAX_PASSWORD_LEN: usize = 64;
const MAX_WIFI_RPC_LEN: usize = 2 + 1 + MAX_SSID_LEN + 1 + MAX_PASSWORD_LEN + 1;
pub const MAX_RPC_LEN: usize = 258;

/// RPC commands currently implemented by this crate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Command {
    WifiSettings = 1,
    Identify = 2,
    DeviceInfo = 3,
    ScanWifi = 4,
    Hostname = 5,
    DeviceName = 6,
}

/// A parsed BLE RPC request. Setting names and credentials requires authorization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    WifiSettings(Credentials),
    Identify,
    DeviceInfo,
    ScanWifi,
    GetHostname,
    SetHostname(String<255>),
    GetDeviceName,
    SetDeviceName(String<255>),
}

impl Request {
    fn requires_authorization(&self) -> bool {
        matches!(
            self,
            Self::WifiSettings(_)
                | Self::GetHostname
                | Self::SetHostname(_)
                | Self::SetDeviceName(_)
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResponseError {
    PayloadTooLarge,
    BufferTooSmall,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Credentials {
    ssid: String<MAX_SSID_LEN>,
    password: Vec<u8, MAX_PASSWORD_LEN>,
}

impl Credentials {
    pub fn new(ssid: &str, password: &str) -> Result<Self, RpcError> {
        if ssid.is_empty()
            || ssid.len() > MAX_SSID_LEN
            || password.len() > MAX_PASSWORD_LEN
            || ssid.as_bytes().contains(&0)
            || password.as_bytes().contains(&0)
        {
            return Err(RpcError::InvalidPacket);
        }
        let mut stored_ssid = String::new();
        stored_ssid
            .push_str(ssid)
            .map_err(|_| RpcError::InvalidPacket)?;
        let mut stored_password = Vec::new();
        stored_password
            .extend_from_slice(password.as_bytes())
            .map_err(|_| RpcError::InvalidPacket)?;
        Ok(Self {
            ssid: stored_ssid,
            password: stored_password,
        })
    }

    pub fn ssid(&self) -> &str {
        &self.ssid
    }

    pub fn password(&self) -> &str {
        core::str::from_utf8(&self.password).expect("password is validated on construction")
    }
}

impl Drop for Credentials {
    fn drop(&mut self) {
        self.password.as_mut_slice().zeroize();
    }
}

impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Credentials")
            .field("ssid", &self.ssid)
            .field("password", &"[REDACTED]")
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum State {
    AuthorizationRequired = 1,
    Authorized = 2,
    Provisioning = 3,
    Provisioned = 4,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum RpcError {
    InvalidPacket = 1,
    UnknownCommand = 2,
    UnableToConnect = 3,
    NotAuthorized = 4,
    BadHostname = 5,
    Unknown = 0xff,
}

pub struct Provisioner {
    state: State,
    authorization_deadline: u64,
    authorization_timeout_ms: u64,
    packet: Vec<u8, MAX_RPC_LEN>,
}

impl Provisioner {
    pub const fn new() -> Self {
        Self::with_authorization_timeout_ms(AUTHORIZATION_MS)
    }

    pub const fn with_authorization_timeout_ms(authorization_timeout_ms: u64) -> Self {
        Self {
            state: State::AuthorizationRequired,
            authorization_deadline: 0,
            authorization_timeout_ms,
            packet: Vec::new(),
        }
    }

    pub fn state(&mut self, now_ms: u64) -> State {
        if self.state == State::Authorized && now_ms >= self.authorization_deadline {
            self.clear_packet();
            self.state = State::AuthorizationRequired;
        }
        self.state
    }

    pub fn authorize(&mut self, now_ms: u64) {
        if matches!(
            self.state(now_ms),
            State::AuthorizationRequired | State::Authorized
        ) {
            self.clear_packet();
            self.authorization_deadline = now_ms.saturating_add(self.authorization_timeout_ms);
            self.state = State::Authorized;
        }
    }

    pub fn reset(&mut self) {
        self.clear_packet();
        self.state = State::AuthorizationRequired;
        self.authorization_deadline = 0;
    }

    pub fn connection_failed(&mut self, now_ms: u64) {
        if self.state == State::Provisioning {
            self.authorization_deadline = now_ms.saturating_add(self.authorization_timeout_ms);
            self.state = State::Authorized;
        }
    }

    pub fn connection_succeeded(&mut self) {
        if self.state == State::Provisioning {
            self.state = State::Provisioned;
        }
    }

    /// Renew the authorization window after a successful configuration change.
    pub fn renew_authorization(&mut self, now_ms: u64) {
        if self.state(now_ms) == State::Authorized {
            self.authorization_deadline = now_ms.saturating_add(self.authorization_timeout_ms);
        }
    }

    pub fn receive(
        &mut self,
        fragment: &[u8],
        now_ms: u64,
    ) -> Result<Option<Credentials>, RpcError> {
        if self.state(now_ms) != State::Authorized {
            self.clear_packet();
            return Err(RpcError::NotAuthorized);
        }
        match self.receive_request(fragment, now_ms)? {
            Some(Request::WifiSettings(credentials)) => Ok(Some(credentials)),
            Some(_) => Err(RpcError::UnknownCommand),
            None => Ok(None),
        }
    }

    /// Reassemble and authorize one BLE RPC request from successive writes.
    pub fn receive_request(
        &mut self,
        fragment: &[u8],
        now_ms: u64,
    ) -> Result<Option<Request>, RpcError> {
        let state = self.state(now_ms);
        if matches!(state, State::Provisioning | State::Provisioned) {
            self.clear_packet();
            return Err(RpcError::NotAuthorized);
        }
        if state != State::Authorized
            && self.packet.is_empty()
            && fragment.first() == Some(&(Command::WifiSettings as u8))
        {
            return Err(RpcError::NotAuthorized);
        }
        if self.packet.extend_from_slice(fragment).is_err() {
            self.clear_packet();
            return Err(RpcError::InvalidPacket);
        }
        if self.packet.len() < 2 {
            return Ok(None);
        }
        let expected = usize::from(self.packet[1]) + 3;
        if expected > MAX_RPC_LEN
            || (self.packet[0] == Command::WifiSettings as u8 && expected > MAX_WIFI_RPC_LEN)
            || self.packet.len() > expected
        {
            self.clear_packet();
            return Err(RpcError::InvalidPacket);
        }
        if self.packet.len() < expected {
            return Ok(None);
        }
        let result = parse_request(&self.packet);
        self.clear_packet();
        let request = result?;
        if request.requires_authorization() && state != State::Authorized {
            return Err(RpcError::NotAuthorized);
        }
        if matches!(request, Request::WifiSettings(_)) {
            self.state = State::Provisioning;
        }
        Ok(Some(request))
    }

    pub fn clear_packet(&mut self) {
        self.packet.as_mut_slice().zeroize();
        self.packet.clear();
    }
}

impl Default for Provisioner {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for Provisioner {
    fn drop(&mut self) {
        self.clear_packet();
    }
}

/// Parse a complete Wi-Fi settings RPC, independently of authorization.
pub fn parse_wifi_settings(packet: &[u8]) -> Result<Credentials, RpcError> {
    match parse_request(packet)? {
        Request::WifiSettings(credentials) => Ok(credentials),
        _ => Err(RpcError::UnknownCommand),
    }
}

/// Parse a complete checksummed BLE RPC request without applying authorization.
pub fn parse_request(packet: &[u8]) -> Result<Request, RpcError> {
    if packet.len() < 3 || packet.len() != usize::from(packet[1]) + 3 {
        return Err(RpcError::InvalidPacket);
    }
    let (checksum, content) = packet.split_last().ok_or(RpcError::InvalidPacket)?;
    if content
        .iter()
        .fold(0u8, |sum, byte| sum.wrapping_add(*byte))
        != *checksum
    {
        return Err(RpcError::InvalidPacket);
    }
    let data = &content[2..];
    match content[0] {
        1 => parse_wifi_payload(data).map(Request::WifiSettings),
        2 if data.is_empty() => Ok(Request::Identify),
        3 if data.is_empty() => Ok(Request::DeviceInfo),
        4 if data.is_empty() => Ok(Request::ScanWifi),
        5 if data.is_empty() => Ok(Request::GetHostname),
        6 if data.is_empty() => Ok(Request::GetDeviceName),
        5 | 6 => {
            let value = core::str::from_utf8(data).map_err(|_| RpcError::InvalidPacket)?;
            let mut name = String::new();
            name.push_str(value).map_err(|_| RpcError::InvalidPacket)?;
            if content[0] == 5 {
                Ok(Request::SetHostname(name))
            } else {
                Ok(Request::SetDeviceName(name))
            }
        }
        2..=4 => Err(RpcError::InvalidPacket),
        _ => Err(RpcError::UnknownCommand),
    }
}

fn parse_wifi_payload(data: &[u8]) -> Result<Credentials, RpcError> {
    let ssid_len = usize::from(*data.first().ok_or(RpcError::InvalidPacket)?);
    let ssid_end = 1 + ssid_len;
    let password_len = usize::from(*data.get(ssid_end).ok_or(RpcError::InvalidPacket)?);
    let password_start = ssid_end + 1;
    if data.len() != password_start + password_len {
        return Err(RpcError::InvalidPacket);
    }
    let ssid = core::str::from_utf8(&data[1..ssid_end]).map_err(|_| RpcError::InvalidPacket)?;
    let password =
        core::str::from_utf8(&data[password_start..]).map_err(|_| RpcError::InvalidPacket)?;
    Credentials::new(ssid, password)
}

/// Encode an RPC result into a caller-provided buffer.
pub fn encode_rpc_response<'a>(
    command: Command,
    fields: &[&str],
    output: &'a mut [u8],
) -> Result<&'a [u8], ResponseError> {
    let payload_length = fields
        .iter()
        .try_fold(0usize, |length, field| {
            length.checked_add(field.len())?.checked_add(1)
        })
        .filter(|length| *length <= u8::MAX as usize)
        .ok_or(ResponseError::PayloadTooLarge)?;
    let total_length = payload_length + 3;
    if output.len() < total_length {
        return Err(ResponseError::BufferTooSmall);
    }
    output[0] = command as u8;
    output[1] = payload_length as u8;
    let mut position = 2;
    for field in fields {
        output[position] = field.len() as u8;
        position += 1;
        output[position..position + field.len()].copy_from_slice(field.as_bytes());
        position += field.len();
    }
    output[position] = output[..position]
        .iter()
        .fold(0u8, |sum, byte| sum.wrapping_add(*byte));
    Ok(&output[..total_length])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet(ssid: &str, password: &str) -> Vec<u8, MAX_RPC_LEN> {
        let mut result = Vec::new();
        result
            .extend_from_slice(&[1, (ssid.len() + password.len() + 2) as u8, ssid.len() as u8])
            .unwrap();
        result.extend_from_slice(ssid.as_bytes()).unwrap();
        result.push(password.len() as u8).unwrap();
        result.extend_from_slice(password.as_bytes()).unwrap();
        let checksum = result.iter().fold(0u8, |sum, byte| sum.wrapping_add(*byte));
        result.push(checksum).unwrap();
        result
    }

    #[test]
    fn accepts_fragmented_packets_and_redacts_password() {
        let mut provisioning = Provisioner::new();
        provisioning.authorize(100);
        let data = packet("test network", "a longer password");
        assert_eq!(provisioning.receive(&data[..2], 101).unwrap(), None);
        assert_eq!(provisioning.receive(&data[2..20], 102).unwrap(), None);
        let credentials = provisioning.receive(&data[20..], 103).unwrap().unwrap();
        assert_eq!(credentials.ssid(), "test network");
        assert_eq!(credentials.password(), "a longer password");
        assert!(!format!("{credentials:?}").contains("a longer password"));
        assert_eq!(provisioning.state(104), State::Provisioning);
        provisioning.connection_succeeded();
        assert_eq!(provisioning.state(105), State::Provisioned);
    }

    #[test]
    fn parses_complete_wifi_settings_without_transport() {
        let data = packet("network", "password");
        let credentials = parse_wifi_settings(&data).unwrap();
        assert_eq!(credentials.ssid(), "network");
        assert_eq!(credentials.password(), "password");
        assert_eq!(
            parse_wifi_settings(&data[..data.len() - 1]),
            Err(RpcError::InvalidPacket)
        );
        assert_eq!(parse_request(&[2, 0, 2]), Ok(Request::Identify));
    }

    #[test]
    fn optional_commands_are_parsed_and_authorized_independently() {
        fn frame(id: u8, data: &[u8]) -> std::vec::Vec<u8> {
            let mut bytes = std::vec![id, data.len() as u8];
            bytes.extend_from_slice(data);
            bytes.push(bytes.iter().fold(0u8, |sum, byte| sum.wrapping_add(*byte)));
            bytes
        }
        let mut service = Provisioner::with_authorization_timeout_ms(100);
        for (id, expected) in [
            (2, Request::Identify),
            (3, Request::DeviceInfo),
            (4, Request::ScanWifi),
            (6, Request::GetDeviceName),
        ] {
            assert_eq!(
                service.receive_request(&frame(id, &[]), 0),
                Ok(Some(expected))
            );
        }
        assert_eq!(
            service.receive_request(&frame(5, &[]), 0),
            Err(RpcError::NotAuthorized)
        );
        assert_eq!(
            service.receive_request(&frame(6, b"name"), 0),
            Err(RpcError::NotAuthorized)
        );
        assert_eq!(
            service.receive_request(&frame(2, b"x"), 0),
            Err(RpcError::InvalidPacket)
        );
        assert_eq!(
            service.receive_request(&frame(7, &[]), 0),
            Err(RpcError::UnknownCommand)
        );
        assert_eq!(
            service.receive_request(&frame(6, &[0xff]), 0),
            Err(RpcError::InvalidPacket)
        );
        service.authorize(0);
        assert_eq!(
            service.receive_request(&frame(5, &[]), 1),
            Ok(Some(Request::GetHostname))
        );
        assert_eq!(
            service.receive_request(&frame(5, b"my-host"), 1),
            Ok(Some(Request::SetHostname(
                String::try_from("my-host").unwrap()
            )))
        );
        let name = frame(6, b"Relay");
        assert_eq!(service.receive_request(&name[..2], 1), Ok(None));
        assert_eq!(
            service.receive_request(&name[2..], 1),
            Ok(Some(Request::SetDeviceName(
                String::try_from("Relay").unwrap()
            )))
        );
        service.renew_authorization(90);
        assert_eq!(service.state(189), State::Authorized);
        assert_eq!(service.state(190), State::AuthorizationRequired);
    }

    #[test]
    fn encodes_device_info_in_specified_order() {
        let mut output = [0; MAX_RPC_LEN];
        let result = encode_rpc_response(
            Command::DeviceInfo,
            &["fw", "1", "c6", "relay"],
            &mut output,
        )
        .unwrap();
        assert_eq!(
            &result[..result.len() - 1],
            &[
                3, 14, 2, b'f', b'w', 1, b'1', 2, b'c', b'6', 5, b'r', b'e', b'l', b'a', b'y'
            ]
        );
        assert_eq!(
            result[result.len() - 1],
            result[..result.len() - 1]
                .iter()
                .fold(0u8, |sum, byte| sum.wrapping_add(*byte))
        );
    }

    #[test]
    fn encodes_rpc_responses_and_checks_payload_and_buffer_limits() {
        let mut output = [0; 258];
        assert_eq!(
            encode_rpc_response(Command::WifiSettings, &[], &mut output).unwrap(),
            &[1, 0, 1]
        );
        assert_eq!(
            encode_rpc_response(Command::WifiSettings, &["url", ""], &mut output).unwrap(),
            &[1, 5, 3, b'u', b'r', b'l', 0, 0x5c]
        );
        let long = "x".repeat(254);
        assert_eq!(
            encode_rpc_response(Command::WifiSettings, &[&long], &mut output)
                .unwrap()
                .len(),
            258
        );
        let too_long = "x".repeat(255);
        assert_eq!(
            encode_rpc_response(Command::WifiSettings, &[&too_long], &mut output),
            Err(ResponseError::PayloadTooLarge)
        );
        assert_eq!(
            encode_rpc_response(Command::WifiSettings, &["a"], &mut [0; 4]),
            Err(ResponseError::BufferTooSmall)
        );
    }

    #[test]
    fn requires_authorization_and_expires_at_deadline() {
        let mut provisioning = Provisioner::new();
        let data = packet("network", "");
        assert_eq!(provisioning.receive(&data, 0), Err(RpcError::NotAuthorized));
        provisioning.authorize(100);
        assert_eq!(provisioning.receive(&data[..4], 59_999), Ok(None));
        assert_eq!(
            provisioning.receive(&data[4..], 60_100),
            Err(RpcError::NotAuthorized)
        );
        assert_eq!(provisioning.state(60_100), State::AuthorizationRequired);
    }

    #[test]
    fn configurable_authorization_timeout_applies_to_retries() {
        let mut provisioning = Provisioner::with_authorization_timeout_ms(250);
        provisioning.authorize(100);
        assert_eq!(provisioning.state(349), State::Authorized);
        assert_eq!(provisioning.state(350), State::AuthorizationRequired);
        provisioning.authorize(400);
        assert!(
            provisioning
                .receive(&packet("net", ""), 401)
                .unwrap()
                .is_some()
        );
        provisioning.connection_failed(500);
        assert_eq!(provisioning.state(749), State::Authorized);
        assert_eq!(provisioning.state(750), State::AuthorizationRequired);
    }

    #[test]
    fn failure_reopens_authorization_and_accepts_a_retry() {
        let mut provisioning = Provisioner::new();
        provisioning.authorize(0);
        let data = packet("network", "password");
        assert!(provisioning.receive(&data, 1).unwrap().is_some());
        provisioning.connection_failed(60_000);
        assert_eq!(provisioning.state(119_999), State::Authorized);
        assert!(provisioning.receive(&data, 119_999).unwrap().is_some());
    }

    #[test]
    fn rejects_bad_checksum_length_and_unknown_command() {
        let mut provisioning = Provisioner::new();
        provisioning.authorize(0);
        let mut data = packet("net", "password");
        *data.last_mut().unwrap() ^= 1;
        assert_eq!(provisioning.receive(&data, 0), Err(RpcError::InvalidPacket));
        assert_eq!(
            provisioning.receive(&[1, 255], 0),
            Err(RpcError::InvalidPacket)
        );
        assert_eq!(
            provisioning.receive(&[2, 0, 2], 0),
            Err(RpcError::UnknownCommand)
        );
        assert_eq!(
            provisioning.receive(&[1, 2, 5, 0, 8], 0),
            Err(RpcError::InvalidPacket)
        );
    }

    #[test]
    fn accepts_maximum_lengths_and_rejects_bad_strings() {
        let mut provisioning = Provisioner::new();
        provisioning.authorize(0);
        let data = packet(&"s".repeat(MAX_SSID_LEN), &"p".repeat(MAX_PASSWORD_LEN));
        assert_eq!(data.len(), MAX_WIFI_RPC_LEN);
        assert!(provisioning.receive(&data, 0).unwrap().is_some());
        assert_eq!(
            Credentials::new("", "password"),
            Err(RpcError::InvalidPacket)
        );
        assert_eq!(
            Credentials::new("network", "bad\0password"),
            Err(RpcError::InvalidPacket)
        );
    }
}
