//! Serves the relay to Home Assistant over the ESPHome Native API.
//!
//! Home Assistant connects to the TCP port, lists the entities once and subscribes
//! to their states, which are sent again whenever a measurement arrives and
//! periodically, as values go missing when they get stale. It also asks the client for its
//! time, which sets the wall clock, and may change the settings the relay offers as entities,
//! and subscribe to its log. A change of the names ends the session, so that the client
//! learns them again.
//!
//! The API has no password; Noise encryption with a pre-shared key protects it.
//! A device without a key is only provisioned, and only after the button was held
//! (see `Resources::provisioning_window_open`): its sessions answer the hello and the device
//! info, list no entities, and accept the key over Noise with the well-known all-zeros
//! key. Outside that window they are disconnected as ESPHome does. Storing a key ends
//! every session made before it, so that none of them outlives the key it did not
//! prove. Only a session that knows the key may replace it; the key is cleared
//! by resetting the settings.

use embassy_futures::select::{Either4, select, select4};
use embassy_net::tcp::{Error, TcpSocket};
use embassy_time::{Duration, Instant, Timer};
use esphome_api_embedded::{Command, Identity, KEY_LEN, LogLevel, Session};

use super::{
    PORT,
    entities::{Change, RelayEntities},
    resources::{Buffers, Resources},
    service::Context,
    wizard::WIZARD,
};
use crate::platform::crash::Report;
use crate::platform::log::{self as history, Level, Line, Next};
use crate::services::{
    rf::{Measurements, sensor_identity},
    settings::{ApiKey, DeviceNames, HomeSensor},
};
use crate::{log, log_warn};

/// Home Assistant pings only a silent device, so the relay, which keeps sending states, pings a
/// client that has been quiet this long.
const PING_AFTER: Duration = Duration::from_secs(30);
/// A client that stays quiet this long is gone.
const IDLE_TIMEOUT: Duration = Duration::from_secs(90);
const KEEP_ALIVE: Duration = Duration::from_secs(30);
const STATE_REFRESH: Duration = Duration::from_secs(30);
/// How often a connected client is asked for its time again, so that the clock follows the
/// client's and does not drift with the device's.
const TIME_REFRESH: Duration = Duration::from_secs(15 * 60);
const TICK: Duration = Duration::from_secs(1);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);
const RETRY_DELAY: Duration = Duration::from_secs(1);

pub(super) async fn listen(service: Context, buffers: &mut Buffers) {
    loop {
        let mut socket = TcpSocket::new(service.stack, &mut buffers.receive, &mut buffers.transmit);
        socket.set_keep_alive(Some(KEEP_ALIVE));
        socket.set_timeout(Some(IDLE_TIMEOUT));
        if let Err(error) = socket.accept(PORT).await {
            log_warn!("API: accepting a connection failed: {:?}", error);
            Timer::after(RETRY_DELAY).await;
            continue;
        }
        match serve(&mut socket, service).await {
            Ok(()) => log!("API: the connection ended"),
            Err(error) => log_warn!("API: connection failed: {:?}", error),
        }
        socket.close();
        // Lets the last frame and the closing handshake out before the socket goes away.
        let _ = select(socket.flush(), Timer::after(CLOSE_TIMEOUT)).await;
    }
}

async fn serve(socket: &mut TcpSocket<'_>, service: Context) -> Result<(), Error> {
    let names = service.settings.device_names().await;
    let identity = Identity {
        name: names.hostname(),
        friendly_name: names.device_name(),
        mac: service.mac,
        manufacturer: "M5Stack",
        model: "Unit C6L",
        version: env!("CARGO_PKG_VERSION"),
        wizard: WIZARD,
    };
    let mut ephemeral = [0; KEY_LEN];
    service.rng.read(&mut ephemeral);
    let key = service.settings.api_key().await;
    let state = if key.is_some() {
        "key set"
    } else {
        "no key yet"
    };
    match socket.remote_endpoint() {
        Some(peer) => log!("API: {} connected ({})", peer, state),
        None => log!("API: a client connected ({})", state),
    }
    let mut session = match &key {
        Some(key) => Session::encrypted(&identity, *key.as_bytes(), ephemeral),
        None => Session::unprovisioned(&identity, ephemeral),
    };

    let mut feed = service.rf.measurements_changes();
    let mut measurements = feed.get().await;
    let mut recent = history::follow();
    let mut cursor = None;
    let mut line = Line::EMPTY;
    let mut heard = Instant::now();
    let mut pinged = false;
    let mut refreshed = heard;
    let mut time_asked = heard;
    session.request_time();
    loop {
        if !provisioning_allowed(key.as_ref(), service.resources) {
            session.close_provisioning();
        }
        let current = service
            .settings
            .try_device_names()
            .unwrap_or_else(|| names.clone());
        send_pending(socket, &mut session, service, &measurements, &current).await?;
        // The client learned the names when it connected; it reconnects to learn the new ones.
        if current != names {
            return Ok(());
        }
        forward_logs(socket, &mut session, &mut cursor, &mut line, service.report).await?;
        if let Some(command) = session.take_command() {
            let entities = relay_entities(service, &measurements, &current);
            apply(service, &entities, &command).await;
            session.request_states();
            continue;
        }
        if let Some(unix_seconds) = session.take_time() {
            service.clock.set_unix_seconds(u64::from(unix_seconds));
            log!("API: the client's time is {} (Unix)", unix_seconds);
            // The "Last seen" states have been unavailable until now.
            session.request_states();
        }
        // The session that stored a key ends here too, once it has its answer.
        if service.settings.api_key().await != key {
            return Ok(());
        }
        if let Some(new_key) = session.take_key_update() {
            store_key(&mut session, key.as_ref(), service, new_key).await;
            continue;
        }
        if session.is_closed() {
            return Ok(());
        }
        match select4(
            socket.read(session.receive_buffer()),
            feed.changed(),
            recent.changed(),
            Timer::after(TICK),
        )
        .await
        {
            Either4::First(Ok(0)) => return Ok(()),
            Either4::First(Ok(length)) => {
                session.received(length);
                heard = Instant::now();
                pinged = false;
            }
            Either4::First(Err(error)) => return Err(error),
            Either4::Second(latest) => {
                measurements = latest;
                refreshed = Instant::now();
                session.request_states();
            }
            // The lines are forwarded at the top of the loop.
            Either4::Third(_) => {}
            Either4::Fourth(()) => {
                if heard.elapsed() >= IDLE_TIMEOUT {
                    return Ok(());
                }
                if !pinged && heard.elapsed() >= PING_AFTER {
                    pinged = true;
                    session.request_ping();
                }
                if refreshed.elapsed() >= STATE_REFRESH {
                    refreshed = Instant::now();
                    session.request_states();
                }
                if time_asked.elapsed() >= TIME_REFRESH {
                    time_asked = Instant::now();
                    session.request_time();
                }
            }
        }
    }
}

fn relay_entities<'a>(
    service: Context,
    measurements: &'a Measurements,
    names: &'a DeviceNames,
) -> RelayEntities<'a> {
    RelayEntities {
        measurements,
        names,
        clock: service.clock.wall_clock(),
        now_ms: Instant::now().as_millis(),
        wifi_dbm: service.wifi.signal_dbm(),
        address: service
            .stack
            .config_v4()
            .map(|config| config.address.address()),
        last_restart: &service.report.summary,
    }
}

/// Writes every frame the session has ready.
async fn send_pending(
    socket: &mut TcpSocket<'_>,
    session: &mut Session<'_>,
    service: Context,
    measurements: &Measurements,
    names: &DeviceNames,
) -> Result<(), Error> {
    loop {
        let entities = relay_entities(service, measurements, names);
        let Some(frame) = session.poll_transmit(&entities) else {
            return Ok(());
        };
        write_all(socket, frame).await?;
    }
}

/// Follows a client's wish to change a setting, if it is a valid one. The settings service
/// stores it and the services concerned follow; the client sees the outcome in the states.
async fn apply(service: Context, entities: &RelayEntities<'_>, command: &Command) {
    match entities.interpret(command) {
        Ok(Change::HomeSensor(sensor)) => {
            let chosen = match sensor {
                None => Some(HomeSensor(None)),
                Some(id) => sensor_identity(id).map(|id| HomeSensor(Some(id))),
            };
            let Some(chosen) = chosen else {
                log_warn!("API: the home sensor cannot be stored");
                return;
            };
            // Compared with the stored choice, as an adopted home sensor is not stored yet.
            if service.settings.home_sensor().await.as_ref() == Some(&chosen) {
                return;
            }
            match service.settings.set_home_sensor(chosen).await {
                Ok(()) => log!("API: the home sensor was changed by the client"),
                Err(error) => log_warn!("API: the home sensor was not stored: {:?}", error),
            }
        }
        Ok(Change::Names(new)) if new == *entities.names => {}
        Ok(Change::Names(new)) => match service.settings.set_device_names(new).await {
            Ok(()) => log!("API: the names were changed by the client"),
            Err(error) => log_warn!("API: the names were not stored: {:?}", error),
        },
        Ok(Change::CleanUpOldSensors) => {
            log!("API: the client cleans up old sensors");
            service.rf.clean_up_old_sensors();
        }
        Ok(Change::Restart) => {
            log!("API: the client restarts the relay");
            esp_hal::system::software_reset();
        }
        Err(refusal) => log_warn!("API: a command was refused: {:?}", refusal),
    }
}

async fn write_all(socket: &mut TcpSocket<'_>, mut frame: &[u8]) -> Result<(), Error> {
    while !frame.is_empty() {
        let written = socket.write(frame).await?;
        frame = &frame[written..];
    }
    Ok(())
}

/// Forwards the log lines the client subscribed to, once the session has nothing else to send.
///
/// A new subscription first gets the last crash, which happened before anyone could subscribe,
/// and then the lines logged from now on. A client that reads too slowly to keep up is told how
/// many lines it missed.
async fn forward_logs(
    socket: &mut TcpSocket<'_>,
    session: &mut Session<'_>,
    cursor: &mut Option<u64>,
    line: &mut Line,
    report: &Report,
) -> Result<(), Error> {
    if session.log_level() == LogLevel::None {
        *cursor = None;
        return Ok(());
    }
    let cursor = match cursor {
        Some(cursor) => cursor,
        None => {
            for detail in &report.details {
                send_line(socket, session, detail).await?;
            }
            cursor.insert(history::head())
        }
    };
    loop {
        match history::next(cursor, line) {
            None => return Ok(()),
            Some(Next::Lost(count)) => {
                *line = Line::new(Level::Warn, format_args!("{count} log lines were dropped"));
            }
            Some(Next::Line) => {}
        }
        send_line(socket, session, line).await?;
    }
}

/// Writes a log line if the client asked for lines of its level.
async fn send_line(
    socket: &mut TcpSocket<'_>,
    session: &mut Session<'_>,
    line: &Line,
) -> Result<(), Error> {
    let level = match line.level {
        Level::Error => LogLevel::Error,
        Level::Warn => LogLevel::Warn,
        Level::Info => LogLevel::Info,
    };
    if let Some(frame) = session.log_frame(level, line.text.as_bytes()) {
        write_all(socket, frame).await?;
    }
    Ok(())
}

/// Hands a key from a client to the settings service and tells the session how it went.
///
/// `started_with` is the key the session was made with. A key is only taken from a session
/// that proved the current key, or from an unprovisioned one while the button window is open;
/// the settings service rejects the key if the current one is no longer `started_with`.
async fn store_key(
    session: &mut Session<'_>,
    started_with: Option<&ApiKey>,
    service: Context,
    key: [u8; KEY_LEN],
) {
    if !provisioning_allowed(started_with, service.resources) {
        log_warn!("API: a key was refused, as the provisioning window is closed");
        session.key_stored(false);
        return;
    }
    let stored = service
        .settings
        .set_api_key(started_with.cloned(), ApiKey::new(key))
        .await;
    match &stored {
        Ok(()) => log!("API: a new key was stored"),
        Err(error) => log_warn!("API: a new key was not stored: {:?}", error),
    }
    session.key_stored(stored.is_ok());
}

fn provisioning_allowed(key: Option<&ApiKey>, resources: &Resources) -> bool {
    key.is_some() || resources.provisioning_window_open()
}
