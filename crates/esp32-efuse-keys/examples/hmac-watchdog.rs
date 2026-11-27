#![no_std]
#![no_main]

use esp_backtrace as _;
use esp_hal::{
    rtc_cntl::SocResetReason,
    time::Duration,
    timer::timg::{MwdtStage, TimerGroup},
};

#[path = "support/hmac_test.rs"]
mod hmac_test;

esp_bootloader_esp_idf::esp_app_desc!();

const STARTUP_DELAY_MS: u32 = 1_000;
const DIAGNOSTIC_WATCHDOG_TIMEOUT: Duration = Duration::from_secs(5);

#[esp_hal::main]
fn main() -> ! {
    let peripherals = esp_hal::init(esp_hal::Config::default());
    esp_hal::delay::Delay::new().delay_millis(STARTUP_DELAY_MS);
    esp_println::println!("eFuse: watchdog-protected HMAC diagnostic");

    match esp_hal::system::reset_reason() {
        Some(SocResetReason::CoreMwdt0 | SocResetReason::Cpu0Mwdt0) => {
            esp_println::println!("eFuse: FAIL (previous TIMG0 watchdog reset; not retrying)");
        }
        None => {
            esp_println::println!("eFuse: FAIL (reset reason unavailable; not starting)");
        }
        Some(_) => {
            let mut watchdog = TimerGroup::new(peripherals.TIMG0).wdt;
            watchdog.set_timeout(MwdtStage::Stage0, DIAGNOSTIC_WATCHDOG_TIMEOUT);
            watchdog.feed();
            watchdog.enable();
            hmac_test::run(peripherals.HMAC, Some(hmac_test::TEST_FINGERPRINTS));
            watchdog.disable();
            esp_println::println!("eFuse: diagnostic complete");
        }
    }

    loop {
        core::hint::spin_loop();
    }
}
