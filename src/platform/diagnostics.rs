//! Start-up logging of the eFuse HMAC key blocks, enabled by the `efuse-diagnostics` feature.

#[cfg(feature = "efuse-hmac-test")]
#[path = "../../crates/esp32-efuse-keys/examples/support/hmac_test.rs"]
mod hmac_test;

use crate::log;

pub fn log_efuse(mut hmac: esp_hal::peripherals::HMAC<'_>) {
    for key_id in esp32_efuse_keys::key_ids() {
        match esp32_efuse_keys::inspect(key_id) {
            Ok(info) => {
                log!(
                    "eFuse: HMAC slot {}: {:?}",
                    key_id.as_u8(),
                    info.availability()
                );
                if info.availability()
                    == esp32_efuse_keys::KeyBlockAvailability::ProvisioningCandidate
                {
                    match esp32_efuse_keys::HmacKey::new(hmac.reborrow(), key_id) {
                        Err(esp32_efuse_keys::Error::KeyBlockUnavailable {
                            key_id: rejected,
                            availability,
                        }) if rejected == key_id && availability == info.availability() => {
                            log!("eFuse: HMAC slot {} open rejection: PASS", key_id.as_u8());
                        }
                        Err(error) => log!(
                            "eFuse: HMAC slot {} open rejection: FAIL ({:?})",
                            key_id.as_u8(),
                            error
                        ),
                        Ok(_) => log!(
                            "eFuse: HMAC slot {} open rejection: FAIL (accepted)",
                            key_id.as_u8()
                        ),
                    }
                } else {
                    log!(
                        "eFuse: HMAC slot {} open rejection: SKIP (not a candidate)",
                        key_id.as_u8()
                    );
                }
            }
            Err(error) => {
                log!(
                    "eFuse: HMAC slot {} inspection failed: {:?}; open test skipped",
                    key_id.as_u8(),
                    error
                )
            }
        }
    }

    match esp32_efuse_keys::recommend_key_block() {
        Ok(recommendation) => log!("eFuse: recommendation: {:?}", recommendation),
        Err(error) => log!("eFuse: recommendation failed: {:?}", error),
    }

    #[cfg(feature = "efuse-hmac-test")]
    hmac_test::run(hmac.reborrow(), None);
}
