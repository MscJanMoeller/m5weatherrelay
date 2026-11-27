#![no_std]
#![no_main]

use esp_backtrace as _;
use esp32_efuse_keys::{Error, HmacKey, KeyBlockAvailability, KeyId, inspect};

#[path = "support/hmac_test.rs"]
mod hmac_test;

esp_bootloader_esp_idf::esp_app_desc!();

#[esp_hal::main]
fn main() -> ! {
    let peripherals = esp_hal::init(esp_hal::Config::default());
    esp_hal::delay::Delay::new().delay_millis(1000);
    esp_println::println!("eFuse: standalone HMAC diagnostic");

    match KeyId::try_from(5) {
        Ok(key_id) => match inspect(key_id) {
            Ok(info) => {
                let availability = info.availability();
                esp_println::println!("eFuse: HMAC slot 5: {:?}", availability);
                match availability {
                    KeyBlockAvailability::ProvisioningCandidate => {
                        match HmacKey::new(peripherals.HMAC, key_id) {
                            Err(Error::KeyBlockUnavailable {
                                key_id: rejected,
                                availability: rejected_availability,
                            }) if rejected == key_id && rejected_availability == availability => {
                                esp_println::println!("eFuse: HMAC slot 5 open rejection: PASS");
                            }
                            Err(error) => {
                                esp_println::println!(
                                    "eFuse: HMAC slot 5 open rejection: FAIL ({:?})",
                                    error
                                );
                            }
                            Ok(_) => {
                                esp_println::println!(
                                    "eFuse: HMAC slot 5 open rejection: FAIL (accepted)"
                                );
                            }
                        }
                        esp_println::println!("eFuse: HMAC test: SKIP (slot not provisioned)");
                    }
                    KeyBlockAvailability::Compatible => {
                        hmac_test::run(peripherals.HMAC, Some(hmac_test::TEST_FINGERPRINTS))
                    }
                    _ => esp_println::println!("eFuse: HMAC test: FAIL (slot unavailable)"),
                }
            }
            Err(error) => {
                esp_println::println!("eFuse: HMAC test: FAIL (inspection: {:?})", error);
            }
        },
        Err(error) => esp_println::println!("eFuse: HMAC test: FAIL (invalid slot: {:?})", error),
    }

    esp_println::println!("eFuse: diagnostic complete");
    loop {
        core::hint::spin_loop();
    }
}
