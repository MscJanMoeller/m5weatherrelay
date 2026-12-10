//! Application-level composition of RF profiles and sensor decoders.

use rf_sensor::{SensorModelKey, model::DeviceId};

use crate::services::settings::SensorId;

rf_sensor::sensor_registry! {
    #[derive(Debug, Clone, PartialEq, Eq)]
    profiles: [&rf_ecowitt::profiles::RF_PROFILES],
    models: [Ws90 => rf_ecowitt::Ws90],
}

/// The sensor a stored identity names, or `None` if this build has no such model.
pub fn resolve_sensor(sensor: &SensorId) -> Option<DeviceId> {
    registry()
        .ok()?
        .models()
        .find(|model| model.vendor == sensor.vendor() && model.model_id == sensor.model_id())
        .map(|model| DeviceId {
            model: SensorModelKey {
                vendor: model.vendor,
                model_id: model.model_id,
            },
            device: sensor.device(),
        })
}

/// The identity to store for a sensor, or `None` if a name is too long to store.
pub fn sensor_identity(id: DeviceId) -> Option<SensorId> {
    SensorId::new(id.model.vendor, id.model.model_id, id.device)
}

/// The profile the firmware listens on: 868 MHz unless a `ws90-*` feature
/// selects another band. Build with at most one of them.
pub const PROFILE_ID: &str = if cfg!(feature = "ws90-433") {
    rf_ecowitt::profiles::WS90_433_ID
} else if cfg!(feature = "ws90-915") {
    rf_ecowitt::profiles::WS90_915_ID
} else if cfg!(feature = "ws90-920") {
    rf_ecowitt::profiles::WS90_920_ID
} else {
    rf_ecowitt::profiles::WS90_868_ID
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_selected_firmware_profile_is_registered() {
        let profile = registry().unwrap().select_profile(PROFILE_ID).unwrap();
        assert_eq!(profile.id(), PROFILE_ID);
    }

    #[test]
    fn a_stored_identity_resolves_to_its_registered_model_and_back() {
        let stored =
            SensorId::new(rf_ecowitt::VENDOR, rf_ecowitt::WS90_MODEL_ID, 0x01136c).unwrap();
        let id = resolve_sensor(&stored).unwrap();
        assert_eq!(id.model.vendor, rf_ecowitt::VENDOR);
        assert_eq!(id.model.model_id, rf_ecowitt::WS90_MODEL_ID);
        assert_eq!(id.device, 0x01136c);
        assert_eq!(sensor_identity(id), Some(stored));
        assert_eq!(
            resolve_sensor(&SensorId::new(rf_ecowitt::VENDOR, "ws91", 1).unwrap()),
            None
        );
        assert_eq!(
            resolve_sensor(&SensorId::new("Other", rf_ecowitt::WS90_MODEL_ID, 1).unwrap()),
            None
        );
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    // Selector-1 capture from WS90_SX1262_Bringup/WS90_FW_REVERSE_ENGINEERING.md.
    const CAPTURE: [u8; 39] = [
        0x90, 0x01, 0x13, 0x6c, 0x00, 0x00, 0x6e, 0x89, 0xea, 0x4f, 0x09, 0x4b, 0x12, 0x00, 0x3f,
        0xff, 0x70, 0x05, 0x13, 0x00, 0x08, 0x55, 0x20, 0x06, 0x6b, 0xa6, 0x96, 0xfb, 0x03, 0xa0,
        0x78, 0xac, 0x4c, 0xdd, 0x33, 0x57, 0x1f, 0x13, 0x3d,
    ];

    /// The capture zero-padded to the radio packet length the profile expects.
    pub(crate) fn ws90_packet() -> [u8; rf_ecowitt::ws90::RADIO_LEN] {
        let mut packet = [0; rf_ecowitt::ws90::RADIO_LEN];
        packet[..CAPTURE.len()].copy_from_slice(&CAPTURE);
        packet
    }
}
