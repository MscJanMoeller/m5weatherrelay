//! Human-machine interface: the front panel. It owns the OLED and follows the other services
//! through their handles; no service depends on it.
//!
//! The public API is what this module re-exports: the `HmiHandle`, the `Controller` with
//! its `Event`s, `Command`s and `Screen`, and the `Resources`, `Hardware`, `Peers` and `task`
//! that `main` wires up.
//!
//! `controller` is its logic: it turns button gestures and `Event`s into page changes, status
//! changes and `Command`s and builds the `Screen`. `button` detects the gestures, `overlay` is
//! the system state shown over the sensor values and `display` renders the screen. All of it is
//! target independent and host-tested; `service` runs it on the hardware.

mod button;
mod controller;
mod display;
mod overlay;

#[cfg(target_arch = "riscv32")]
mod handle;
#[cfg(target_arch = "riscv32")]
mod resources;
#[cfg(target_arch = "riscv32")]
mod service;
#[cfg(target_arch = "riscv32")]
mod task;

pub use controller::{Command, Controller, Event, Power, Screen};
#[cfg(target_arch = "riscv32")]
pub use {
    handle::HmiHandle,
    resources::Resources,
    task::{Hardware, Peers, task},
};
