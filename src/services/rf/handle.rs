//! The public API of the RF service.

use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex as Raw, watch::Receiver};

use super::{
    measurements::Measurements,
    resources::{MEASUREMENT_READERS, Resources},
};

pub type MeasurementsReceiver = Receiver<'static, Raw, Measurements, MEASUREMENT_READERS>;

/// Follows the measurements the radio has received.
#[derive(Clone, Copy)]
pub struct RfHandle(&'static Resources);

impl RfHandle {
    pub const fn new(resources: &'static Resources) -> Self {
        Self(resources)
    }

    /// Waits until the radio listens.
    pub async fn ready(&self) {
        self.0.ready.wait().await;
    }

    /// Drops the sensors not heard since the start, except the home sensor, also from the
    /// stored ones.
    pub fn clean_up_old_sensors(&self) {
        self.0.clean_up.signal(());
    }

    /// A reader of the measurements, who gets a snapshot after every accepted update. Hold it
    /// only as long as it is needed: the number of readers is limited.
    pub fn measurements_changes(&self) -> MeasurementsReceiver {
        self.0
            .measurements
            .receiver()
            .expect("more readers follow the measurements than the Watch has receivers")
    }
}
