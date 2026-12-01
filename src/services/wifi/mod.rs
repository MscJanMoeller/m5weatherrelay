//! Wi-Fi: the service that owns the radio and keeps the device connected, and the values it
//! reports.
//!
//! The public API is what this module re-exports: the `WifiHandle` and its `LinkReceiver`, the
//! scan and connection values in `messages` (`AccessPoint`, `SubmissionOutcome`, ...), and the
//! `Resources`, `Hardware`, `task` and `network_task` that `main` wires up. Everything that
//! touches the radio needs the firmware target; `messages` stay target independent.

mod messages;

#[cfg(target_arch = "riscv32")]
mod handle;
#[cfg(target_arch = "riscv32")]
mod resources;
#[cfg(target_arch = "riscv32")]
mod service;
#[cfg(target_arch = "riscv32")]
mod task;
#[cfg(target_arch = "riscv32")]
mod wlan;

pub use messages::{
    AccessPoint, AccessPoints, AuthMode, MAX_ACCESS_POINTS, ScanError, SubmissionBusy,
    SubmissionOutcome,
};

#[cfg(target_arch = "riscv32")]
pub use handle::{LinkReceiver, WifiHandle};
#[cfg(target_arch = "riscv32")]
pub use resources::Resources;
#[cfg(target_arch = "riscv32")]
pub use task::{Hardware, network_task, task};
