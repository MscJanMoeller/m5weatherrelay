//! Wi-Fi setup over Bluetooth Low Energy (the Improv protocol): the service that advertises
//! the setup, hands submitted credentials to the Wi-Fi service and answers the client's
//! requests. The protocol itself is in `improv-wifi-embedded`.
//!
//! The public API is what this module re-exports: the `ImprovHandle`, the `SetupStatus` and its
//! `SetupStatusReceiver`, and the `Resources`, `Hardware` and `task` that `main` wires up.

mod messages;

#[cfg(target_arch = "riscv32")]
mod handle;
#[cfg(target_arch = "riscv32")]
mod mapping;
#[cfg(target_arch = "riscv32")]
mod resources;
#[cfg(target_arch = "riscv32")]
mod service;
#[cfg(target_arch = "riscv32")]
mod task;

pub use messages::SetupStatus;

#[cfg(target_arch = "riscv32")]
pub use handle::{ImprovHandle, SetupStatusReceiver};
#[cfg(target_arch = "riscv32")]
pub use resources::Resources;
#[cfg(target_arch = "riscv32")]
pub use task::{Hardware, task};
