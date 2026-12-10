//! The statically allocated communication primitives of the Wi-Fi service.

use core::cell::Cell;

use embassy_sync::{
    blocking_mutex::{Mutex, raw::CriticalSectionRawMutex as Raw},
    channel::Channel,
    signal::Signal,
    watch::Watch,
};

use super::messages::{AccessPoints, ScanError, SubmissionOutcome};
use crate::services::{Call, Ready, settings::WifiCredentials};

/// Readers of the link state: the front panel and one spare.
pub const LINK_READERS: usize = 2;

/// Allocate one as a `static` and hand it to the `WifiHandle` and the task.
pub struct Resources {
    pub(super) ready: Ready,
    /// Main starts the service with the credentials loaded from storage.
    pub(super) start: Signal<Raw, Option<WifiCredentials>>,
    /// Whether the device is connected and holds an IPv4 configuration.
    pub(super) link: Watch<Raw, bool, LINK_READERS>,
    /// The signal strength in dBm, refreshed while connected. A reading, not an event, so
    /// readers sample it.
    pub(super) signal: Mutex<Raw, Cell<Option<i32>>>,
    /// Credentials from the user; they take over from whatever the service is doing.
    pub(super) submissions: Channel<Raw, WifiCredentials, 1>,
    pub(super) outcome: Signal<Raw, SubmissionOutcome>,
    pub(super) scans: Call<(), Result<AccessPoints, ScanError>>,
}

impl Resources {
    pub const fn new() -> Self {
        Self {
            ready: Ready::new(),
            start: Signal::new(),
            link: Watch::new_with(false),
            signal: Mutex::new(Cell::new(None)),
            submissions: Channel::new(),
            outcome: Signal::new(),
            scans: Call::new(),
        }
    }
}
