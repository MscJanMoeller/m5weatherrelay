//! Device settings and their persistence.

pub mod credentials;
#[cfg(target_arch = "riscv32")]
pub mod esp32c6;
pub mod names;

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
