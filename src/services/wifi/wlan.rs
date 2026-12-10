//! The WLAN interface: radio and IP operations. It owns the radio controller and
//! the network stack, but decides nothing; connection policy lives in `Service` and `State`.

use super::messages::{AccessPoint, AccessPoints, AuthMode, ScanError};
use crate::services::settings::WifiCredentials;
use crate::{log, log_warn};
use embassy_futures::select::{Either, select};
use embassy_net::Stack;
use embassy_time::{Duration, WithTimeout};
use esp_radio::wifi::{
    AuthenticationMethod, AuthenticationMethodConfig, Config, ConnectionError, WifiController,
    WifiError, ap::AccessPointInfo, scan::ScanConfig, sta::StationConfig,
};

/// The failed step of a WLAN operation. Callers only log it.
#[derive(Clone, Copy, Debug)]
pub enum WlanError {
    DisconnectFailed,
    DisconnectTimeout,
    DhcpShutdownTimeout,
    InvalidHostname,
    InvalidPassword,
    InvalidSsid,
    InvalidConfiguration,
    ConnectionTimeout,
    // The driver's reason is only printed through `Debug`, which the dead-code analysis ignores.
    #[allow(dead_code)]
    ConnectionRejected(ConnectionError),
    DhcpTimeout,
}

pub struct Wlan {
    controller: WifiController<'static>,
    stack: Stack<'static>,
}

impl Wlan {
    pub fn new(controller: WifiController<'static>, stack: Stack<'static>) -> Self {
        Self { controller, stack }
    }

    /// Associated with an access point and holding an IPv4 configuration.
    fn is_online(&self) -> bool {
        self.controller.is_connected() && self.stack.is_config_up()
    }

    pub fn is_associated(&self) -> bool {
        self.controller.is_connected()
    }

    /// The signal strength of the access point in dBm, if associated.
    pub fn rssi(&self) -> Option<i32> {
        self.controller.rssi().ok()
    }

    /// Resolves, after logging the cause, once the link or its IPv4
    /// configuration is lost.
    pub async fn wait_for_link_loss(&mut self) {
        match select(
            self.controller.wait_for_disconnect_async(),
            self.stack.wait_config_down(),
        )
        .await
        {
            Either::First(reason) => log_warn!("Wi-Fi: disconnected: {:?}", reason),
            Either::Second(()) => log_warn!("Wi-Fi: IPv4 configuration lost"),
        }
    }

    /// Lists the access points in range. Unless online, this first drops any
    /// half-open connection attempt, which the radio cannot scan through.
    pub async fn scan(&mut self) -> Result<AccessPoints, ScanError> {
        const MAX_RADIO_SCAN_RESULTS: usize = 128;

        if !self.is_online()
            && let Err(error) = self.disconnect().await
        {
            log_warn!("Wi-Fi: cannot prepare scan: {:?}", error);
            return Err(ScanError);
        }
        let mut found = match self
            .controller
            .scan_async(&ScanConfig::default().with_max(MAX_RADIO_SCAN_RESULTS))
            .with_timeout(Duration::from_secs(15))
            .await
        {
            Ok(Ok(found)) => found,
            other => {
                log_warn!("Wi-Fi: scan failed: {:?}", other);
                return Err(ScanError);
            }
        };
        log!("Wi-Fi: scan found {} access points", found.len());
        if found.len() == MAX_RADIO_SCAN_RESULTS {
            log!(
                "Wi-Fi: radio scan is limited to {} access points",
                MAX_RADIO_SCAN_RESULTS
            );
        }
        log_scan(&found);
        Ok(strongest_per_ssid(&mut found))
    }

    pub async fn connect(
        &mut self,
        credentials: &WifiCredentials,
        hostname: &str,
    ) -> Result<(), WlanError> {
        self.disconnect().await?;
        self.stack
            .wait_config_down()
            .with_timeout(Duration::from_secs(5))
            .await
            .map_err(|_| WlanError::DhcpShutdownTimeout)?;
        let mut dhcp = embassy_net::DhcpConfig::default();
        dhcp.hostname = Some(
            hostname
                .try_into()
                .map_err(|_| WlanError::InvalidHostname)?,
        );
        self.stack.set_config_v4(embassy_net::ConfigV4::Dhcp(dhcp));
        let auth = if credentials.password().is_empty() {
            AuthenticationMethodConfig::Open
        } else {
            AuthenticationMethodConfig::Wpa2Personal(
                credentials
                    .password()
                    .try_into()
                    .map_err(|_| WlanError::InvalidPassword)?,
            )
        };
        let config = Config::Station(
            StationConfig::default()
                .with_ssid(
                    credentials
                        .ssid()
                        .try_into()
                        .map_err(|_| WlanError::InvalidSsid)?,
                )
                .with_authentication(auth),
        );
        self.controller
            .set_config(&config)
            .map_err(|_| WlanError::InvalidConfiguration)?;
        self.controller
            .connect_async()
            .with_timeout(Duration::from_secs(20))
            .await
            .map_err(|_| WlanError::ConnectionTimeout)?
            .map_err(WlanError::ConnectionRejected)?;
        self.stack
            .wait_config_up()
            .with_timeout(Duration::from_secs(20))
            .await
            .map_err(|_| WlanError::DhcpTimeout)?;
        log!("Wi-Fi: connected with an IPv4 address");
        Ok(())
    }

    async fn disconnect(&mut self) -> Result<(), WlanError> {
        match self
            .controller
            .disconnect_async()
            .with_timeout(Duration::from_secs(5))
            .await
        {
            Ok(Ok(_)) | Ok(Err(WifiError::NotConnected)) => Ok(()),
            Ok(Err(_)) => Err(WlanError::DisconnectFailed),
            Err(_) => Err(WlanError::DisconnectTimeout),
        }
    }
}

fn log_scan(found: &[AccessPointInfo]) {
    for ap in found {
        let ssid = ap.ssid.as_str();
        if ap.ssid.is_empty() {
            log!("Wi-Fi: scan SSID <hidden>, RSSI {} dBm", ap.signal_strength);
        } else if ssid.len() != ap.ssid.len() {
            log!(
                "Wi-Fi: scan SSID <non-UTF-8>, RSSI {} dBm",
                ap.signal_strength
            );
        } else {
            log!(
                "Wi-Fi: scan SSID {:?}, RSSI {} dBm",
                ssid,
                ap.signal_strength
            );
        }
    }
}

/// Keeps the strongest access point per SSID, up to the capacity. Hidden and
/// non-UTF-8 SSIDs and unsupported security types are omitted.
fn strongest_per_ssid(found: &mut [AccessPointInfo]) -> AccessPoints {
    found.sort_unstable_by_key(|ap| core::cmp::Reverse(ap.signal_strength));
    let mut access_points = AccessPoints::new();
    for ap in found.iter() {
        let ssid = ap.ssid.as_str();
        if ssid.is_empty() || ssid.len() != ap.ssid.len() {
            continue;
        }
        let Some(security) = auth_mode(ap) else {
            log!("Wi-Fi: omitting unsupported scan authentication type");
            continue;
        };
        if access_points
            .iter()
            .any(|known| known.ssid.as_str() == ssid)
        {
            continue;
        }
        let Ok(ssid) = heapless::String::try_from(ssid) else {
            log!("Wi-Fi: omitting overlong scan SSID");
            continue;
        };
        let access_point = AccessPoint {
            ssid,
            rssi: ap.signal_strength,
            security,
        };
        if access_points.push(access_point).is_err() {
            log!("Wi-Fi: scan results truncated to strongest networks");
            break;
        }
    }
    access_points
}

fn auth_mode(ap: &AccessPointInfo) -> Option<AuthMode> {
    Some(match ap.auth_method? {
        AuthenticationMethod::None => AuthMode::Open,
        AuthenticationMethod::Wep => AuthMode::Wep,
        AuthenticationMethod::Wpa | AuthenticationMethod::WpaEnterprise => AuthMode::Wpa,
        AuthenticationMethod::Wpa2Personal => AuthMode::Wpa2,
        AuthenticationMethod::WpaWpa2Personal => AuthMode::WpaWpa2,
        AuthenticationMethod::Wpa2Enterprise => AuthMode::Wpa2Enterprise,
        AuthenticationMethod::Wpa3Personal
        | AuthenticationMethod::Wpa3ExtPsk
        | AuthenticationMethod::Wpa3Enterprise
        | AuthenticationMethod::Wpa3EntSuiteB192Bit => AuthMode::Wpa3,
        AuthenticationMethod::Wpa2Wpa3Personal | AuthenticationMethod::Wpa3ExtPskMixed => {
            AuthMode::Wpa2Wpa3
        }
        AuthenticationMethod::Wpa2Wpa3Enterprise => AuthMode::Wpa2Wpa3Enterprise,
        AuthenticationMethod::WapiPersonal => AuthMode::Wapi,
        _ => return None,
    })
}
