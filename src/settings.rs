//! Versioned, power-loss-resistant configuration records.

use crc::{CRC_32_ISO_HDLC, Crc};
use serde::{Deserialize, Serialize};
use zeroize::Zeroize;

use improv_wifi_embedded::Credentials;

pub const RECORD_SIZE: usize = 512;
const MAGIC: [u8; 4] = *b"MWR1";
const VERSION: u8 = 1;
const HEADER_SIZE: usize = 19;
const CHECKSUM: Crc<u32> = Crc::<u32>::new(&CRC_32_ISO_HDLC);

#[derive(Clone, Copy)]
pub struct PartitionInfo {
    pub label: [u8; 16],
    pub kind: u8,
    pub subtype: u8,
    pub offset: u32,
    pub size: u32,
    pub flags: u32,
}

#[derive(Debug, PartialEq, Eq)]
pub enum PartitionError {
    Missing,
    Invalid,
}

pub fn settings_offset<I: Iterator<Item = PartitionInfo>>(
    partitions: impl Fn() -> I,
    capacity: u32,
) -> Result<u32, PartitionError> {
    let is_settings = |entry: &PartitionInfo| {
        entry.label.starts_with(b"settings")
            && entry.label[8..]
                .iter()
                .all(|byte| *byte == 0 || *byte == 0xff)
    };
    let mut matching = partitions().filter(is_settings);
    let partition = matching.next().ok_or(PartitionError::Missing)?;
    let end = partition
        .offset
        .checked_add(partition.size)
        .ok_or(PartitionError::Invalid)?;
    if matching.next().is_some()
        || partition.kind != 1
        || partition.subtype != 6
        || partition.flags & 0x01 == 0
        || partition.flags & 0x02 != 0
        || partition.offset != 0x9000
        || partition.size != 0x2000
        || end > capacity
    {
        return Err(PartitionError::Invalid);
    }
    for other in partitions().filter(|entry| !is_settings(entry)) {
        let other_end = other
            .offset
            .checked_add(other.size)
            .ok_or(PartitionError::Invalid)?;
        if partition.offset < other_end && other.offset < end {
            return Err(PartitionError::Invalid);
        }
    }
    Ok(partition.offset)
}

pub trait Slots {
    type Error;

    /// Returns false only when the entire physical slot is erased.
    fn read(&mut self, slot: usize, record: &mut [u8; RECORD_SIZE]) -> Result<bool, Self::Error>;
    fn write(&mut self, slot: usize, record: &[u8; RECORD_SIZE]) -> Result<(), Self::Error>;
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error<E> {
    Backend(E),
    Corrupt,
    ConflictingRecords,
    GenerationExhausted,
    RecordTooLarge,
    VerificationFailed,
}

pub struct Loaded {
    pub wifi: Credentials,
    pub recovered_corrupt_slot: bool,
    generation: u64,
    slot: usize,
}

#[derive(Serialize, Deserialize)]
struct Wifi<'a> {
    ssid: &'a str,
    password: &'a str,
}

#[derive(Serialize, Deserialize)]
struct Config<'a> {
    #[serde(borrow)]
    wifi: Wifi<'a>,
}

struct Record {
    generation: u64,
    wifi: Credentials,
}

enum ReadRecord {
    Empty,
    Invalid,
    Valid(Record),
}

pub fn load<S: Slots>(slots: &mut S) -> Result<Option<Loaded>, Error<S::Error>> {
    let first = read_slot(slots, 0)?;
    let second = read_slot(slots, 1)?;
    match (first, second) {
        (ReadRecord::Empty, ReadRecord::Empty) => Ok(None),
        (ReadRecord::Invalid, ReadRecord::Invalid | ReadRecord::Empty)
        | (ReadRecord::Empty, ReadRecord::Invalid) => Err(Error::Corrupt),
        (ReadRecord::Valid(record), ReadRecord::Empty) => Ok(Some(loaded(record, 0, false))),
        (ReadRecord::Empty, ReadRecord::Valid(record)) => Ok(Some(loaded(record, 1, false))),
        (ReadRecord::Valid(record), ReadRecord::Invalid) => Ok(Some(loaded(record, 0, true))),
        (ReadRecord::Invalid, ReadRecord::Valid(record)) => Ok(Some(loaded(record, 1, true))),
        (ReadRecord::Valid(first), ReadRecord::Valid(second)) => {
            if first.generation == second.generation {
                return Err(Error::ConflictingRecords);
            }
            if first.generation > second.generation {
                Ok(Some(loaded(first, 0, false)))
            } else {
                Ok(Some(loaded(second, 1, false)))
            }
        }
    }
}

pub fn save<S: Slots>(slots: &mut S, wifi: &Credentials) -> Result<(), Error<S::Error>> {
    let current = load(slots)?;
    let generation = match &current {
        Some(record) => record
            .generation
            .checked_add(1)
            .ok_or(Error::GenerationExhausted)?,
        None => 1,
    };
    let target = current.map_or(0, |record| 1 - record.slot);
    let mut buffer = [0u8; RECORD_SIZE];
    let config = Config {
        wifi: Wifi {
            ssid: wifi.ssid(),
            password: wifi.password(),
        },
    };
    let payload_length = match postcard::to_slice(&config, &mut buffer[HEADER_SIZE..]) {
        Ok(payload) => payload.len(),
        Err(_) => {
            buffer.zeroize();
            return Err(Error::RecordTooLarge);
        }
    };
    buffer[..4].copy_from_slice(&MAGIC);
    buffer[4] = VERSION;
    buffer[5..13].copy_from_slice(&generation.to_le_bytes());
    buffer[13..15].copy_from_slice(&(payload_length as u16).to_le_bytes());
    let checksum = checksum(&buffer, payload_length);
    buffer[15..19].copy_from_slice(&checksum.to_le_bytes());
    let result = slots.write(target, &buffer).map_err(Error::Backend);
    buffer.zeroize();
    result?;

    match read_slot(slots, target)? {
        ReadRecord::Valid(record) if record.generation == generation && record.wifi == *wifi => {
            Ok(())
        }
        _ => Err(Error::VerificationFailed),
    }
}

fn loaded(record: Record, slot: usize, recovered_corrupt_slot: bool) -> Loaded {
    Loaded {
        wifi: record.wifi,
        recovered_corrupt_slot,
        generation: record.generation,
        slot,
    }
}

fn read_slot<S: Slots>(slots: &mut S, slot: usize) -> Result<ReadRecord, Error<S::Error>> {
    let mut buffer = [0u8; RECORD_SIZE];
    let present = match slots.read(slot, &mut buffer) {
        Ok(present) => present,
        Err(error) => {
            buffer.zeroize();
            return Err(Error::Backend(error));
        }
    };
    let record = if present {
        decode(&buffer).map_or(ReadRecord::Invalid, ReadRecord::Valid)
    } else {
        ReadRecord::Empty
    };
    buffer.zeroize();
    Ok(record)
}

fn decode(buffer: &[u8; RECORD_SIZE]) -> Option<Record> {
    if buffer[..4] != MAGIC || buffer[4] != VERSION {
        return None;
    }
    let generation = u64::from_le_bytes(buffer[5..13].try_into().ok()?);
    let length = usize::from(u16::from_le_bytes(buffer[13..15].try_into().ok()?));
    let expected = u32::from_le_bytes(buffer[15..19].try_into().ok()?);
    if generation == 0 || length > RECORD_SIZE - HEADER_SIZE || checksum(buffer, length) != expected
    {
        return None;
    }
    let config: Config<'_> =
        postcard::from_bytes(&buffer[HEADER_SIZE..HEADER_SIZE + length]).ok()?;
    let wifi = Credentials::new(config.wifi.ssid, config.wifi.password).ok()?;
    Some(Record { generation, wifi })
}

fn checksum(buffer: &[u8; RECORD_SIZE], payload_length: usize) -> u32 {
    let mut digest = CHECKSUM.digest();
    digest.update(&buffer[..15]);
    digest.update(&buffer[HEADER_SIZE..HEADER_SIZE + payload_length]);
    digest.finalize()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn partition(label: &[u8], offset: u32, size: u32) -> PartitionInfo {
        let mut name = [0; 16];
        name[..label.len()].copy_from_slice(label);
        PartitionInfo {
            label: name,
            kind: 1,
            subtype: 6,
            offset,
            size,
            flags: 1,
        }
    }

    #[test]
    fn validates_settings_partition_against_esp_idf_flags_and_overlap() {
        let settings = partition(b"settings", 0x9000, 0x2000);
        let app = PartitionInfo {
            kind: 0,
            subtype: 0,
            flags: 0,
            ..partition(b"factory", 0x10000, 0x3f0000)
        };
        assert_eq!(
            settings_offset(|| [settings, app].into_iter(), 0x1000000),
            Ok(0x9000)
        );
        assert_eq!(
            settings_offset(|| [app].into_iter(), 0x1000000),
            Err(PartitionError::Missing)
        );
        for invalid in [
            PartitionInfo {
                flags: 0,
                ..settings
            },
            PartitionInfo {
                flags: 2,
                ..settings
            },
            PartitionInfo {
                flags: 3,
                ..settings
            },
            PartitionInfo {
                kind: 0,
                ..settings
            },
            PartitionInfo {
                subtype: 2,
                ..settings
            },
            PartitionInfo {
                offset: 0x10000,
                ..settings
            },
            PartitionInfo {
                size: 0x1000,
                ..settings
            },
        ] {
            assert_eq!(
                settings_offset(|| [invalid, app].into_iter(), 0x1000000),
                Err(PartitionError::Invalid)
            );
        }
        assert_eq!(
            settings_offset(|| [settings, settings].into_iter(), 0x1000000),
            Err(PartitionError::Invalid)
        );
        assert_eq!(
            settings_offset(
                || [settings, partition(b"other", 0xa000, 0x2000)].into_iter(),
                0x1000000
            ),
            Err(PartitionError::Invalid)
        );
        assert_eq!(
            settings_offset(
                || [settings, partition(b"other", u32::MAX, 2)].into_iter(),
                0x1000000
            ),
            Err(PartitionError::Invalid)
        );
        assert_eq!(
            settings_offset(|| [settings].into_iter(), 0xa000),
            Err(PartitionError::Invalid)
        );
    }

    #[derive(Default)]
    struct Mock {
        records: [Option<[u8; RECORD_SIZE]>; 2],
        fail_write: bool,
    }

    impl Slots for Mock {
        type Error = ();

        fn read(&mut self, slot: usize, record: &mut [u8; RECORD_SIZE]) -> Result<bool, ()> {
            if let Some(stored) = &self.records[slot] {
                record.copy_from_slice(stored);
                Ok(true)
            } else {
                Ok(false)
            }
        }

        fn write(&mut self, slot: usize, record: &[u8; RECORD_SIZE]) -> Result<(), ()> {
            if self.fail_write {
                self.records[slot] = Some([0; RECORD_SIZE]);
                return Err(());
            }
            self.records[slot] = Some(*record);
            Ok(())
        }
    }

    #[test]
    fn saves_and_replaces_wifi_credentials() {
        let mut slots = Mock::default();
        assert!(load(&mut slots).unwrap().is_none());
        let first = Credentials::new("first", "password1").unwrap();
        let second = Credentials::new("second", "password2").unwrap();
        save(&mut slots, &first).unwrap();
        assert_eq!(load(&mut slots).unwrap().unwrap().wifi, first);
        save(&mut slots, &second).unwrap();
        assert_eq!(load(&mut slots).unwrap().unwrap().wifi, second);
    }

    #[test]
    fn failed_write_preserves_previous_record_and_reports_recovery() {
        let mut slots = Mock::default();
        let first = Credentials::new("first", "password1").unwrap();
        save(&mut slots, &first).unwrap();
        slots.fail_write = true;
        assert_eq!(
            save(
                &mut slots,
                &Credentials::new("second", "password2").unwrap()
            ),
            Err(Error::Backend(()))
        );
        let loaded = load(&mut slots).unwrap().unwrap();
        assert_eq!(loaded.wifi, first);
        assert!(loaded.recovered_corrupt_slot);
    }

    #[test]
    fn corruption_is_never_treated_as_an_empty_store() {
        let mut slots = Mock::default();
        slots.records[0] = Some([0; RECORD_SIZE]);
        assert!(matches!(load(&mut slots), Err(Error::Corrupt)));
        assert_eq!(
            save(&mut slots, &Credentials::new("net", "").unwrap()),
            Err(Error::Corrupt)
        );
    }

    #[test]
    fn rejects_tampered_payload_and_conflicting_generations() {
        let mut slots = Mock::default();
        let wifi = Credentials::new("net", "password").unwrap();
        save(&mut slots, &wifi).unwrap();
        slots.records[1] = slots.records[0];
        assert!(matches!(load(&mut slots), Err(Error::ConflictingRecords)));
        slots.records[1].as_mut().unwrap()[HEADER_SIZE] ^= 1;
        let record = load(&mut slots).unwrap().unwrap();
        assert_eq!(record.wifi, wifi);
        assert!(record.recovered_corrupt_slot);
    }
}
