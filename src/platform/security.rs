//! ESP32-C6 eFuse HMAC and entropy sources.

use core::convert::Infallible;

use esp_hal::{
    peripherals::HMAC,
    rng::{Trng, TrngError},
};
use esp32_efuse_keys::HmacKey;
use sequential_storage_secure::{KeyProvider, NonceSource};

pub use esp32_efuse_keys::{Error as KeyError, KeyId, Recommendation, recommend_key_block};

pub struct KeySource(HMAC<'static>);

impl KeySource {
    pub fn new(hmac: HMAC<'static>) -> Self {
        Self(hmac)
    }

    pub fn open(self, key_id: KeyId) -> Result<Security, KeyError> {
        Ok(Security {
            key: HmacKey::new(self.0, key_id)?,
            random: None,
        })
    }
}

pub struct Security {
    key: HmacKey<'static>,
    random: Option<Trng>,
}

impl Security {
    pub fn initialize_entropy(&mut self) -> Result<(), TrngError> {
        self.random = Some(Trng::try_new()?);
        Ok(())
    }

    pub fn available(&self) -> bool {
        self.random.is_some()
    }

    pub fn providers<'a>(&'a mut self, context: &'a [u8]) -> Option<(StorageKey<'a>, Entropy<'a>)> {
        let random = self.random.as_mut()?;
        Some((
            StorageKey {
                key: &mut self.key,
                context,
            },
            Entropy(random),
        ))
    }
}

pub struct StorageKey<'a> {
    key: &'a mut HmacKey<'static>,
    context: &'a [u8],
}

impl KeyProvider for StorageKey<'_> {
    type Error = KeyError;

    fn derive_key(&mut self, output: &mut [u8; 32]) -> Result<(), Self::Error> {
        self.key.derive_key(self.context, output)
    }
}

pub struct Entropy<'a>(&'a mut Trng);

impl NonceSource for Entropy<'_> {
    type Error = Infallible;

    fn fill_nonce(&mut self, nonce: &mut [u8; 24]) -> Result<(), Self::Error> {
        self.0.read(nonce);
        Ok(())
    }
}
