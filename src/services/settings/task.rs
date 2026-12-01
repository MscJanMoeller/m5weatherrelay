//! The Embassy task of the settings service.

use esp_hal::peripherals::{FLASH, HMAC};

use super::{resources::Resources, service::Service};

/// The peripherals the settings service owns.
pub struct Hardware {
    pub flash: FLASH<'static>,
    pub hmac: HMAC<'static>,
}

#[embassy_executor::task]
pub async fn task(hardware: Hardware, resources: &'static Resources) -> ! {
    Service::new(hardware, resources).await.run().await
}
