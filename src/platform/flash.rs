//! Flash partition-table access and hardware-neutral partition descriptions.

#[derive(Clone, Copy)]
pub struct PartitionInfo {
    pub label: [u8; 16],
    pub kind: u8,
    pub subtype: u8,
    pub offset: u32,
    pub size: u32,
    pub flags: u32,
}

#[cfg(target_arch = "riscv32")]
use esp_bootloader_esp_idf::partitions::{self, PartitionTable};
#[cfg(target_arch = "riscv32")]
pub use esp_bootloader_esp_idf::partitions::{Error, PARTITION_TABLE_MAX_LEN};
#[cfg(target_arch = "riscv32")]
pub use esp_storage::{FlashStorage as Flash, FlashStorageError as FlashError};

#[cfg(target_arch = "riscv32")]
pub struct Partitions<'a>(PartitionTable<'a>);

#[cfg(target_arch = "riscv32")]
impl Partitions<'_> {
    pub fn iter(&self) -> impl Iterator<Item = PartitionInfo> {
        self.0.iter().map(|entry| PartitionInfo {
            label: entry
                .label()
                .try_into()
                .expect("partition labels are 16 bytes"),
            kind: entry.raw_type(),
            subtype: entry.raw_subtype(),
            offset: entry.offset(),
            size: entry.len(),
            // The published bootloader crate reverses the ESP-IDF flag bits.
            flags: entry.flags(),
        })
    }
}

#[cfg(target_arch = "riscv32")]
pub fn read_partitions<'a>(
    flash: &mut Flash<'_>,
    buffer: &'a mut [u8],
) -> Result<Partitions<'a>, Error> {
    partitions::read_partition_table(flash, buffer).map(Partitions)
}
