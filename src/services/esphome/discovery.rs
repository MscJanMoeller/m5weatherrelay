//! Announces the Home Assistant API as an `_esphomelib._tcp` service, so that Home
//! Assistant discovers the device and finds it by its host name.
//!
//! The announcement is made again whenever the device names or the IPv4 address change.

use core::{fmt::Write as _, net::Ipv4Addr, net::Ipv6Addr};

use edge_mdns::{
    HostAnswersMdnsHandler,
    domain::base::Ttl,
    host::{Host, Service as MdnsService, ServiceAnswers},
    io::{self, IPV4_DEFAULT_SOCKET, Mdns, MdnsIoError},
};
use edge_nal::UdpSplit;
use edge_nal_embassy::{Udp, UdpError};
use embassy_futures::select::{Either3, select3};
use embassy_net::Stack;
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, signal::Signal};
use embassy_time::{Duration, Timer};
use heapless::String;

use super::{PORT, resources::Resources, service::Context};
use crate::log_warn;
use crate::services::settings::DeviceNamesReceiver;

const SERVICE: &str = "_esphomelib";
const PROTOCOL: &str = "_tcp";
const TTL: Ttl = Ttl::from_secs(120);
const ADDRESS_POLL: Duration = Duration::from_secs(5);
const RETRY_DELAY: Duration = Duration::from_secs(5);

pub(super) async fn run(service: Context) {
    let Context {
        stack,
        rng,
        mac,
        settings,
        resources,
        ..
    } = service;
    let udp = Udp::new(stack, &*resources.udp_buffers.take());
    let mut names = settings.device_names_changes();
    // Home Assistant identifies the device by this: 12 lowercase hexadecimal digits.
    let mut mac_text = String::<12>::new();
    for byte in mac {
        write!(mac_text, "{byte:02x}").expect("a MAC address has 12 digits");
    }
    loop {
        stack.wait_config_up().await;
        if let Err(error) = respond(&udp, stack, rng, &mac_text, &mut names, resources).await {
            log_warn!("mDNS: stopped: {:?}", error);
            Timer::after(RETRY_DELAY).await;
        }
    }
}

/// Answers queries until the names or the address change, which ends it without an error.
async fn respond(
    udp: &Udp<'_>,
    stack: Stack<'_>,
    rng: esp_hal::rng::Rng,
    mac: &str,
    names: &mut DeviceNamesReceiver,
    resources: &'static Resources,
) -> Result<(), MdnsIoError<UdpError>> {
    let Some(config) = stack.config_v4() else {
        return Ok(());
    };
    let address = config.address.address();
    let mut socket = io::bind(udp, IPV4_DEFAULT_SOCKET, Some(address), None).await?;
    let (receive, send) = socket.split();
    // The names are the only answers that change, and then the handler is rebuilt.
    let announce = Signal::<CriticalSectionRawMutex, ()>::new();
    let mdns = Mdns::new(
        Some(address),
        None,
        receive,
        send,
        &resources.mdns_receive,
        &resources.mdns_send,
        rng,
        &announce,
    );
    let mut current = names.get().await;
    loop {
        let host = Host {
            hostname: current.hostname(),
            ipv4: address,
            ipv6: Ipv6Addr::UNSPECIFIED,
            ttl: TTL,
        };
        let properties = [
            ("mac", mac),
            ("friendly_name", current.device_name()),
            ("version", env!("CARGO_PKG_VERSION")),
            ("platform", "ESP32"),
            ("network", "wifi"),
        ];
        let service = MdnsService {
            name: current.hostname(),
            priority: 0,
            weight: 0,
            service: SERVICE,
            protocol: PROTOCOL,
            port: PORT,
            service_subtypes: &[],
            txt_kvs: &properties,
        };
        let handler = HostAnswersMdnsHandler::new(ServiceAnswers::new(&host, &service));
        match select3(
            mdns.run(handler),
            names.changed(),
            address_changed(stack, address),
        )
        .await
        {
            Either3::First(result) => return result,
            Either3::Second(next) => current = next,
            Either3::Third(()) => return Ok(()),
        }
    }
}

async fn address_changed(stack: Stack<'_>, address: Ipv4Addr) {
    while stack
        .config_v4()
        .is_some_and(|config| config.address.address() == address)
    {
        Timer::after(ADDRESS_POLL).await;
    }
}
