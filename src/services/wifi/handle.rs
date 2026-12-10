//! The public API of the Wi-Fi service.

use core::cell::Cell;

use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex as Raw, watch::Receiver};

use super::{
    messages::{AccessPoints, ScanError, SubmissionBusy, SubmissionOutcome},
    resources::{LINK_READERS, Resources},
};
use crate::services::settings::WifiCredentials;

pub type LinkReceiver = Receiver<'static, Raw, bool, LINK_READERS>;

/// Controls the Wi-Fi connection and reports its state.
#[derive(Clone, Copy)]
pub struct WifiHandle(&'static Resources);

impl WifiHandle {
    pub const fn new(resources: &'static Resources) -> Self {
        Self(resources)
    }

    /// Waits until the radio is initialized. The service connects only once it is started.
    pub async fn ready(&self) {
        self.0.ready.wait().await;
    }

    /// Lets the service connect, with the credentials loaded from storage if there are any.
    /// Only the startup sequence calls this, once.
    pub fn start(&self, known: Option<WifiCredentials>) {
        self.0.start.signal(known);
    }

    /// Whether the device is connected and holds an IPv4 configuration.
    pub fn is_connected(&self) -> bool {
        self.0.link.try_get().unwrap_or(false)
    }

    /// The signal strength of the access point in dBm; `None` while not connected.
    pub fn signal_dbm(&self) -> Option<i32> {
        self.0.signal.lock(Cell::get)
    }

    /// A reader of the link state; the number of readers is limited.
    pub fn link_changes(&self) -> LinkReceiver {
        self.0
            .link
            .receiver()
            .expect("more readers follow the link than the Watch has receivers")
    }

    /// Connects with credentials from the user, replacing the ones in use. The service
    /// stores them once they connect and then reports the `SubmissionOutcome`. Only the setup flow
    /// submits credentials.
    pub fn submit(&self, credentials: WifiCredentials) -> Result<(), SubmissionBusy> {
        self.0
            .submissions
            .try_send(credentials)
            .map_err(|_| SubmissionBusy)
    }

    /// Takes the outcome of the last submission, once there is one.
    pub fn take_submission_outcome(&self) -> Option<SubmissionOutcome> {
        self.0.outcome.try_take()
    }

    /// Lists the access points in range. Scans are served one at a time.
    pub async fn scan(&self) -> Result<AccessPoints, ScanError> {
        self.0.scans.call(()).await
    }
}
