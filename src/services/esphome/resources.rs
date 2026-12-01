//! The statically allocated state of the ESPHome service.

use edge_mdns::buf::VecBufAccess;
use edge_nal_embassy::UdpBuffers;
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex as Raw, watch::Watch};
use embassy_time::{Duration, Instant};
use static_cell::ConstStaticCell;

use crate::services::Ready;

/// Home Assistant keeps one connection; the second lets it reconnect while the
/// first is still being torn down.
pub(super) const LISTENERS: usize = 2;
const SOCKET_BUFFER: usize = 1024;
/// Large enough for any mDNS message, as the UDP socket's buffers are.
pub(super) const MESSAGE_BUFFER: usize = 1472;

/// How long after the button was held a client may provision the key of the API; it matches
/// the authorization of the Wi-Fi setup.
const PROVISIONING_WINDOW: Duration = Duration::from_secs(60);

pub(super) struct Buffers {
    pub(super) receive: [u8; SOCKET_BUFFER],
    pub(super) transmit: [u8; SOCKET_BUFFER],
}

impl Buffers {
    const EMPTY: Self = Self {
        receive: [0; SOCKET_BUFFER],
        transmit: [0; SOCKET_BUFFER],
    };
}

/// Allocate one as a `static` and hand it to the `EsphomeHandle` and the task.
pub struct Resources {
    pub(super) ready: Ready,
    /// When the window for provisioning the API key closes; empty until it was first opened.
    provisioning_until: Watch<Raw, Instant, 1>,
    pub(super) listener_buffers: ConstStaticCell<[Buffers; LISTENERS]>,
    pub(super) udp_buffers: ConstStaticCell<UdpBuffers<1>>,
    pub(super) mdns_receive: VecBufAccess<Raw, MESSAGE_BUFFER>,
    pub(super) mdns_send: VecBufAccess<Raw, MESSAGE_BUFFER>,
}

impl Resources {
    pub const fn new() -> Self {
        Self {
            ready: Ready::new(),
            provisioning_until: Watch::new(),
            listener_buffers: ConstStaticCell::new([Buffers::EMPTY, Buffers::EMPTY]),
            udp_buffers: ConstStaticCell::new(UdpBuffers::new()),
            mdns_receive: VecBufAccess::new(),
            mdns_send: VecBufAccess::new(),
        }
    }

    pub(super) fn open_provisioning_window(&self) {
        self.provisioning_until
            .sender()
            .send(Instant::now() + PROVISIONING_WINDOW);
    }

    pub(super) fn provisioning_window_open(&self) -> bool {
        self.provisioning_until
            .try_get()
            .is_some_and(|until| Instant::now() < until)
    }
}
