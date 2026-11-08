//! Improv BLE service built on `trouble-host`.
//!
//! The application supplies the controller, identity, authorization events,
//! credential processing and status reporting. This service does not enable
//! BLE pairing or link encryption.

use core::{
    fmt::{Debug, Write},
    future::Future,
};

use embassy_futures::{
    join::join,
    select::{Either, Either3, select, select3},
};
use embassy_time::{Duration, Instant, Timer};
use trouble_host::prelude::*;

use crate::{
    Command, Credentials, MAX_RPC_LEN, Provisioner, Request, RpcError, State, encode_rpc_response,
};
use heapless::{String, Vec};

#[cfg(test)]
mod tests;

pub use trouble_host::prelude::{Address, BluetoothUuid16, ExternalController, appearance};

pub const CAPABILITY_IDENTIFY: u8 = 1;
pub const CAPABILITY_DEVICE_INFO: u8 = 2;
pub const CAPABILITY_SCAN: u8 = 4;
pub const CAPABILITY_HOSTNAME: u8 = 8;
pub const MAX_SCAN_NETWORKS: usize = 32;

#[derive(Debug, Clone)]
pub struct Network {
    pub ssid: String<32>,
    pub rssi: i8,
    pub authentication: &'static str,
}

pub type Networks = Vec<Network, MAX_SCAN_NETWORKS>;

#[derive(Clone, Copy)]
pub enum NameKind {
    Hostname,
    DeviceName,
}

/// Non-secret lifecycle events useful when diagnosing BLE discovery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Diagnostic {
    ServiceInitialized {
        capabilities: u8,
        name_len: usize,
    },
    HostStarting,
    AdvertisingStarting {
        state: State,
    },
    AdvertisingStarted {
        state: State,
    },
    AdvertisingPending {
        state: State,
    },
    AuthorizationReceived,
    ClientConnected,
    ClientDisconnected,
    ScanRequested,
    ScanResponse {
        available: usize,
        included: usize,
        bytes: usize,
        att_mtu: u16,
        notifications_enabled: bool,
    },
    ScanResponseTooLarge {
        available: usize,
        att_mtu: u16,
    },
}

/// Application services used by the BLE provisioning task.
///
/// The service may consume a stale outcome when starting a new session or
/// accepting new credentials. The handler must not deliver an earlier
/// request's outcome after accepting a later request. Do not log or persist
/// credentials unless the application's security policy permits it.
pub trait Handler {
    fn is_connected(&self) -> bool;

    /// Must be cancellation-safe: the BLE task may drop and recreate this future.
    fn wait_for_authorization(&self) -> impl Future<Output = ()>;

    /// Submit credentials without blocking. Errors are reported to the client.
    fn submit_credentials(&self, credentials: Credentials) -> Result<(), RpcError>;

    /// Take the result of a submitted credential request, if available.
    fn take_outcome(&self) -> Option<Result<(), RpcError>>;

    /// Return the supported capability bits; keep this value constant while running.
    fn capabilities(&self) -> u8;
    fn identify(&self) -> Result<(), RpcError>;
    /// Return firmware name, firmware version and hardware identifier, in that order.
    fn device_info(&self) -> (&'static str, &'static str, &'static str);
    fn hostname(&self) -> String<255>;
    /// Return the current name, at most 22 bytes for BLE advertisements.
    fn device_name(&self) -> String<255>;
    /// Return discovered networks. The service sorts and limits the response by RSSI.
    fn scan(&self) -> impl Future<Output = Result<Networks, RpcError>>;
    /// Validate, apply and persist a name, or report a protocol error.
    fn set_name(&self, kind: NameKind, value: &str) -> impl Future<Output = Result<(), RpcError>>;

    fn state_changed(&self, state: State);
    fn report_error(&self, context: &'static str, error: &dyn Debug);

    /// Observe lifecycle events without receiving credentials or packet contents.
    fn diagnostic(&self, _event: Diagnostic) {}
}

/// BLE identity and authorization timeout supplied by the application.
pub struct Config<'a> {
    pub random_address: Address,
    pub name: &'a str,
    pub appearance: &'a BluetoothUuid16,
    pub authorization_timeout_ms: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum InitError {
    InvalidAddress,
    NameTooLong,
    Gatt(&'static str),
}

fn validate_config(config: &Config<'_>) -> Result<(), InitError> {
    if config.random_address.kind != AddrKind::RANDOM {
        return Err(InitError::InvalidAddress);
    }
    if config.name.len() > 22 {
        return Err(InitError::NameTooLong);
    }
    Ok(())
}

const SERVICE_UUID: [[u8; 16]; 1] = [[
    0x00, 0x80, 0x26, 0x78, 0x74, 0x27, 0x63, 0x46, 0x72, 0x22, 0x28, 0x62, 0x68, 0x77, 0x46, 0x00,
]];

#[derive(Debug)]
struct AdvertisementTooSmall;

fn encode_advertisement(
    state: State,
    capabilities: u8,
    output: &mut [u8],
) -> Result<usize, AdvertisementTooSmall> {
    let service_data = [state as u8, capabilities, 0, 0, 0, 0];
    AdStructure::encode_slice(
        &[
            AdStructure::Flags(LE_GENERAL_DISCOVERABLE | BR_EDR_NOT_SUPPORTED),
            AdStructure::CompleteServiceUuids128(&SERVICE_UUID),
            AdStructure::ServiceData16 {
                uuid: [0x77, 0x46],
                data: &service_data,
            },
        ],
        output,
    )
    .map_err(|_| AdvertisementTooSmall)
}

#[gatt_server]
struct Server {
    improv: Improv,
}

#[gatt_service(uuid = "00467768-6228-2272-4663-277478268000")]
struct Improv {
    #[characteristic(uuid = "00467768-6228-2272-4663-277478268001", read, notify, value = 1)]
    state: u8,
    #[characteristic(uuid = "00467768-6228-2272-4663-277478268002", read, notify, value = 0)]
    error: u8,
    #[characteristic(
        uuid = "00467768-6228-2272-4663-277478268003",
        write,
        write_without_response
    )]
    command: (),
    #[characteristic(uuid = "00467768-6228-2272-4663-277478268004", read, notify)]
    result: Vec<u8, MAX_RPC_LEN>,
    #[characteristic(uuid = "00467768-6228-2272-4663-277478268005", read, value = 0)]
    capabilities: u8,
}

/// Run one Improv service until initialization fails or the future is dropped.
///
/// The underlying GATT table uses static storage and must only be initialized
/// once per boot. Runtime BLE errors are reported through [`Handler`].
pub async fn run<C: Controller, H: Handler>(
    controller: C,
    config: Config<'_>,
    handler: &H,
) -> Result<(), InitError>
where
    C::Error: Debug,
{
    validate_config(&config)?;
    let mut resources: HostResources<_, DefaultPacketPool, 1, 2> = HostResources::new();
    let stack = trouble_host::new(controller, &mut resources)
        .set_random_address(config.random_address)
        .build();
    let mut runner = stack.runner();
    let mut peripheral = stack.peripheral();
    let server = Server::new_with_config(GapConfig::Peripheral(PeripheralConfig {
        name: config.name,
        appearance: config.appearance,
    }))
    .map_err(InitError::Gatt)?;
    server
        .set(&server.improv.capabilities, &handler.capabilities())
        .map_err(|_| InitError::Gatt("invalid capabilities"))?;
    let mut provisioner =
        Provisioner::with_authorization_timeout_ms(config.authorization_timeout_ms);
    handler.diagnostic(Diagnostic::ServiceInitialized {
        capabilities: handler.capabilities(),
        name_len: config.name.len(),
    });

    join(
        async {
            loop {
                handler.diagnostic(Diagnostic::HostStarting);
                if let Err(error) = runner.run().await {
                    handler.report_error("host", &error);
                    Timer::after(Duration::from_secs(1)).await;
                }
            }
        },
        async {
            let mut manual_setup = false;
            let mut diagnostics = AdvertisingDiagnostics::new();
            loop {
                if manual_setup
                    && handler.is_connected()
                    && provisioner.state(Instant::now().as_millis()) == State::AuthorizationRequired
                {
                    manual_setup = false;
                }
                if handler.is_connected() && !manual_setup {
                    handler.state_changed(State::AuthorizationRequired);
                    match select(handler.wait_for_authorization(), Timer::after_secs(1)).await {
                        Either::First(()) => {
                            handler.diagnostic(Diagnostic::AuthorizationReceived);
                            handler.take_outcome();
                            provisioner.reset();
                            provisioner.authorize(Instant::now().as_millis());
                            manual_setup = true;
                        }
                        Either::Second(()) => continue,
                    }
                }
                let state = provisioner.state(Instant::now().as_millis());
                if state == State::Provisioned {
                    provisioner.reset();
                }
                let state = provisioner.state(Instant::now().as_millis());
                handler.state_changed(state);
                let mut advertisement = [0; 31];
                let len = encode_advertisement(state, handler.capabilities(), &mut advertisement)
                    .expect("Improv advertisement does not fit");
                let mut scan_response = [0; 31];
                let name = handler.device_name();
                if name.len() > 22 {
                    handler.report_error("advertising name", &InitError::NameTooLong);
                    Timer::after(Duration::from_secs(2)).await;
                    continue;
                }
                let scan_len = AdStructure::encode_slice(
                    &[AdStructure::CompleteLocalName(name.as_bytes())],
                    &mut scan_response,
                )
                .expect("BLE name does not fit");
                let report_start = diagnostics.should_report(state);
                if report_start {
                    handler.diagnostic(Diagnostic::AdvertisingStarting { state });
                }
                let (advertising_result, was_pending) = {
                    let parameters = Default::default();
                    let advertising = peripheral.advertise(
                        &parameters,
                        Advertisement::ConnectableScannableUndirected {
                            adv_data: &advertisement[..len],
                            scan_data: &scan_response[..scan_len],
                        },
                    );
                    monitor_advertising(advertising, Duration::from_secs(5), || {
                        handler.diagnostic(Diagnostic::AdvertisingPending { state });
                    })
                    .await
                };
                let advertiser = match advertising_result {
                    Ok(advertiser) => {
                        if report_start || was_pending {
                            handler.diagnostic(Diagnostic::AdvertisingStarted { state });
                        }
                        advertiser
                    }
                    Err(error) => {
                        handler.report_error("advertising", &error);
                        Timer::after(Duration::from_secs(2)).await;
                        continue;
                    }
                };
                match select3(
                    advertiser.accept(),
                    handler.wait_for_authorization(),
                    Timer::after_secs(1),
                )
                .await
                {
                    Either3::First(Ok(connection)) => {
                        handler.diagnostic(Diagnostic::ClientConnected);
                        match connection.with_attribute_server(&server) {
                            Ok(connection) => {
                                if let Err(error) =
                                    session(&server, &connection, &mut provisioner, handler).await
                                {
                                    handler.report_error("provisioning session", &error);
                                }
                            }
                            Err(error) => handler.report_error("GATT connection", &error),
                        }
                        manual_setup = false;
                    }
                    Either3::First(Err(error)) => handler.report_error("accept", &error),
                    Either3::Second(()) => {
                        handler.diagnostic(Diagnostic::AuthorizationReceived);
                        provisioner.authorize(Instant::now().as_millis());
                        manual_setup = true;
                    }
                    Either3::Third(()) => {
                        if let Some(outcome) = handler.take_outcome() {
                            apply_outcome(&mut provisioner, outcome, Instant::now().as_millis());
                        }
                        if handler.is_connected() && !manual_setup {
                            provisioner.reset();
                        }
                    }
                }
            }
        },
    )
    .await;
    Ok(())
}

async fn monitor_advertising<F: Future>(
    advertising: F,
    interval: Duration,
    mut on_pending: impl FnMut(),
) -> (F::Output, bool) {
    let mut advertising = core::pin::pin!(advertising);
    match select(advertising.as_mut(), Timer::after(interval)).await {
        Either::First(result) => (result, false),
        Either::Second(()) => {
            on_pending();
            (advertising.await, true)
        }
    }
}

struct AdvertisingDiagnostics {
    last_state: Option<State>,
}

impl AdvertisingDiagnostics {
    const fn new() -> Self {
        Self { last_state: None }
    }

    fn should_report(&mut self, state: State) -> bool {
        if self.last_state != Some(state) {
            self.last_state = Some(state);
            true
        } else {
            false
        }
    }
}

fn apply_outcome(
    provisioner: &mut Provisioner,
    outcome: Result<(), RpcError>,
    now_ms: u64,
) -> bool {
    if provisioner.state(now_ms) != State::Provisioning {
        return false;
    }
    match outcome {
        Ok(()) => provisioner.connection_succeeded(),
        Err(_) => provisioner.connection_failed(now_ms),
    }
    true
}

async fn session<P: PacketPool, H: Handler>(
    server: &Server<'_>,
    connection: &GattConnection<'_, '_, P>,
    provisioner: &mut Provisioner,
    handler: &H,
) -> Result<(), Error> {
    let state = &server.improv.state;
    let error = &server.improv.error;
    connection.set(
        state,
        &(provisioner.state(Instant::now().as_millis()) as u8),
    )?;
    connection.set(error, &0)?;
    loop {
        let before = connection.get(state)?;
        match select3(
            connection.next(),
            handler.wait_for_authorization(),
            Timer::after_millis(200),
        )
        .await
        {
            Either3::First(GattConnectionEvent::Disconnected { .. }) => {
                handler.diagnostic(Diagnostic::ClientDisconnected);
                provisioner.clear_packet();
                return Ok(());
            }
            Either3::First(GattConnectionEvent::Gatt { event }) => match event {
                GattEvent::Write(write) if write.handle() == server.improv.command.handle => {
                    let parsed = write.with_data(|offset, data| {
                        if offset == 0 {
                            provisioner.receive_request(data, Instant::now().as_millis())
                        } else {
                            Err(RpcError::InvalidPacket)
                        }
                    });
                    write.accept_unprocessed()?.send().await;
                    let report = match parsed {
                        Ok(Some(request)) => {
                            error.notify(connection, &0, true).await?;
                            handle_request(server, connection, provisioner, handler, request)
                                .await?
                        }
                        Ok(None) => None,
                        Err(err) => Some(err),
                    };
                    if let Some(err) = report {
                        error.notify(connection, &(err as u8), true).await?;
                    }
                }
                other => other.accept()?.send().await,
            },
            Either3::First(_) => {}
            Either3::Second(()) => {
                handler.diagnostic(Diagnostic::AuthorizationReceived);
                provisioner.authorize(Instant::now().as_millis());
                error.notify(connection, &0, true).await?;
            }
            Either3::Third(()) => {
                if let Some(outcome) = handler.take_outcome() {
                    if !apply_outcome(provisioner, outcome, Instant::now().as_millis()) {
                        continue;
                    }
                    match outcome {
                        Ok(()) => {
                            let mut result = [0; 3];
                            encode_rpc_response(Command::WifiSettings, &[], &mut result)
                                .expect("empty Improv response fits");
                            server
                                .improv
                                .result
                                .notify_raw(connection, &result, true)
                                .await?;
                        }

                        Err(err) => {
                            error.notify(connection, &(err as u8), true).await?;
                        }
                    }
                }
            }
        }
        let after = provisioner.state(Instant::now().as_millis());
        handler.state_changed(after);
        if after as u8 != before {
            state.notify(connection, &(after as u8), true).await?;
        }

        if after == State::Provisioned {
            Timer::after_millis(500).await;
            connection.raw().disconnect();
            return Ok(());
        }
    }
}

#[derive(Debug)]
struct ResponseTooLong;

#[derive(Debug)]
struct ScanTruncated;

async fn send_result<P: PacketPool, H: Handler>(
    server: &Server<'_>,
    connection: &GattConnection<'_, '_, P>,
    handler: &H,
    result: &[u8],
) -> Result<Option<RpcError>, Error> {
    if result.len() > usize::from(connection.raw().att_mtu()).saturating_sub(3) {
        handler.report_error("RPC result exceeds negotiated BLE MTU", &ResponseTooLong);
        return Ok(Some(RpcError::Unknown));
    }
    server
        .improv
        .result
        .notify_raw(connection, result, true)
        .await?;
    Ok(None)
}

async fn handle_request<P: PacketPool, H: Handler>(
    server: &Server<'_>,
    connection: &GattConnection<'_, '_, P>,
    provisioner: &mut Provisioner,
    handler: &H,
    request: Request,
) -> Result<Option<RpcError>, Error> {
    let capabilities = handler.capabilities();
    let mut buffer = [0; MAX_RPC_LEN];
    match request {
        Request::WifiSettings(credentials) => {
            handler.take_outcome();
            if let Err(err) = handler.submit_credentials(credentials) {
                provisioner.connection_failed(Instant::now().as_millis());
                return Ok(Some(err));
            }
            return Ok(None);
        }
        Request::Identify if capabilities & CAPABILITY_IDENTIFY != 0 => {
            return Ok(handler.identify().err());
        }
        Request::DeviceInfo if capabilities & CAPABILITY_DEVICE_INFO != 0 => {
            let (firmware, version, hardware) = handler.device_info();
            let name = handler.device_name();
            let result = encode_rpc_response(
                Command::DeviceInfo,
                &[firmware, version, hardware, name.as_str()],
                &mut buffer,
            );
            match result {
                Ok(result) => return send_result(server, connection, handler, result).await,
                Err(_) => return Ok(Some(RpcError::Unknown)),
            }
        }
        Request::ScanWifi if capabilities & CAPABILITY_SCAN != 0 => {
            handler.diagnostic(Diagnostic::ScanRequested);
            let mut networks = match handler.scan().await {
                Ok(networks) => networks,
                Err(error) => return Ok(Some(error)),
            };
            networks
                .as_mut_slice()
                .sort_unstable_by(|a, b| b.rssi.cmp(&a.rssi));
            let att_mtu = connection.raw().att_mtu();
            let limit = usize::from(att_mtu).saturating_sub(3).min(MAX_RPC_LEN);
            let (length, included, truncated) = match encode_networks(&networks, limit, &mut buffer)
            {
                Some(result) => result,
                None => {
                    handler.diagnostic(Diagnostic::ScanResponseTooLarge {
                        available: networks.len(),
                        att_mtu,
                    });
                    handler
                        .report_error("scan result exceeds negotiated BLE MTU", &ResponseTooLong);
                    return Ok(Some(RpcError::Unknown));
                }
            };
            if truncated {
                handler.report_error("scan results truncated to fit BLE response", &ScanTruncated);
            }
            let notifications_enabled = server.improv.result.should_notify(connection);
            let result = send_result(server, connection, handler, &buffer[..length]).await?;
            if result.is_none() {
                handler.diagnostic(Diagnostic::ScanResponse {
                    available: networks.len(),
                    included,
                    bytes: length,
                    att_mtu,
                    notifications_enabled,
                });
            }
            return Ok(result);
        }
        Request::GetHostname if capabilities & CAPABILITY_HOSTNAME != 0 => {
            let name = handler.hostname();
            return match encode_rpc_response(Command::Hostname, &[name.as_str()], &mut buffer) {
                Ok(result) => send_result(server, connection, handler, result).await,
                Err(_) => Ok(Some(RpcError::Unknown)),
            };
        }
        Request::GetDeviceName if capabilities & CAPABILITY_HOSTNAME != 0 => {
            let name = handler.device_name();
            return match encode_rpc_response(Command::DeviceName, &[name.as_str()], &mut buffer) {
                Ok(result) => send_result(server, connection, handler, result).await,
                Err(_) => Ok(Some(RpcError::Unknown)),
            };
        }
        Request::SetHostname(name) if capabilities & CAPABILITY_HOSTNAME != 0 => {
            let result = encode_rpc_response(Command::Hostname, &[name.as_str()], &mut buffer);
            let Ok(result) = result else {
                return Ok(Some(RpcError::Unknown));
            };
            if result.len() > usize::from(connection.raw().att_mtu()).saturating_sub(3) {
                handler.report_error("RPC result exceeds negotiated BLE MTU", &ResponseTooLong);
                return Ok(Some(RpcError::Unknown));
            }
            if let Err(error) = handler.set_name(NameKind::Hostname, &name).await {
                return Ok(Some(error));
            }
            provisioner.renew_authorization(Instant::now().as_millis());
            return send_result(server, connection, handler, result).await;
        }
        Request::SetDeviceName(name) if capabilities & CAPABILITY_HOSTNAME != 0 => {
            let result = encode_rpc_response(Command::DeviceName, &[name.as_str()], &mut buffer);
            let Ok(result) = result else {
                return Ok(Some(RpcError::Unknown));
            };
            if result.len() > usize::from(connection.raw().att_mtu()).saturating_sub(3) {
                handler.report_error("RPC result exceeds negotiated BLE MTU", &ResponseTooLong);
                return Ok(Some(RpcError::Unknown));
            }
            if let Err(error) = handler.set_name(NameKind::DeviceName, &name).await {
                return Ok(Some(error));
            }
            provisioner.renew_authorization(Instant::now().as_millis());
            return send_result(server, connection, handler, result).await;
        }
        _ => return Ok(Some(RpcError::UnknownCommand)),
    };
}

fn encode_networks(
    networks: &Networks,
    limit: usize,
    output: &mut [u8; MAX_RPC_LEN],
) -> Option<(usize, usize, bool)> {
    if limit < 3 {
        return None;
    }
    output[0] = Command::ScanWifi as u8;
    let mut position = 2;
    let mut included = 0;
    let mut truncated = false;
    for network in networks {
        let mut rssi = String::<4>::new();
        write!(&mut rssi, "{}", network.rssi).ok()?;
        let fields = [network.ssid.as_str(), rssi.as_str(), network.authentication];
        let required = fields.iter().map(|field| field.len() + 1).sum::<usize>();
        if position + required + 1 > limit || position + required > 257 {
            truncated = true;
            continue;
        }
        for field in fields {
            output[position] = field.len() as u8;
            position += 1;
            output[position..position + field.len()].copy_from_slice(field.as_bytes());
            position += field.len();
        }
        included += 1;
    }
    if included == 0 && !networks.is_empty() {
        return None;
    }
    output[1] = (position - 2) as u8;
    output[position] = output[..position]
        .iter()
        .fold(0u8, |sum, byte| sum.wrapping_add(*byte));
    Some((position + 1, included, truncated))
}
