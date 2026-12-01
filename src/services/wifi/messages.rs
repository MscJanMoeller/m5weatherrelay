//! The values that cross the boundary of the Wi-Fi service.

pub const MAX_ACCESS_POINTS: usize = 32;

/// Access points seen by a scan: strongest first, one per SSID.
pub type AccessPoints = heapless::Vec<AccessPoint, MAX_ACCESS_POINTS>;

#[derive(Clone, Debug)]
pub struct AccessPoint {
    pub ssid: heapless::String<32>,
    pub rssi: i8,
    pub security: AuthMode,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthMode {
    Open,
    Wep,
    Wpa,
    Wpa2,
    WpaWpa2,
    Wpa3,
    Wpa2Wpa3,
    Wpa2Enterprise,
    Wpa2Wpa3Enterprise,
    Wapi,
}

/// The scan could not run; the cause has been logged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScanError;

/// The previous submission of credentials has not been picked up yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SubmissionBusy;

/// How a submission of credentials ended. Exactly one is reported per submission.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubmissionOutcome {
    /// The device connected and the credentials are stored.
    Connected,
    ConnectionFailed,
    /// The device connected, but the credentials could not be stored.
    StorageFailed,
}
