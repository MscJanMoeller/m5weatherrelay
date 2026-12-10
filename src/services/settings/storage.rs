//! `Storage` binds the encrypted record store (`record`) to the flash, the eFuse
//! key and the entropy source.

use core::convert::Infallible;

use super::record::{self, PartitionError, Setting};
use crate::platform::{
    flash::{self, Flash, FlashError},
    security::{self, Entropy, KeyError, KeyId, KeySource, Recommendation, Security, StorageKey},
};
use crate::{log, log_warn};
use embassy_embedded_hal::adapter::BlockingAsync;

const KEY_CONTEXT: &[u8] = b"m5weatherrelay/settings/v1";

/// Borrows only the security state, so the flash stays available to the caller.
fn providers(security: &mut Option<Security>) -> Result<(StorageKey<'_>, Entropy<'_>), Error> {
    security
        .as_mut()
        .and_then(|security| security.providers(KEY_CONTEXT))
        .ok_or(Error::Unavailable)
}

pub enum Error {
    PartitionTable(flash::Error),
    Partition(PartitionError),
    Key(KeyError),
    Metadata(record::MetadataError<FlashError>),
    SecureStore(record::Error<FlashError, KeyError, Infallible>),
    NoCompatibleKey,
    Unavailable,
}

impl core::fmt::Debug for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::PartitionTable(error) => f.debug_tuple("PartitionTable").field(error).finish(),
            Self::Partition(error) => f.debug_tuple("Partition").field(error).finish(),
            Self::Key(error) => f.debug_tuple("Key").field(error).finish(),
            Self::Metadata(error) => f.debug_tuple("Metadata").field(error).finish(),
            Self::SecureStore(error) => f.debug_tuple("SecureStore").field(error).finish(),
            Self::NoCompatibleKey => f.write_str("NoCompatibleKey"),
            Self::Unavailable => f.write_str("Unavailable"),
        }
    }
}

pub struct Storage {
    flash: Flash<'static>,
    secure_partition_valid: bool,
    security: Option<Security>,
}

impl Storage {
    pub async fn new(mut flash: Flash<'static>, keys: KeySource) -> Result<Self, Error> {
        match security::recommend_key_block() {
            Ok(Recommendation::Existing(key_id)) => {
                log!(
                    "Settings: compatible eFuse HMAC key found: slot {} (not necessarily selected)",
                    key_id.as_u8()
                );
            }
            Ok(Recommendation::ProvisioningCandidate(_)) | Err(KeyError::NoAvailableKeyBlock) => {
                log_warn!("Settings: no compatible eFuse HMAC key found");
            }
            Ok(other) => {
                log_warn!(
                    "Settings: unrecognized eFuse key recommendation: {:?}",
                    other
                );
            }
            Err(error) => {
                log_warn!(
                    "Settings: eFuse key recommendation unavailable: {:?}",
                    error
                );
            }
        }

        let mut buffer = [0; flash::PARTITION_TABLE_MAX_LEN];
        let table =
            flash::read_partitions(&mut flash, &mut buffer).map_err(Error::PartitionTable)?;
        let secure_partition_valid =
            match record::validate_partitions(|| table.iter(), flash.capacity() as u32) {
                Ok(()) => true,
                Err(error) => {
                    log_warn!(
                        "Settings: storage partitions are unavailable: {:?}",
                        Error::Partition(error)
                    );
                    false
                }
            };
        let security = if secure_partition_valid {
            match Self::open_key(&mut flash, keys).await {
                Ok(key) => Some(key),
                Err(error) => {
                    log_warn!("Settings: secure key is unavailable: {:?}", error);
                    None
                }
            }
        } else {
            None
        };
        Ok(Self {
            flash,
            secure_partition_valid,
            security,
        })
    }

    async fn open_key(flash: &mut Flash<'static>, keys: KeySource) -> Result<Security, Error> {
        let mut flash = BlockingAsync::new(flash);
        let pinned = record::read_pin(&mut flash)
            .await
            .map_err(Error::Metadata)?;
        let key_id = match pinned {
            Some(id) => KeyId::try_from(id).map_err(Error::Key)?,
            None => match security::recommend_key_block().map_err(Error::Key)? {
                Recommendation::Existing(key_id) => key_id,
                _ => return Err(Error::NoCompatibleKey),
            },
        };
        let security = keys.open(key_id).map_err(Error::Key)?;
        if pinned.is_none() {
            record::write_pin(&mut flash, key_id.as_u8())
                .await
                .map_err(Error::Metadata)?;
        }
        log!(
            "Settings: secure storage key opened: slot {}",
            key_id.as_u8()
        );
        Ok(security)
    }

    pub fn initialize_entropy(&mut self) {
        if let Some(security) = self.security.as_mut()
            && let Err(error) = security.initialize_entropy()
        {
            log_warn!("Settings: secure entropy unavailable: {:?}", error);
        }
    }

    pub fn available(&self) -> bool {
        self.security.as_ref().is_some_and(Security::available)
    }

    pub async fn load<T: Setting>(&mut self) -> Result<Option<T>, Error> {
        let (key, random) = providers(&mut self.security)?;
        record::load(BlockingAsync::new(&mut self.flash), key, random)
            .await
            .map_err(Error::SecureStore)
    }

    pub async fn save<T: Setting>(&mut self, value: &T) -> Result<(), Error> {
        let (key, random) = providers(&mut self.security)?;
        record::save(BlockingAsync::new(&mut self.flash), key, random, value)
            .await
            .map_err(Error::SecureStore)
    }

    /// Call only after physical confirmation. Erases all settings and key
    /// selection metadata, but never eFuse keys.
    pub async fn reset(&mut self) -> Result<(), Error> {
        if !self.secure_partition_valid {
            return Err(Error::Unavailable);
        }
        self.security = None;
        record::reset(&mut BlockingAsync::new(&mut self.flash))
            .await
            .map_err(Error::Metadata)
    }
}
