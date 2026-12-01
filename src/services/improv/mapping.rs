//! The adapter between the Improv protocol and the firmware. It is the only module that maps
//! results to Improv error codes and scan results to Improv networks and authentication labels.

use improv_wifi_embedded::{
    RpcError,
    ble::{MAX_SCAN_NETWORKS, Network, Networks},
};

use crate::services::wifi::{AccessPoints, AuthMode, SubmissionOutcome};

pub(super) fn outcome(outcome: SubmissionOutcome) -> Result<(), RpcError> {
    match outcome {
        SubmissionOutcome::Connected => Ok(()),
        SubmissionOutcome::ConnectionFailed => Err(RpcError::UnableToConnect),
        SubmissionOutcome::StorageFailed => Err(RpcError::Unknown),
    }
}

pub(super) fn networks(access_points: &AccessPoints) -> Networks {
    access_points
        .iter()
        .take(MAX_SCAN_NETWORKS)
        .map(|access_point| Network {
            ssid: access_point.ssid.clone(),
            rssi: access_point.rssi,
            authentication: authentication(access_point.security),
        })
        .collect()
}

fn authentication(security: AuthMode) -> &'static str {
    match security {
        AuthMode::Open => "NO",
        AuthMode::Wep => "WEP",
        AuthMode::Wpa => "WPA",
        AuthMode::Wpa2 => "WPA2",
        AuthMode::WpaWpa2 => "WPA/WPA2",
        AuthMode::Wpa3 => "WPA3",
        AuthMode::Wpa2Wpa3 => "WPA2/WPA3",
        AuthMode::Wpa2Enterprise => "WPA2 EAP",
        AuthMode::Wpa2Wpa3Enterprise => "WPA2 EAP/WPA3",
        AuthMode::Wapi => "WAPI",
    }
}
