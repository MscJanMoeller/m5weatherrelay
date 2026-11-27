//! eFuse register decoding and key-block inspection for ESP32-C6.

use crate::key_blocks::KeyBlockStatus;

// WR_DIS protection bits (TRM v1.2, Tables 6.3-1 and 6.3-3).
// Write-protects the RD_DIS read-protection field.
const WR_DIS_RD_DIS_BIT: usize = 0;
// Write-protects KEY_PURPOSE_0; subsequent key purposes use consecutive bits.
const WR_DIS_KEY_PURPOSE_0_BIT: usize = 8;
// Write-protects KEY0 data; subsequent key blocks use consecutive bits.
const WR_DIS_KEY0_DATA_BIT: usize = 23;

// RD_DIS and its error field begin at bit 0 of their respective registers.
const RD_REPEAT_DATA0_RD_DIS_BIT: usize = 0;
const RD_REPEAT_ERR0_RD_DIS_ERR_BIT: usize = 0;

// RD_REPEAT_ERR1 holds the first two four-bit KEY_PURPOSE_n_ERR fields;
// the remaining fields start at bit 0 of RD_REPEAT_ERR2 (TRM registers 6.97-6.98).
// Number of key-purpose error fields in RD_REPEAT_ERR1.
const RD_REPEAT_ERR1_KEY_PURPOSE_COUNT: usize = 2;
// Least significant bit of KEY_PURPOSE_0_ERR in RD_REPEAT_ERR1.
const RD_REPEAT_ERR1_KEY_PURPOSE_0_ERR_BIT: usize = 24;
// Width of each KEY_PURPOSE_n_ERR field.
const RD_REPEAT_KEY_PURPOSE_ERR_WIDTH: usize = 4;
// Unshifted mask for one KEY_PURPOSE_n_ERR field.
const RD_REPEAT_KEY_PURPOSE_ERR_MASK: u32 = 0x0f;

// Each key's RS error group combines a three-bit error count and one failure bit.
// RD_RS_ERR0 covers keys 0-4; RD_RS_ERR1 starts with key 5 (TRM registers 6.101-6.102).
// Number of key error groups in RD_RS_ERR0.
const RD_RS_ERR0_KEY_COUNT: usize = 5;
// Least significant bit of KEY0_ERR_NUM in RD_RS_ERR0.
const RD_RS_ERR0_KEY0_ERR_NUM_BIT: usize = 12;
// Width of one key's combined error count and failure bit.
const RD_RS_KEY_ERROR_GROUP_WIDTH: usize = 4;
// Unshifted mask for one key's error count and failure bit.
const RD_RS_KEY_ERROR_GROUP_MASK: u32 = 0x0f;

// Copied register values used to inspect any key block.
struct EfuseRegister {
    rd_wr_dis: u32,
    rd_repeat_data0: u32,
    rd_repeat_err0: u32,
    rd_repeat_err1: u32,
    rd_repeat_err2: u32,
    rd_rs_err0: u32,
    rd_rs_err1: u32,
}

impl EfuseRegister {
    fn status(&self, index: usize, purpose: u8) -> KeyBlockStatus {
        let purpose_errors = if index < RD_REPEAT_ERR1_KEY_PURPOSE_COUNT {
            (self.rd_repeat_err1
                >> (RD_REPEAT_ERR1_KEY_PURPOSE_0_ERR_BIT + index * RD_REPEAT_KEY_PURPOSE_ERR_WIDTH))
                & RD_REPEAT_KEY_PURPOSE_ERR_MASK
        } else {
            (self.rd_repeat_err2
                >> ((index - RD_REPEAT_ERR1_KEY_PURPOSE_COUNT) * RD_REPEAT_KEY_PURPOSE_ERR_WIDTH))
                & RD_REPEAT_KEY_PURPOSE_ERR_MASK
        };
        let rs_errors = if index < RD_RS_ERR0_KEY_COUNT {
            (self.rd_rs_err0 >> (RD_RS_ERR0_KEY0_ERR_NUM_BIT + index * RD_RS_KEY_ERROR_GROUP_WIDTH))
                & RD_RS_KEY_ERROR_GROUP_MASK
        } else {
            self.rd_rs_err1 & RD_RS_KEY_ERROR_GROUP_MASK
        };
        KeyBlockStatus {
            purpose,
            read_locked: self.rd_repeat_data0 & (1 << (RD_REPEAT_DATA0_RD_DIS_BIT + index)) != 0,
            block_locked: self.rd_wr_dis & (1 << (WR_DIS_KEY0_DATA_BIT + index)) != 0,
            purpose_locked: self.rd_wr_dis & (1 << (WR_DIS_KEY_PURPOSE_0_BIT + index)) != 0,
            read_lock_locked: self.rd_wr_dis & (1 << WR_DIS_RD_DIS_BIT) != 0,
            encoding_error: self.rd_repeat_err0 & (1 << (RD_REPEAT_ERR0_RD_DIS_ERR_BIT + index))
                != 0
                || purpose_errors != 0
                || rs_errors != 0,
            empty: None,
        }
    }
}

#[cfg(all(feature = "esp32c6", target_arch = "riscv32"))]
pub use hardware::{inspect, key_ids, recommend_key_block};

#[cfg(all(feature = "esp32c6", target_arch = "riscv32"))]
mod hardware {
    use super::EfuseRegister;
    use esp_hal::{
        efuse::{self, EfuseField},
        peripherals::EFUSE,
    };
    use zeroize::Zeroizing;

    use crate::{
        Error, KeyBlockInfo, KeyId, Recommendation,
        key_blocks::{USER_PURPOSE, classify, recommend, resolve_key_id},
    };

    // Number of ESP32-C6 key IDs, KEY0 through KEY5.
    const KEY_COUNT: u8 = 6;

    // Key-purpose eFuse fields in key ID order.
    const PURPOSES: [EfuseField; KEY_COUNT as usize] = [
        efuse::KEY_PURPOSE_0,
        efuse::KEY_PURPOSE_1,
        efuse::KEY_PURPOSE_2,
        efuse::KEY_PURPOSE_3,
        efuse::KEY_PURPOSE_4,
        efuse::KEY_PURPOSE_5,
    ];
    // Key data eFuse blocks in key ID order.
    const BLOCKS: [EfuseField; KEY_COUNT as usize] = [
        efuse::BLOCK_KEY0,
        efuse::BLOCK_KEY1,
        efuse::BLOCK_KEY2,
        efuse::BLOCK_KEY3,
        efuse::BLOCK_KEY4,
        efuse::BLOCK_KEY5,
    ];

    fn key_ids_in_order() -> impl DoubleEndedIterator<Item = KeyId> {
        (0..KEY_COUNT).map(KeyId::new)
    }

    /// Iterate over the selected chip's HMAC key IDs.
    pub fn key_ids() -> impl Iterator<Item = KeyId> {
        key_ids_in_order()
    }

    impl TryFrom<u8> for KeyId {
        type Error = Error;

        fn try_from(id: u8) -> Result<Self, Self::Error> {
            resolve_key_id(id, key_ids_in_order())
        }
    }

    /// Inspect the key block identified by `key_id` without reading a read-protected key.
    ///
    /// A candidate is not proof that its RS-coded block was never programmed.
    pub fn inspect(key_id: KeyId) -> Result<KeyBlockInfo, Error> {
        let index = usize::from(key_id.as_u8());
        let purpose_field = *PURPOSES
            .get(index)
            .ok_or(Error::InvalidKeyId(key_id.as_u8()))?;
        let block_field = *BLOCKS
            .get(index)
            .ok_or(Error::InvalidKeyId(key_id.as_u8()))?;
        let regs = EFUSE::regs();
        let registers = EfuseRegister {
            rd_wr_dis: regs.rd_wr_dis().read().bits(),
            rd_repeat_data0: regs.rd_repeat_data0().read().bits(),
            rd_repeat_err0: regs.rd_repeat_err0().read().bits(),
            rd_repeat_err1: regs.rd_repeat_err1().read().bits(),
            rd_repeat_err2: regs.rd_repeat_err2().read().bits(),
            rd_rs_err0: regs.rd_rs_err0().read().bits(),
            rd_rs_err1: regs.rd_rs_err1().read().bits(),
        };
        let purpose: u8 = efuse::read_field_le(purpose_field);
        let mut status = registers.status(index, purpose);
        if purpose == USER_PURPOSE && !status.read_locked && !status.encoding_error {
            let bytes = Zeroizing::new(efuse::read_field_le::<[u8; 32]>(block_field));
            status.empty = Some(bytes.iter().all(|byte| *byte == 0));
        }
        let availability = classify(status);
        Ok(KeyBlockInfo::new(key_id, availability))
    }

    /// Recommend a key block for commissioning without trusting or programming it.
    ///
    /// C6 prefers the highest compatible key ID, otherwise the highest candidate.
    pub fn recommend_key_block() -> Result<Recommendation, Error> {
        recommend(key_ids_in_order().rev().map(inspect))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::key_blocks::{KeyBlockAvailability, classify};

    // USER key purpose from the TRM, independent of the classifier.
    const TEST_USER_PURPOSE: u8 = 0;
    // HMAC upstream purpose from the TRM, independent of the classifier.
    const TEST_HMAC_UP_PURPOSE: u8 = 8;
    // WR_DIS bit that write-protects RD_DIS.
    const TEST_WR_DIS_RD_DIS_MASK: u32 = 0x0000_0001;

    #[derive(Clone, Copy)]
    enum ErrorRegister {
        RdDis,
        RepeatErr1,
        RepeatErr2,
        RsErr0,
        RsErr1,
    }

    struct KeyBlockBits {
        read: u8,
        block: u32,
        purpose: u32,
        rd_repeat_err1: u32,
        rd_repeat_err2: u32,
        rd_rs_err0: u32,
        rd_rs_err1: u32,
    }

    fn blank() -> EfuseRegister {
        EfuseRegister {
            rd_wr_dis: 0,
            rd_repeat_data0: 0,
            rd_repeat_err0: 0,
            rd_repeat_err1: 0,
            rd_repeat_err2: 0,
            rd_rs_err0: 0,
            rd_rs_err1: 0,
        }
    }

    // Bits are from the C6 eFuse register descriptions, not computed from the decoder.
    const KEY_BLOCK_BITS: &[KeyBlockBits] = &[
        KeyBlockBits {
            read: 0x01,
            block: 0x0080_0000,
            purpose: 0x0000_0100,
            rd_repeat_err1: 0x0f00_0000,
            rd_repeat_err2: 0,
            rd_rs_err0: 0x0000_f000,
            rd_rs_err1: 0,
        },
        KeyBlockBits {
            read: 0x02,
            block: 0x0100_0000,
            purpose: 0x0000_0200,
            rd_repeat_err1: 0xf000_0000,
            rd_repeat_err2: 0,
            rd_rs_err0: 0x000f_0000,
            rd_rs_err1: 0,
        },
        KeyBlockBits {
            read: 0x04,
            block: 0x0200_0000,
            purpose: 0x0000_0400,
            rd_repeat_err1: 0,
            rd_repeat_err2: 0x0000_000f,
            rd_rs_err0: 0x00f0_0000,
            rd_rs_err1: 0,
        },
        KeyBlockBits {
            read: 0x08,
            block: 0x0400_0000,
            purpose: 0x0000_0800,
            rd_repeat_err1: 0,
            rd_repeat_err2: 0x0000_00f0,
            rd_rs_err0: 0x0f00_0000,
            rd_rs_err1: 0,
        },
        KeyBlockBits {
            read: 0x10,
            block: 0x0800_0000,
            purpose: 0x0000_1000,
            rd_repeat_err1: 0,
            rd_repeat_err2: 0x0000_0f00,
            rd_rs_err0: 0xf000_0000,
            rd_rs_err1: 0,
        },
        KeyBlockBits {
            read: 0x20,
            block: 0x1000_0000,
            purpose: 0x0000_2000,
            rd_repeat_err1: 0,
            rd_repeat_err2: 0x0000_f000,
            rd_rs_err0: 0,
            rd_rs_err1: 0x0000_000f,
        },
    ];

    #[test]
    fn protection_bits_map_to_exactly_one_key_block() {
        for (index, bits) in KEY_BLOCK_BITS.iter().enumerate() {
            let mut regs = blank();
            regs.rd_repeat_data0 = u32::from(bits.read);
            regs.rd_wr_dis = bits.block | bits.purpose;
            for other in 0..KEY_BLOCK_BITS.len() {
                let status = regs.status(other, TEST_HMAC_UP_PURPOSE);
                assert_eq!(status.read_locked, other == index);
                assert_eq!(status.block_locked, other == index);
                assert_eq!(status.purpose_locked, other == index);
                assert_eq!(
                    classify(status),
                    if other == index {
                        KeyBlockAvailability::Compatible
                    } else {
                        KeyBlockAvailability::Uncertain
                    }
                );
            }
        }
    }

    #[test]
    fn each_relevant_error_bit_marks_only_its_key_block_uncertain() {
        for (index, bits) in KEY_BLOCK_BITS.iter().enumerate() {
            for (field, mask) in [
                (ErrorRegister::RdDis, u32::from(bits.read)),
                (ErrorRegister::RepeatErr1, bits.rd_repeat_err1),
                (ErrorRegister::RepeatErr2, bits.rd_repeat_err2),
                (ErrorRegister::RsErr0, bits.rd_rs_err0),
                (ErrorRegister::RsErr1, bits.rd_rs_err1),
            ] {
                for bit in 0..u32::BITS {
                    if mask & (1_u32 << bit) == 0 {
                        continue;
                    }
                    let mut regs = blank();
                    regs.rd_wr_dis = bits.block | bits.purpose;
                    regs.rd_repeat_data0 = u32::from(bits.read);
                    match field {
                        ErrorRegister::RdDis => regs.rd_repeat_err0 = u32::from(bits.read),
                        ErrorRegister::RepeatErr1 => regs.rd_repeat_err1 = 1 << bit,
                        ErrorRegister::RepeatErr2 => regs.rd_repeat_err2 = 1 << bit,
                        ErrorRegister::RsErr0 => regs.rd_rs_err0 = 1 << bit,
                        ErrorRegister::RsErr1 => regs.rd_rs_err1 = 1 << bit,
                    }
                    for other in 0..KEY_BLOCK_BITS.len() {
                        assert_eq!(
                            regs.status(other, TEST_HMAC_UP_PURPOSE).encoding_error,
                            other == index
                        );
                    }
                    assert_eq!(
                        classify(regs.status(index, TEST_HMAC_UP_PURPOSE)),
                        KeyBlockAvailability::Uncertain
                    );
                }
            }
        }
    }

    #[test]
    fn global_read_lock_prevents_recommending_empty_blocks() {
        let mut regs = blank();
        regs.rd_wr_dis = TEST_WR_DIS_RD_DIS_MASK;
        for index in 0..KEY_BLOCK_BITS.len() {
            let mut status = regs.status(index, TEST_USER_PURPOSE);
            status.empty = Some(true);
            assert_eq!(classify(status), KeyBlockAvailability::Locked);
        }
    }

    #[test]
    fn unrelated_error_bits_do_not_affect_key_blocks() {
        let regs = EfuseRegister {
            rd_wr_dis: 0x1f80_3f00,
            rd_repeat_data0: 0x3f,
            rd_repeat_err0: 0x40,
            rd_repeat_err1: 0x00ff_ffff,
            rd_repeat_err2: 0xffff_0000,
            rd_rs_err0: 0x0000_0fff,
            rd_rs_err1: 0xffff_fff0,
        };
        for index in 0..KEY_BLOCK_BITS.len() {
            assert_eq!(
                classify(regs.status(index, TEST_HMAC_UP_PURPOSE)),
                KeyBlockAvailability::Compatible
            );
        }
    }

    #[test]
    fn unrelated_repeat_data_and_error_bits_are_ignored() {
        let mut regs = blank();
        regs.rd_repeat_data0 = 0xffff_ffc0;
        regs.rd_repeat_err0 = 0xffff_ffc0;
        for index in 0..KEY_BLOCK_BITS.len() {
            let status = regs.status(index, TEST_HMAC_UP_PURPOSE);
            assert!(!status.read_locked);
            assert!(!status.encoding_error);
        }
    }
}
