//! Hardware HMAC key derivation.

use crate::Error;

#[cfg(all(feature = "esp32c6", target_arch = "riscv32"))]
pub use hardware::HmacKey;

#[cfg(all(feature = "esp32c6", target_arch = "riscv32"))]
mod hardware {
    use esp_hal::{
        hmac::{Hmac, HmacPurpose, KeyId as HalKeyId},
        peripherals::HMAC,
    };
    use zeroize::Zeroizing;

    use crate::{Error, KeyId, efuse::inspect, key_blocks::require_compatible};

    /// The caller must pin the selected block and verify its provisioning provenance.
    pub struct HmacKey<'a> {
        hmac: Hmac<'a>,
        key_id: KeyId,
    }

    impl<'a> HmacKey<'a> {
        /// Pass a reborrowed peripheral to retain the original token on error.
        pub fn new(hmac: HMAC<'a>, key_id: KeyId) -> Result<Self, Error> {
            require_compatible(inspect(key_id)?)?;
            Ok(Self {
                hmac: Hmac::new(hmac),
                key_id,
            })
        }

        /// Derive HMAC-SHA256 using a stable, application-specific context.
        ///
        /// The output remains unchanged on error.
        pub fn derive_key(&mut self, context: &[u8], output: &mut [u8; 32]) -> Result<(), Error> {
            require_compatible(inspect(self.key_id)?)?;
            let hal_key_id = match self.key_id.as_u8() {
                0 => HalKeyId::Key0,
                1 => HalKeyId::Key1,
                2 => HalKeyId::Key2,
                3 => HalKeyId::Key3,
                4 => HalKeyId::Key4,
                5 => HalKeyId::Key5,
                id => return Err(Error::InvalidKeyId(id)),
            };
            let mut key = Zeroizing::new([0; 32]);
            super::derive_into(output, &mut key, |key| {
                self.hmac.init();
                nb::block!(self.hmac.configure(HmacPurpose::ToUser, hal_key_id))
                    .map_err(|_| Error::PurposeMismatch)?;
                let mut remaining = context;
                while !remaining.is_empty() {
                    remaining = nb::block!(self.hmac.update(remaining)).unwrap();
                }
                nb::block!(self.hmac.finalize(key)).unwrap();
                Ok(())
            })
        }
    }
}

fn derive_into(
    output: &mut [u8; 32],
    scratch: &mut [u8; 32],
    derive: impl FnOnce(&mut [u8; 32]) -> Result<(), Error>,
) -> Result<(), Error> {
    derive(scratch)?;
    output.copy_from_slice(scratch);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derived_output_changes_only_after_success() {
        let mut output = [0x55; 32];
        let mut scratch = [0; 32];
        let result = derive_into(&mut output, &mut scratch, |key| {
            key[0] = 0xaa;
            Err(Error::PurposeMismatch)
        });
        assert_eq!(result, Err(Error::PurposeMismatch));
        assert_eq!(output, [0x55; 32]);

        derive_into(&mut output, &mut scratch, |key| {
            key.fill(0x33);
            Ok(())
        })
        .unwrap();
        assert_eq!(output, [0x33; 32]);
    }
}
