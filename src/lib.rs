#![cfg_attr(not(test), no_std)]
// Each service's `Resources` is built by a `const fn new()` for a `static`; `Default` adds nothing.
#![allow(clippy::new_without_default)]

pub mod platform;
// The services keep their pure logic private; only the firmware target and the tests use it.
#[cfg_attr(not(any(test, target_arch = "riscv32")), allow(dead_code))]
pub mod services;
