//! The wall clock: Unix time, as far as a client told the device.
//!
//! The device has no real-time clock. A client that Home Assistant connects reports its time,
//! which this clock pairs with the monotonic time since boot at that moment. Whoever holds a
//! monotonic time, such as when a sensor was last heard, can then ask for its Unix time, also for
//! a moment before the clock was set.
//!
//! The pure logic in `wall_clock` is target independent and host-tested; the handle and its
//! resources exist on the firmware only. Unlike the other services, the clock has no task of its
//! own: it only keeps what the ESPHome service sets, for the services that read it.

mod calendar;
mod wall_clock;

#[cfg(target_arch = "riscv32")]
mod handle;
#[cfg(target_arch = "riscv32")]
mod resources;

pub use calendar::{TIMESTAMP_LEN, utc_timestamp};
pub use wall_clock::WallClock;

#[cfg(target_arch = "riscv32")]
pub use {handle::ClockHandle, resources::Resources};
