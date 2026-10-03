#![no_std]
//! Remote/device-side Linux RPMsg split-ring transport, with no HAL dependency.
//! See the crate README for ownership, cache and platform integration contracts.
mod transport;
pub mod wire;
pub use transport::*;
