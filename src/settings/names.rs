//! Non-secret device names stored independently of Wi-Fi credentials.

use crc::{CRC_32_ISO_HDLC, Crc};
use heapless::String;

use super::{PartitionError, PartitionInfo};

pub const HOSTNAME_CAPACITY: usize = 32;
pub const DEVICE_NAME_CAPACITY: usize = 22;
pub const RECORD_SIZE: usize = 512;
const MAGIC: [u8; 4] = *b"MWN1";
const VERSION: u8 = 1;
const HEADER_SIZE: usize = 19;
const CHECKSUM: Crc<u32> = Crc::<u32>::new(&CRC_32_ISO_HDLC);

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
    VerificationFailed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Names {
    hostname: String<HOSTNAME_CAPACITY>,
    device_name: String<DEVICE_NAME_CAPACITY>,
}

impl Default for Names {
    fn default() -> Self {
        Self::new("m5weatherrelay", "M5WeatherRelay").expect("default names are valid")
    }
}

impl Names {
    pub fn new(hostname: &str, device_name: &str) -> Result<Self, NameError> {
        if hostname.is_empty()
            || hostname.len() > HOSTNAME_CAPACITY
            || hostname.split('.').any(|label| {
                label.is_empty()
                    || label.starts_with('-')
                    || label.ends_with('-')
                    || !label
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            })
        {
            return Err(NameError::Hostname);
        }
        if device_name.is_empty()
            || device_name.len() > DEVICE_NAME_CAPACITY
            || device_name.chars().any(char::is_control)
        {
            return Err(NameError::DeviceName);
        }
        Ok(Self {
            hostname: String::try_from(hostname).map_err(|_| NameError::Hostname)?,
            device_name: String::try_from(device_name).map_err(|_| NameError::DeviceName)?,
        })
    }

    pub fn hostname(&self) -> &str {
        &self.hostname
    }

    pub fn device_name(&self) -> &str {
        &self.device_name
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameError {
    Hostname,
    DeviceName,
}

pub fn partition_offset<I: Iterator<Item = PartitionInfo>>(
    partitions: impl Fn() -> I,
    capacity: u32,
) -> Result<u32, PartitionError> {
    let is_names = |entry: &PartitionInfo| {
        entry.label.starts_with(b"names")
            && entry.label[5..]
                .iter()
                .all(|byte| *byte == 0 || *byte == 0xff)
    };
    let mut matching = partitions().filter(is_names);
    let partition = matching.next().ok_or(PartitionError::Missing)?;
    let end = partition
        .offset
        .checked_add(partition.size)
        .ok_or(PartitionError::Invalid)?;
    if matching.next().is_some()
        || partition.kind != 1
        || partition.subtype != 6
        || partition.flags & 0x03 != 0
        || partition.offset != 0xb000
        || partition.size != 0x2000
        || end > capacity
    {
        return Err(PartitionError::Invalid);
    }
    for other in partitions().filter(|entry| !is_names(entry)) {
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

pub struct Loaded {
    pub names: Names,
    pub recovered_corrupt_slot: bool,
    generation: u64,
    slot: usize,
}

enum ReadRecord {
    Empty,
    Invalid,
    Valid(u64, Names),
}

pub fn load<S: Slots>(slots: &mut S) -> Result<Option<Loaded>, Error<S::Error>> {
    let first = read_slot(slots, 0)?;
    let second = read_slot(slots, 1)?;
    let (generation, names, slot, recovered_corrupt_slot) = match (first, second) {
        (ReadRecord::Empty, ReadRecord::Empty) => return Ok(None),
        (ReadRecord::Invalid, ReadRecord::Invalid | ReadRecord::Empty)
        | (ReadRecord::Empty, ReadRecord::Invalid) => return Err(Error::Corrupt),
        (ReadRecord::Valid(g, n), ReadRecord::Empty) => (g, n, 0, false),
        (ReadRecord::Empty, ReadRecord::Valid(g, n)) => (g, n, 1, false),
        (ReadRecord::Valid(g, n), ReadRecord::Invalid) => (g, n, 0, true),
        (ReadRecord::Invalid, ReadRecord::Valid(g, n)) => (g, n, 1, true),
        (ReadRecord::Valid(g1, n1), ReadRecord::Valid(g2, n2)) => {
            if g1 == g2 {
                return Err(Error::ConflictingRecords);
            }
            if g1 > g2 {
                (g1, n1, 0, false)
            } else {
                (g2, n2, 1, false)
            }
        }
    };
    Ok(Some(Loaded {
        names,
        recovered_corrupt_slot,
        generation,
        slot,
    }))
}

pub fn save<S: Slots>(slots: &mut S, names: &Names) -> Result<(), Error<S::Error>> {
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
    buffer[..4].copy_from_slice(&MAGIC);
    buffer[4] = VERSION;
    buffer[5..13].copy_from_slice(&generation.to_le_bytes());
    buffer[13] = names.hostname.len() as u8;
    buffer[14] = names.device_name.len() as u8;
    let end = HEADER_SIZE + names.hostname.len() + names.device_name.len();
    buffer[HEADER_SIZE..HEADER_SIZE + names.hostname.len()]
        .copy_from_slice(names.hostname.as_bytes());
    buffer[HEADER_SIZE + names.hostname.len()..end].copy_from_slice(names.device_name.as_bytes());
    let checksum = checksum(&buffer, end);
    buffer[15..19].copy_from_slice(&checksum.to_le_bytes());
    slots.write(target, &buffer).map_err(Error::Backend)?;
    match read_slot(slots, target)? {
        ReadRecord::Valid(g, stored) if g == generation && stored == *names => Ok(()),
        _ => Err(Error::VerificationFailed),
    }
}

fn read_slot<S: Slots>(slots: &mut S, slot: usize) -> Result<ReadRecord, Error<S::Error>> {
    let mut buffer = [0; RECORD_SIZE];
    if !slots.read(slot, &mut buffer).map_err(Error::Backend)? {
        return Ok(ReadRecord::Empty);
    }
    Ok(decode(&buffer).map_or(ReadRecord::Invalid, |(g, n)| ReadRecord::Valid(g, n)))
}

fn decode(buffer: &[u8; RECORD_SIZE]) -> Option<(u64, Names)> {
    if buffer[..4] != MAGIC || buffer[4] != VERSION {
        return None;
    }
    let generation = u64::from_le_bytes(buffer[5..13].try_into().ok()?);
    let host_end = HEADER_SIZE + usize::from(buffer[13]);
    let end = host_end + usize::from(buffer[14]);
    if generation == 0
        || end > RECORD_SIZE
        || checksum(buffer, end) != u32::from_le_bytes(buffer[15..19].try_into().ok()?)
    {
        return None;
    }
    let hostname = core::str::from_utf8(&buffer[HEADER_SIZE..host_end]).ok()?;
    let name = core::str::from_utf8(&buffer[host_end..end]).ok()?;
    Some((generation, Names::new(hostname, name).ok()?))
}

fn checksum(buffer: &[u8; RECORD_SIZE], end: usize) -> u32 {
    let mut digest = CHECKSUM.digest();
    digest.update(&buffer[..15]);
    digest.update(&buffer[HEADER_SIZE..end]);
    digest.finalize()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Mock {
        records: [Option<[u8; RECORD_SIZE]>; 2],
        fail_write: bool,
    }

    impl Slots for Mock {
        type Error = ();
        fn read(&mut self, slot: usize, record: &mut [u8; RECORD_SIZE]) -> Result<bool, ()> {
            if let Some(data) = self.records[slot] {
                *record = data;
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
    fn validates_names_and_lengths() {
        assert!(Names::new("relay-1.local", "Weather relay").is_ok());
        for hostname in ["", "-a", "a-", "a..b", "a_b", "a.", &"a".repeat(33)] {
            assert_eq!(Names::new(hostname, "relay"), Err(NameError::Hostname));
        }
        for name in ["", "bad\nname", &"a".repeat(23)] {
            assert_eq!(Names::new("relay", name), Err(NameError::DeviceName));
        }
    }

    #[test]
    fn persists_and_recovers_names() {
        let mut slots = Mock::default();
        let first = Names::default();
        let second = Names::new("another", "Weather").unwrap();
        assert!(load(&mut slots).unwrap().is_none());
        save(&mut slots, &first).unwrap();
        slots.fail_write = true;
        assert_eq!(save(&mut slots, &second), Err(Error::Backend(())));
        let recovered = load(&mut slots).unwrap().unwrap();
        assert_eq!(recovered.names, first);
        assert!(recovered.recovered_corrupt_slot);
        slots.fail_write = false;
        save(&mut slots, &second).unwrap();
        assert_eq!(load(&mut slots).unwrap().unwrap().names, second);
    }

    #[test]
    fn validates_plaintext_partition_boundaries_and_flags() {
        fn partition(label: &[u8], offset: u32, size: u32, flags: u32) -> PartitionInfo {
            let mut stored_label = [0; 16];
            stored_label[..label.len()].copy_from_slice(label);
            PartitionInfo {
                label: stored_label,
                kind: 1,
                subtype: 6,
                offset,
                size,
                flags,
            }
        }
        let names = partition(b"names", 0xb000, 0x2000, 0);
        let settings = partition(b"settings", 0x9000, 0x2000, 1);
        assert_eq!(
            partition_offset(|| [names, settings].into_iter(), 0x1000000),
            Ok(0xb000)
        );
        assert_eq!(
            partition_offset(|| [settings].into_iter(), 0x1000000),
            Err(PartitionError::Missing)
        );
        for invalid in [
            PartitionInfo { flags: 1, ..names },
            PartitionInfo { flags: 2, ..names },
            PartitionInfo {
                offset: 0xa000,
                ..names
            },
            PartitionInfo {
                size: 0x1000,
                ..names
            },
        ] {
            assert_eq!(
                partition_offset(|| [invalid, settings].into_iter(), 0x1000000),
                Err(PartitionError::Invalid)
            );
        }
        assert_eq!(
            partition_offset(|| [names, names].into_iter(), 0x1000000),
            Err(PartitionError::Invalid)
        );
        assert_eq!(
            partition_offset(
                || [names, partition(b"other", 0xc000, 0x1000, 0)].into_iter(),
                0x1000000
            ),
            Err(PartitionError::Invalid)
        );
    }

    #[test]
    fn detects_corrupt_and_conflicting_records() {
        let mut slots = Mock::default();
        save(&mut slots, &Names::default()).unwrap();
        slots.records[1] = slots.records[0];
        assert!(matches!(load(&mut slots), Err(Error::ConflictingRecords)));
        slots.records[1].as_mut().unwrap()[HEADER_SIZE] ^= 1;
        assert!(load(&mut slots).unwrap().unwrap().recovered_corrupt_slot);
        slots.records[0].as_mut().unwrap()[HEADER_SIZE] ^= 1;
        assert!(matches!(load(&mut slots), Err(Error::Corrupt)));
    }
}
