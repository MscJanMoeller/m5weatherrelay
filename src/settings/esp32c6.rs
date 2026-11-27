//! ESP32-C6 flash, eFuse HMAC and entropy adapters for device settings.

use core::convert::Infallible;

use embassy_embedded_hal::adapter::BlockingAsync;
use esp_bootloader_esp_idf::partitions::{self, PARTITION_TABLE_MAX_LEN};
use esp_hal::{
    peripherals::{FLASH, HMAC},
    rng::Trng,
};
use esp_storage::{FlashStorage, FlashStorageError};
use esp32_efuse_keys::{Error as KeyError, HmacKey, KeyId, Recommendation};
use improv_wifi_embedded::Credentials;
use sequential_storage_secure::{KeyProvider, NonceSource};

use super::{
    PartitionError, PartitionInfo, credentials,
    names::{self, RECORD_SIZE, Slots},
};

const SECTOR_SIZE: usize = FlashStorage::SECTOR_SIZE as usize;
const KEY_CONTEXT: &[u8] = b"m5weatherrelay/wifi-credentials/v1";

pub enum Error {
    PartitionTable(partitions::Error),
    Partition(PartitionError),
    Flash(FlashStorageError),
    Key(KeyError),
    Metadata(credentials::MetadataError<FlashStorageError>),
    SecureStore(credentials::Error<FlashStorageError, KeyError, Infallible>),
    NoCompatibleKey,
    InvalidSlot,
    Unavailable,
}

impl core::fmt::Debug for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::PartitionTable(error) => f.debug_tuple("PartitionTable").field(error).finish(),
            Self::Partition(error) => f.debug_tuple("Partition").field(error).finish(),
            Self::Flash(error) => f.debug_tuple("Flash").field(error).finish(),
            Self::Key(error) => f.debug_tuple("Key").field(error).finish(),
            Self::Metadata(error) => f.debug_tuple("Metadata").field(error).finish(),
            Self::SecureStore(error) => f.debug_tuple("SecureStore").field(error).finish(),
            Self::NoCompatibleKey => f.write_str("NoCompatibleKey"),
            Self::InvalidSlot => f.write_str("InvalidSlot"),
            Self::Unavailable => f.write_str("Unavailable"),
        }
    }
}

struct StorageKey<'a>(&'a mut HmacKey<'static>);

impl KeyProvider for StorageKey<'_> {
    type Error = KeyError;

    fn derive_key(&mut self, output: &mut [u8; 32]) -> Result<(), Self::Error> {
        self.0.derive_key(KEY_CONTEXT, output)
    }
}

struct Entropy<'a>(&'a mut Trng);

impl NonceSource for Entropy<'_> {
    type Error = Infallible;

    fn fill_nonce(&mut self, nonce: &mut [u8; 24]) -> Result<(), Self::Error> {
        self.0.read(nonce);
        Ok(())
    }
}

pub struct SettingsStorage {
    flash: FlashStorage<'static>,
    names_offset: Option<u32>,
    secure_partition_valid: bool,
    key: Option<HmacKey<'static>>,
    random: Option<Trng>,
}

impl SettingsStorage {
    pub async fn new(flash: FLASH<'static>, hmac: HMAC<'static>) -> Result<Self, Error> {
        match esp32_efuse_keys::recommend_key_block() {
            Ok(Recommendation::Existing(key_id)) => {
                esp_println::println!(
                    "Settings: compatible eFuse HMAC key found: slot {} (not necessarily selected)",
                    key_id.as_u8()
                );
            }
            Ok(Recommendation::ProvisioningCandidate(_)) | Err(KeyError::NoAvailableKeyBlock) => {
                esp_println::println!("Settings: no compatible eFuse HMAC key found");
            }
            Ok(other) => {
                esp_println::println!(
                    "Settings: unrecognized eFuse key recommendation: {:?}",
                    other
                );
            }
            Err(error) => {
                esp_println::println!(
                    "Settings: eFuse key recommendation unavailable: {:?}",
                    error
                );
            }
        }

        let mut flash = FlashStorage::new(flash);
        let mut buffer = [0; PARTITION_TABLE_MAX_LEN];
        let table = partitions::read_partition_table(&mut flash, &mut buffer)
            .map_err(Error::PartitionTable)?;
        // The published bootloader crate reverses the ESP-IDF flag bits.
        let entries = || {
            table.iter().map(|entry| PartitionInfo {
                label: entry
                    .label()
                    .try_into()
                    .expect("partition labels are 16 bytes"),
                kind: entry.raw_type(),
                subtype: entry.raw_subtype(),
                offset: entry.offset(),
                size: entry.len(),
                flags: entry.flags(),
            })
        };
        let secure_partition_valid =
            match credentials::validate_partitions(entries, flash.capacity() as u32) {
                Ok(()) => true,
                Err(error) => {
                    esp_println::println!(
                        "Settings: secure partitions are unavailable: {:?}",
                        Error::Partition(error)
                    );
                    false
                }
            };
        let names_offset = match names::partition_offset(entries, flash.capacity() as u32) {
            Ok(offset) => Some(offset),
            Err(error) => {
                esp_println::println!("Settings: name storage is unavailable: {:?}", error);
                None
            }
        };
        let key = if secure_partition_valid {
            match Self::open_key(&mut flash, hmac).await {
                Ok(key) => Some(key),
                Err(error) => {
                    esp_println::println!("Settings: secure key is unavailable: {:?}", error);
                    None
                }
            }
        } else {
            None
        };
        Ok(Self {
            flash,
            names_offset,
            secure_partition_valid,
            key,
            random: None,
        })
    }

    async fn open_key(
        flash: &mut FlashStorage<'static>,
        hmac: HMAC<'static>,
    ) -> Result<HmacKey<'static>, Error> {
        let mut flash = BlockingAsync::new(flash);
        let pinned = credentials::read_pin(&mut flash)
            .await
            .map_err(Error::Metadata)?;
        let key_id = match pinned {
            Some(id) => KeyId::try_from(id).map_err(Error::Key)?,
            None => match esp32_efuse_keys::recommend_key_block().map_err(Error::Key)? {
                Recommendation::Existing(key_id) => key_id,
                _ => return Err(Error::NoCompatibleKey),
            },
        };
        let key = HmacKey::new(hmac, key_id).map_err(Error::Key)?;
        if pinned.is_none() {
            credentials::write_pin(&mut flash, key_id.as_u8())
                .await
                .map_err(Error::Metadata)?;
        }
        esp_println::println!(
            "Settings: secure storage key opened: slot {}",
            key_id.as_u8()
        );
        Ok(key)
    }

    pub fn initialize_entropy(&mut self) {
        if self.key.is_some() {
            match Trng::try_new() {
                Ok(random) => self.random = Some(random),
                Err(error) => {
                    esp_println::println!("Settings: secure entropy unavailable: {:?}", error);
                }
            }
        }
    }

    pub fn wifi_available(&self) -> bool {
        self.key.is_some() && self.random.is_some()
    }

    pub async fn load_wifi(&mut self) -> Result<Option<Credentials>, Error> {
        let key = self.key.as_mut().ok_or(Error::Unavailable)?;
        let random = self.random.as_mut().ok_or(Error::Unavailable)?;
        credentials::load(
            BlockingAsync::new(&mut self.flash),
            StorageKey(key),
            Entropy(random),
        )
        .await
        .map_err(Error::SecureStore)
    }

    pub async fn save_wifi(&mut self, credentials: &Credentials) -> Result<(), Error> {
        let key = self.key.as_mut().ok_or(Error::Unavailable)?;
        let random = self.random.as_mut().ok_or(Error::Unavailable)?;
        credentials::save(
            BlockingAsync::new(&mut self.flash),
            StorageKey(key),
            Entropy(random),
            credentials,
        )
        .await
        .map_err(Error::SecureStore)
    }

    /// Call only after physical confirmation. Erases Wi-Fi credentials and key
    /// selection metadata, but not device names or eFuse keys.
    pub async fn reset_wifi_storage(&mut self) -> Result<(), Error> {
        if !self.secure_partition_valid {
            return Err(Error::Unavailable);
        }
        self.key = None;
        self.random = None;
        credentials::reset(&mut BlockingAsync::new(&mut self.flash))
            .await
            .map_err(Error::Metadata)
    }

    pub fn names(&mut self) -> Option<NameSlots<'_>> {
        self.names_offset.map(|offset| NameSlots {
            flash: &mut self.flash,
            offset,
        })
    }
}

pub struct NameSlots<'a> {
    flash: &'a mut FlashStorage<'static>,
    offset: u32,
}

impl Slots for NameSlots<'_> {
    type Error = Error;

    fn read(&mut self, slot: usize, record: &mut [u8; RECORD_SIZE]) -> Result<bool, Error> {
        if slot >= 2 {
            return Err(Error::InvalidSlot);
        }
        let offset = self.offset + slot as u32 * SECTOR_SIZE as u32;
        let mut sector = [0; SECTOR_SIZE];
        self.flash.read(offset, &mut sector).map_err(Error::Flash)?;
        if sector.iter().all(|byte| *byte == 0xff) {
            return Ok(false);
        }
        record.copy_from_slice(&sector[..RECORD_SIZE]);
        Ok(true)
    }

    fn write(&mut self, slot: usize, record: &[u8; RECORD_SIZE]) -> Result<(), Error> {
        if slot >= 2 {
            return Err(Error::InvalidSlot);
        }
        self.flash
            .write(self.offset + slot as u32 * SECTOR_SIZE as u32, record)
            .map_err(Error::Flash)
    }
}
