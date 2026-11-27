#![no_std]

#[cfg(all(feature = "esp32c6", not(target_arch = "riscv32")))]
compile_error!("the esp32c6 feature requires a RISC-V target");
#[cfg(all(
    not(feature = "esp32c6"),
    any(target_arch = "riscv32", target_arch = "xtensa"),
    not(test)
))]
compile_error!("enable a supported ESP chip feature");

mod key_blocks;

#[cfg(any(test, all(feature = "esp32c6", target_arch = "riscv32")))]
mod efuse;

#[cfg(any(test, all(feature = "esp32c6", target_arch = "riscv32")))]
mod hmac;

#[cfg(test)]
#[path = "../examples/support/hmac_test.rs"]
mod hmac_test;

pub use key_blocks::{Error, KeyBlockAvailability, KeyBlockInfo, KeyId, Recommendation};

#[cfg(all(feature = "esp32c6", target_arch = "riscv32"))]
pub use efuse::{inspect, key_ids, recommend_key_block};
#[cfg(all(feature = "esp32c6", target_arch = "riscv32"))]
pub use hmac::HmacKey;
