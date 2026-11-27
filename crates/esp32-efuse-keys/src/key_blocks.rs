//! Shared HMAC key-block types and commissioning selection logic.

#[cfg(any(test, all(feature = "esp32c6", target_arch = "riscv32")))]
pub(crate) const USER_PURPOSE: u8 = 0;
#[cfg(any(test, all(feature = "esp32c6", target_arch = "riscv32")))]
pub(crate) const HMAC_UP_PURPOSE: u8 = 8;

/// A chip-specific HMAC key ID, not an absolute eFuse block number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyId(u8);

impl KeyId {
    /// Return the HMAC key ID for persistence with the selected chip.
    pub const fn as_u8(self) -> u8 {
        self.0
    }

    #[cfg(any(test, all(feature = "esp32c6", target_arch = "riscv32")))]
    pub(crate) const fn new(id: u8) -> Self {
        Self(id)
    }
}

impl From<KeyId> for u8 {
    fn from(key_id: KeyId) -> Self {
        key_id.as_u8()
    }
}

/// Assessment of a key block for HMAC use or future provisioning.
/// Compatibility does not establish key provenance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum KeyBlockAvailability {
    /// The chip reports a usable, protected HMAC-upstream key.
    Compatible,
    /// Appears empty and unlocked; this does not prove a burn is safe.
    ProvisioningCandidate,
    /// The key block has another purpose or contains data.
    Occupied,
    /// The key block's configuration prevents provisioning.
    Locked,
    /// Protection, contents, or encoding cannot be trusted.
    Uncertain,
}

/// Inspection result for one HMAC key block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyBlockInfo {
    key_id: KeyId,
    availability: KeyBlockAvailability,
}

impl KeyBlockInfo {
    pub const fn key_id(&self) -> KeyId {
        self.key_id
    }

    /// Return the key block's availability for HMAC use or provisioning.
    pub const fn availability(&self) -> KeyBlockAvailability {
        self.availability
    }

    #[cfg(any(test, all(feature = "esp32c6", target_arch = "riscv32")))]
    pub(crate) const fn new(key_id: KeyId, availability: KeyBlockAvailability) -> Self {
        Self {
            key_id,
            availability,
        }
    }
}

/// A commissioning recommendation, not authorization to reuse or program a key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Recommendation {
    Existing(KeyId),
    ProvisioningCandidate(KeyId),
}

/// Failure to inspect, select, or use a key block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    InvalidKeyId(u8),
    KeyBlockUnavailable {
        key_id: KeyId,
        availability: KeyBlockAvailability,
    },
    PurposeMismatch,
    Uncertain,
    NoAvailableKeyBlock,
}

/// Inspection inputs for a key block. On ESP32-C6, the associated purpose and
/// protection parameters are in BLOCK0, and RD_DIS write protection is global.
#[cfg(any(test, all(feature = "esp32c6", target_arch = "riscv32")))]
pub(crate) struct KeyBlockStatus {
    pub purpose: u8,
    pub read_locked: bool,
    pub block_locked: bool,
    pub purpose_locked: bool,
    pub read_lock_locked: bool,
    pub encoding_error: bool,
    pub empty: Option<bool>,
}

#[cfg(any(test, all(feature = "esp32c6", target_arch = "riscv32")))]
pub(crate) fn classify(status: KeyBlockStatus) -> KeyBlockAvailability {
    if status.encoding_error {
        return KeyBlockAvailability::Uncertain;
    }
    if status.purpose == HMAC_UP_PURPOSE {
        return if status.read_locked && status.block_locked && status.purpose_locked {
            KeyBlockAvailability::Compatible
        } else {
            KeyBlockAvailability::Uncertain
        };
    }
    if status.purpose != USER_PURPOSE {
        return KeyBlockAvailability::Occupied;
    }
    if status.read_locked {
        return KeyBlockAvailability::Uncertain;
    }
    match status.empty {
        Some(false) => KeyBlockAvailability::Occupied,
        Some(true) if status.block_locked || status.purpose_locked || status.read_lock_locked => {
            KeyBlockAvailability::Locked
        }
        Some(true) => KeyBlockAvailability::ProvisioningCandidate,
        None => KeyBlockAvailability::Uncertain,
    }
}

#[cfg(any(test, all(feature = "esp32c6", target_arch = "riscv32")))]
pub(crate) fn require_compatible(info: KeyBlockInfo) -> Result<(), Error> {
    if info.availability() == KeyBlockAvailability::Compatible {
        Ok(())
    } else {
        Err(Error::KeyBlockUnavailable {
            key_id: info.key_id(),
            availability: info.availability(),
        })
    }
}

#[cfg(any(test, all(feature = "esp32c6", target_arch = "riscv32")))]
pub(crate) fn resolve_key_id(
    id: u8,
    mut key_ids: impl Iterator<Item = KeyId>,
) -> Result<KeyId, Error> {
    key_ids
        .find(|key_id| key_id.as_u8() == id)
        .ok_or(Error::InvalidKeyId(id))
}

#[cfg(any(test, all(feature = "esp32c6", target_arch = "riscv32")))]
pub(crate) fn recommend(
    key_blocks: impl IntoIterator<Item = Result<KeyBlockInfo, Error>>,
) -> Result<Recommendation, Error> {
    let mut candidate = None;
    let mut uncertain = false;
    for info in key_blocks {
        let info = info?;
        match info.availability() {
            KeyBlockAvailability::Compatible => return Ok(Recommendation::Existing(info.key_id())),
            KeyBlockAvailability::ProvisioningCandidate => {
                if candidate.is_none() {
                    candidate = Some(info.key_id());
                }
            }
            KeyBlockAvailability::Uncertain => uncertain = true,
            KeyBlockAvailability::Occupied | KeyBlockAvailability::Locked => {}
        }
    }
    if uncertain {
        return Err(Error::Uncertain);
    }
    candidate
        .map(Recommendation::ProvisioningCandidate)
        .ok_or(Error::NoAvailableKeyBlock)
}

#[cfg(test)]
mod tests {
    use super::*;

    const OTHER_PURPOSE: u8 = 4;

    struct FakeBackend<'a> {
        entries: &'a [(u8, KeyBlockAvailability)],
        priority: &'a [u8],
    }

    impl FakeBackend<'_> {
        fn key_ids(&self) -> impl Iterator<Item = KeyId> + '_ {
            self.entries.iter().map(|(id, _)| KeyId::new(*id))
        }

        fn inspect(&self, key_id: KeyId) -> Result<KeyBlockInfo, Error> {
            let (_, availability) = self
                .entries
                .iter()
                .find(|(id, _)| *id == key_id.as_u8())
                .ok_or(Error::InvalidKeyId(key_id.as_u8()))?;
            Ok(KeyBlockInfo::new(key_id, *availability))
        }

        fn recommend_key_block(&self) -> Result<Recommendation, Error> {
            recommend(self.priority.iter().map(|id| {
                let key_id = resolve_key_id(*id, self.key_ids())?;
                self.inspect(key_id)
            }))
        }
    }

    fn info(id: u8, availability: KeyBlockAvailability) -> Result<KeyBlockInfo, Error> {
        Ok(KeyBlockInfo::new(KeyId::new(id), availability))
    }

    #[test]
    fn fake_backends_use_the_same_contract_with_different_blocks_and_priorities() {
        let four_blocks = [
            (2, KeyBlockAvailability::ProvisioningCandidate),
            (7, KeyBlockAvailability::Compatible),
            (3, KeyBlockAvailability::Compatible),
            (9, KeyBlockAvailability::Locked),
        ];
        let four = FakeBackend {
            entries: &four_blocks,
            priority: &[2, 7, 3, 9],
        };
        let key_id = resolve_key_id(7, four.key_ids()).unwrap();
        assert_eq!(u8::from(key_id), 7);
        assert_eq!(
            four.inspect(key_id).unwrap().availability(),
            KeyBlockAvailability::Compatible
        );
        assert_eq!(
            resolve_key_id(0, four.key_ids()),
            Err(Error::InvalidKeyId(0))
        );
        assert_eq!(
            four.recommend_key_block(),
            Ok(Recommendation::Existing(key_id))
        );

        let seven_blocks = [
            (0, KeyBlockAvailability::Locked),
            (4, KeyBlockAvailability::ProvisioningCandidate),
            (1, KeyBlockAvailability::Occupied),
            (5, KeyBlockAvailability::ProvisioningCandidate),
            (2, KeyBlockAvailability::Locked),
            (6, KeyBlockAvailability::Occupied),
            (3, KeyBlockAvailability::Locked),
        ];
        let seven = FakeBackend {
            entries: &seven_blocks,
            priority: &[0, 4, 1, 5, 2, 6, 3],
        };
        assert_eq!(
            seven.recommend_key_block(),
            Ok(Recommendation::ProvisioningCandidate(KeyId::new(4)))
        );
    }

    #[test]
    fn c6_priority_prefers_highest_compatible_or_candidate() {
        let availabilities = [
            KeyBlockAvailability::ProvisioningCandidate,
            KeyBlockAvailability::Compatible,
            KeyBlockAvailability::ProvisioningCandidate,
            KeyBlockAvailability::Locked,
            KeyBlockAvailability::Compatible,
            KeyBlockAvailability::ProvisioningCandidate,
        ];
        let in_c6_priority = || {
            (0..6)
                .rev()
                .map(|id| info(id, availabilities[usize::from(id)]))
        };
        assert_eq!(
            recommend(in_c6_priority()),
            Ok(Recommendation::Existing(KeyId::new(4)))
        );
        assert_eq!(
            recommend(
                (0..6)
                    .rev()
                    .map(|id| info(id, KeyBlockAvailability::ProvisioningCandidate))
            ),
            Ok(Recommendation::ProvisioningCandidate(KeyId::new(5)))
        );
    }

    #[test]
    fn uncertain_and_failed_inspections_block_new_candidates() {
        assert_eq!(
            recommend([
                info(5, KeyBlockAvailability::ProvisioningCandidate),
                info(1, KeyBlockAvailability::Uncertain)
            ]),
            Err(Error::Uncertain)
        );
        assert_eq!(
            recommend([
                info(5, KeyBlockAvailability::ProvisioningCandidate),
                Err(Error::InvalidKeyId(1))
            ]),
            Err(Error::InvalidKeyId(1))
        );
        assert_eq!(
            recommend([info(0, KeyBlockAvailability::Locked)]),
            Err(Error::NoAvailableKeyBlock)
        );
        assert_eq!(
            recommend([
                info(5, KeyBlockAvailability::Uncertain),
                info(1, KeyBlockAvailability::Compatible)
            ]),
            Ok(Recommendation::Existing(KeyId::new(1)))
        );
    }

    #[test]
    fn pinned_key_block_must_itself_be_compatible() {
        let key_id = KeyId::new(2);
        assert_eq!(
            require_compatible(KeyBlockInfo::new(key_id, KeyBlockAvailability::Uncertain)),
            Err(Error::KeyBlockUnavailable {
                key_id,
                availability: KeyBlockAvailability::Uncertain,
            })
        );
        assert_eq!(
            require_compatible(KeyBlockInfo::new(key_id, KeyBlockAvailability::Compatible)),
            Ok(())
        );
    }

    #[test]
    fn classifies_protection_and_encoding_states() {
        let mut status = KeyBlockStatus {
            purpose: USER_PURPOSE,
            read_locked: false,
            block_locked: false,
            purpose_locked: false,
            read_lock_locked: false,
            encoding_error: false,
            empty: Some(true),
        };
        assert_eq!(
            classify(KeyBlockStatus { ..status }),
            KeyBlockAvailability::ProvisioningCandidate
        );
        status.empty = Some(false);
        assert_eq!(
            classify(KeyBlockStatus { ..status }),
            KeyBlockAvailability::Occupied
        );
        status.empty = Some(true);
        status.read_lock_locked = true;
        assert_eq!(
            classify(KeyBlockStatus { ..status }),
            KeyBlockAvailability::Locked
        );
        status.purpose = HMAC_UP_PURPOSE;
        status.read_locked = true;
        status.block_locked = true;
        status.purpose_locked = true;
        assert_eq!(
            classify(KeyBlockStatus { ..status }),
            KeyBlockAvailability::Compatible
        );
        status.purpose_locked = false;
        assert_eq!(
            classify(KeyBlockStatus { ..status }),
            KeyBlockAvailability::Uncertain
        );
        status.purpose_locked = true;
        status.encoding_error = true;
        assert_eq!(classify(status), KeyBlockAvailability::Uncertain);
    }

    #[test]
    fn incomplete_hmac_protection_is_never_compatible() {
        let protected = || KeyBlockStatus {
            purpose: HMAC_UP_PURPOSE,
            read_locked: true,
            block_locked: true,
            purpose_locked: true,
            read_lock_locked: false,
            encoding_error: false,
            empty: None,
        };
        assert_eq!(
            classify(KeyBlockStatus {
                read_locked: false,
                ..protected()
            }),
            KeyBlockAvailability::Uncertain
        );
        assert_eq!(
            classify(KeyBlockStatus {
                block_locked: false,
                ..protected()
            }),
            KeyBlockAvailability::Uncertain
        );
        assert_eq!(
            classify(KeyBlockStatus {
                purpose_locked: false,
                ..protected()
            }),
            KeyBlockAvailability::Uncertain
        );
    }

    #[test]
    fn empty_user_blocks_fail_closed_on_locks_and_unknown_contents() {
        let empty = || KeyBlockStatus {
            purpose: USER_PURPOSE,
            read_locked: false,
            block_locked: false,
            purpose_locked: false,
            read_lock_locked: false,
            encoding_error: false,
            empty: Some(true),
        };
        assert_eq!(
            classify(KeyBlockStatus {
                block_locked: true,
                ..empty()
            }),
            KeyBlockAvailability::Locked
        );
        assert_eq!(
            classify(KeyBlockStatus {
                purpose_locked: true,
                ..empty()
            }),
            KeyBlockAvailability::Locked
        );
        assert_eq!(
            classify(KeyBlockStatus {
                read_locked: true,
                empty: None,
                ..empty()
            }),
            KeyBlockAvailability::Uncertain
        );
        assert_eq!(
            classify(KeyBlockStatus {
                empty: None,
                ..empty()
            }),
            KeyBlockAvailability::Uncertain
        );
        assert_eq!(
            classify(KeyBlockStatus {
                purpose: OTHER_PURPOSE,
                empty: None,
                ..empty()
            }),
            KeyBlockAvailability::Occupied
        );
    }
}
