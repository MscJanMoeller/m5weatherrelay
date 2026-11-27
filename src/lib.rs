#![cfg_attr(not(test), no_std)]

pub mod config;
pub mod display;
pub mod hardware;
pub mod hmi;
pub mod sensor_registry;
pub mod settings;

#[cfg(test)]
mod reset_led;
