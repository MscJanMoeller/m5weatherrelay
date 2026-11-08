use esp_bootloader_esp_idf::partitions::{self, PARTITION_TABLE_MAX_LEN};
use esp_hal::peripherals::FLASH;
use esp_storage::{FlashStorage, FlashStorageError};
use m5weatherrelay::{
    name_settings,
    settings::{self, PartitionInfo, RECORD_SIZE, Slots},
};
use zeroize::Zeroize;

const SECTOR_SIZE: usize = FlashStorage::SECTOR_SIZE as usize;
pub enum Error {
    PartitionTable(partitions::Error),
    Partition(settings::PartitionError),
    Flash(FlashStorageError),
    InvalidSlot,
    Unavailable,
}

impl core::fmt::Debug for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::PartitionTable(error) => f.debug_tuple("PartitionTable").field(error).finish(),
            Self::Partition(error) => f.debug_tuple("Partition").field(error).finish(),
            Self::Flash(error) => f.debug_tuple("Flash").field(error).finish(),
            Self::InvalidSlot => f.write_str("InvalidSlot"),
            Self::Unavailable => f.write_str("Unavailable"),
        }
    }
}

pub struct FlashSlots {
    flash: FlashStorage<'static>,
    offset: Option<u32>,
    names_offset: Option<u32>,
}

impl FlashSlots {
    pub fn new(flash: FLASH<'static>) -> Result<Option<Self>, Error> {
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
        let offset = if esp_storage::flash_encryption() {
            Some(
                settings::settings_offset(entries, flash.capacity() as u32)
                    .map_err(Error::Partition)?,
            )
        } else {
            None
        };
        let names_offset = match name_settings::partition_offset(entries, flash.capacity() as u32) {
            Ok(offset) => Some(offset),
            Err(error) => {
                esp_println::println!("Settings: name storage is unavailable: {:?}", error);
                None
            }
        };
        Ok(Some(Self {
            flash,
            offset,
            names_offset,
        }))
    }

    pub fn wifi_available(&self) -> bool {
        self.offset.is_some()
    }

    pub fn names(&mut self) -> Option<NameSlots<'_>> {
        self.names_offset.map(|offset| NameSlots {
            flash: &mut self.flash,
            offset,
        })
    }

    fn slot_offset(&self, slot: usize) -> Result<u32, Error> {
        if slot >= 2 {
            return Err(Error::InvalidSlot);
        }
        Ok(self.offset.ok_or(Error::Unavailable)? + slot as u32 * SECTOR_SIZE as u32)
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

impl Slots for FlashSlots {
    type Error = Error;

    fn read(&mut self, slot: usize, record: &mut [u8; RECORD_SIZE]) -> Result<bool, Error> {
        let offset = self.slot_offset(slot)?;
        let mut sector = [0; SECTOR_SIZE];
        self.flash.read(offset, &mut sector).map_err(Error::Flash)?;
        if sector.iter().all(|byte| *byte == 0xff) {
            return Ok(false);
        }
        if let Err(error) = self.flash.read_encrypted(offset, &mut sector) {
            sector.zeroize();
            return Err(Error::Flash(error));
        }
        record.copy_from_slice(&sector[..RECORD_SIZE]);
        sector.zeroize();
        Ok(true)
    }

    fn write(&mut self, slot: usize, record: &[u8; RECORD_SIZE]) -> Result<(), Error> {
        let offset = self.slot_offset(slot)?;
        self.flash
            .write_encrypted(offset, record)
            .map_err(Error::Flash)
    }
}
