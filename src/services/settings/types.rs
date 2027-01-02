//! The validated values of the device settings.

use heapless::{String, Vec};
use zeroize::Zeroize;

use crate::services::rf::DEVICE_CAPACITY;

pub use improv_wifi_embedded::Credentials as WifiCredentials;

pub const HOSTNAME_CAPACITY: usize = 32;
pub const DEVICE_NAME_CAPACITY: usize = 22;
pub const API_KEY_LEN: usize = 32;

/// The pre-shared key that encrypts the Home Assistant API connection.
#[derive(Clone, PartialEq, Eq)]
pub struct ApiKey([u8; API_KEY_LEN]);

impl ApiKey {
    pub fn new(bytes: [u8; API_KEY_LEN]) -> Self {
        Self(bytes)
    }

    pub fn as_bytes(&self) -> &[u8; API_KEY_LEN] {
        &self.0
    }
}

impl Drop for ApiKey {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl core::fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("ApiKey(..)")
    }
}

/// How the relay identifies itself: the network hostname and the name shown to users.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceNames {
    hostname: String<HOSTNAME_CAPACITY>,
    device_name: String<DEVICE_NAME_CAPACITY>,
}

impl Default for DeviceNames {
    fn default() -> Self {
        Self::new("m5weatherrelay", "M5WeatherRelay").expect("default names are valid")
    }
}

impl DeviceNames {
    pub fn new(hostname: &str, device_name: &str) -> Result<Self, NameError> {
        if hostname.is_empty()
            || hostname.len() > HOSTNAME_CAPACITY
            || hostname.split('.').any(|label| {
                label.is_empty()
                    || label.starts_with('-')
                    || label.ends_with('-')
                    || !label
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            })
        {
            return Err(NameError::Hostname);
        }
        if device_name.is_empty()
            || device_name.len() > DEVICE_NAME_CAPACITY
            || device_name.chars().any(char::is_control)
        {
            return Err(NameError::DeviceName);
        }
        Ok(Self {
            hostname: String::try_from(hostname).map_err(|_| NameError::Hostname)?,
            device_name: String::try_from(device_name).map_err(|_| NameError::DeviceName)?,
        })
    }

    pub fn hostname(&self) -> &str {
        &self.hostname
    }

    pub fn device_name(&self) -> &str {
        &self.device_name
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameError {
    Hostname,
    DeviceName,
}

pub const VENDOR_CAPACITY: usize = 24;
pub const MODEL_ID_CAPACITY: usize = 32;

/// The identity of a sensor as stored: its model by name, and its number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SensorId {
    vendor: String<VENDOR_CAPACITY>,
    model_id: String<MODEL_ID_CAPACITY>,
    device: u32,
}

impl SensorId {
    /// `None` if a name is too long to store.
    pub fn new(vendor: &str, model_id: &str, device: u32) -> Option<Self> {
        Some(Self {
            vendor: String::try_from(vendor).ok()?,
            model_id: String::try_from(model_id).ok()?,
            device,
        })
    }

    pub fn vendor(&self) -> &str {
        &self.vendor
    }

    pub fn model_id(&self) -> &str {
        &self.model_id
    }

    pub fn device(&self) -> u32 {
        self.device
    }
}

/// The sensor the front panel shows first. Choosing none is a choice too: without one, the first
/// sensor heard is adopted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HomeSensor(pub Option<SensorId>);

/// The sensors heard before, in discovery order, so that they are known after a restart.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KnownSensors(pub Vec<SensorId, DEVICE_CAPACITY>);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_names_and_lengths() {
        assert!(DeviceNames::new("relay-1.local", "Weather relay").is_ok());
        for hostname in ["", "-a", "a-", "a..b", "a_b", "a.", &"a".repeat(33)] {
            assert_eq!(
                DeviceNames::new(hostname, "relay"),
                Err(NameError::Hostname)
            );
        }
        for name in ["", "bad\nname", &"a".repeat(23)] {
            assert_eq!(DeviceNames::new("relay", name), Err(NameError::DeviceName));
        }
    }
}
