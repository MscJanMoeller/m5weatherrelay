//! The hardware watchdog: it restarts the chip if the executor stops running, as in a blocking
//! wait that never ends. A task that hangs in an `await` while others run is not detected.

use embassy_time::{Duration, Timer};
use esp_hal::{
    peripherals::TIMG1,
    time,
    timer::timg::{MwdtStage, TimerGroup, Wdt},
};

/// Longer than any blocking operation, such as erasing the settings.
const TIMEOUT: time::Duration = time::Duration::from_secs(10);
const FEED_INTERVAL: Duration = Duration::from_secs(1);

pub type Watchdog = Wdt<TIMG1<'static>>;

/// Starts the watchdog. The chip restarts unless [`task`] runs in time.
pub fn enable(timer_group: TIMG1<'static>) -> Watchdog {
    let mut watchdog = TimerGroup::new(timer_group).wdt;
    watchdog.set_timeout(MwdtStage::Stage0, TIMEOUT);
    watchdog.enable();
    watchdog
}

#[embassy_executor::task]
pub async fn task(mut watchdog: Watchdog) -> ! {
    loop {
        watchdog.feed();
        Timer::after(FEED_INTERVAL).await;
    }
}
