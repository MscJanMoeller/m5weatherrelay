//! Serves the measurements to Home Assistant over the ESPHome Native API.
//!
//! Home Assistant connects to the TCP port, lists the entities once and subscribes
//! to their states, which are sent again whenever a measurement arrives and
//! periodically, as values go missing when they get stale.
//!
//! The API has no password; Noise encryption with a pre-shared key protects it.
//! A device without a key is only provisioned, and only after the button was held
//! (see `Resources::provisioning_window_open`): its sessions answer the hello and the device
//! info, list no entities, and accept the key over Noise with the well-known all-zeros
//! key. Outside that window they are disconnected as ESPHome does. Storing a key ends
//! every session made before it, so that none of them outlives the key it did not
//! prove. Only a session that knows the key may replace it; the key is cleared
//! by resetting the settings.

use embassy_futures::select::{Either3, select, select3};
use embassy_net::tcp::{Error, TcpSocket};
use embassy_time::{Duration, Instant, Timer};
use esphome_api_embedded::{Identity, Session, noise::KEY_LEN};

use super::{
    PORT,
    entities::MeasurementEntities,
    resources::{Buffers, Resources},
    service::Context,
};
use crate::log;
use crate::services::{rf::Measurements, settings::ApiKey};

/// Home Assistant pings every 20 seconds.
const IDLE_TIMEOUT: Duration = Duration::from_secs(90);
const KEEP_ALIVE: Duration = Duration::from_secs(30);
const STATE_REFRESH: Duration = Duration::from_secs(30);
const TICK: Duration = Duration::from_secs(1);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);
const RETRY_DELAY: Duration = Duration::from_secs(1);

pub(super) async fn listen(service: Context, buffers: &mut Buffers) {
    loop {
        let mut socket = TcpSocket::new(service.stack, &mut buffers.receive, &mut buffers.transmit);
        socket.set_keep_alive(Some(KEEP_ALIVE));
        socket.set_timeout(Some(IDLE_TIMEOUT));
        if let Err(error) = socket.accept(PORT).await {
            log!("API: accepting a connection failed: {:?}", error);
            Timer::after(RETRY_DELAY).await;
            continue;
        }
        if let Err(error) = serve(&mut socket, service).await {
            log!("API: connection failed: {:?}", error);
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
    };
    let mut ephemeral = [0; KEY_LEN];
    service.rng.read(&mut ephemeral);
    let key = service.settings.api_key().await;
    let mut session = match &key {
        Some(key) => Session::encrypted(&identity, *key.as_bytes(), ephemeral),
        None => Session::unprovisioned(&identity, ephemeral),
    };

    let mut feed = service.rf.measurements_changes();
    let mut measurements = feed.get().await;
    let mut heard = Instant::now();
    let mut refreshed = heard;
    loop {
        if !provisioning_allowed(key.as_ref(), service.resources) {
            session.close_provisioning();
        }
        send_pending(socket, &mut session, &measurements).await?;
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
        match select3(
            socket.read(session.receive_buffer()),
            feed.changed(),
            Timer::after(TICK),
        )
        .await
        {
            Either3::First(Ok(0)) => return Ok(()),
            Either3::First(Ok(length)) => {
                session.received(length);
                heard = Instant::now();
            }
            Either3::First(Err(error)) => return Err(error),
            Either3::Second(latest) => {
                measurements = latest;
                refreshed = Instant::now();
                session.request_states();
            }
            Either3::Third(()) => {
                if heard.elapsed() >= IDLE_TIMEOUT {
                    return Ok(());
                }
                if refreshed.elapsed() >= STATE_REFRESH {
                    refreshed = Instant::now();
                    session.request_states();
                }
            }
        }
    }
}

/// Writes every frame the session has ready.
async fn send_pending(
    socket: &mut TcpSocket<'_>,
    session: &mut Session<'_>,
    measurements: &Measurements,
) -> Result<(), Error> {
    loop {
        let entities = MeasurementEntities::new(measurements, Instant::now().as_millis());
        let Some(mut frame) = session.poll_transmit(&entities) else {
            return Ok(());
        };
        while !frame.is_empty() {
            let written = socket.write(frame).await?;
            frame = &frame[written..];
        }
    }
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
        session.key_stored(false);
        return;
    }
    let stored = service
        .settings
        .set_api_key(started_with.cloned(), ApiKey::new(key))
        .await;
    session.key_stored(stored.is_ok());
}

fn provisioning_allowed(key: Option<&ApiKey>, resources: &Resources) -> bool {
    key.is_some() || resources.provisioning_window_open()
}
