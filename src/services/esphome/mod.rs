//! ESPHome Native API server exposing the measurements to Home Assistant, and its
//! announcement in the network.
//!
//! The public API is what this module re-exports: the `EsphomeHandle`, the `PORT`, and the
//! `Resources`, `Hardware` and `task` that `main` wires up.
//!
//! `entities` map the measurements to the API's entities and are target independent. The
//! `listener` serves the sessions and `discovery` announces the API; `service` runs both.

mod entities;

#[cfg(target_arch = "riscv32")]
mod discovery;
#[cfg(target_arch = "riscv32")]
mod handle;
#[cfg(target_arch = "riscv32")]
mod listener;
#[cfg(target_arch = "riscv32")]
mod resources;
#[cfg(target_arch = "riscv32")]
mod service;
#[cfg(target_arch = "riscv32")]
mod task;

#[cfg(target_arch = "riscv32")]
pub use {
    handle::EsphomeHandle,
    resources::Resources,
    task::{Hardware, task},
};

/// The TCP port of the ESPHome Native API.
pub const PORT: u16 = 6053;
