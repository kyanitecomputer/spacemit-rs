#![no_std]
//! Auxiliary-core HAL. Clock gates, pinmux, cache policy and startup belong to
//! the board/runtime. Nothing here claims PM replacement or hardware bring-up.

#[cfg(test)]
extern crate std;

#[cfg(any(
    all(feature = "k1-rcpu", feature = "k3-rcpu0"),
    all(feature = "k1-rcpu", feature = "k3-rcpu1"),
    all(feature = "k3-rcpu0", feature = "k3-rcpu1")
))]
compile_error!("select exactly one auxiliary core");
#[cfg(all(feature = "k1-rcpu", target_arch = "riscv64"))]
compile_error!("N308 requires RV32");
#[cfg(all(
    any(feature = "k3-rcpu0", feature = "k3-rcpu1"),
    target_arch = "riscv32"
))]
compile_error!("RT24 requires RV64");

#[cfg(all(
    feature = "time-driver",
    not(any(feature = "k1-rcpu", feature = "k3-rcpu0", feature = "k3-rcpu1"))
))]
compile_error!("time-driver requires a selected auxiliary core");

#[cfg(all(
    test,
    any(feature = "k1-rcpu", feature = "k3-rcpu0", feature = "k3-rcpu1")
))]
mod async_test;
#[cfg(any(feature = "k1-rcpu", feature = "k3-rcpu0", feature = "k3-rcpu1"))]
pub mod clock;
#[cfg(feature = "executor")]
pub mod executor;
#[cfg(any(feature = "k1-rcpu", feature = "k3-rcpu0", feature = "k3-rcpu1"))]
pub mod gpio;
#[cfg(any(feature = "k1-rcpu", feature = "k3-rcpu0", feature = "k3-rcpu1"))]
pub mod i2c;
pub mod notification;
#[cfg(any(feature = "k1-rcpu", feature = "k3-rcpu0", feature = "k3-rcpu1"))]
mod peripherals;
#[cfg(feature = "k1-rcpu")]
pub mod pinmux;
#[cfg(any(feature = "k3-rcpu0", feature = "k3-rcpu1"))]
#[path = "pinmux_k3.rs"]
pub mod pinmux;
#[cfg(any(feature = "k1-rcpu", feature = "k3-rcpu0", feature = "k3-rcpu1"))]
pub mod pwm;
#[cfg(any(feature = "k1-rcpu", feature = "k3-rcpu0", feature = "k3-rcpu1"))]
pub mod spi;
pub mod timer;
#[cfg(any(feature = "k1-rcpu", feature = "k3-rcpu0", feature = "k3-rcpu1"))]
pub mod watchdog;
#[cfg(any(feature = "k1-rcpu", feature = "k3-rcpu0", feature = "k3-rcpu1"))]
pub use peripherals::*;
#[cfg(any(feature = "k1-rcpu", feature = "k3-rcpu0", feature = "k3-rcpu1"))]
pub mod controllers;
#[cfg(any(feature = "k1-rcpu", feature = "k3-rcpu0", feature = "k3-rcpu1"))]
mod mailbox;
#[cfg(any(feature = "k1-rcpu", feature = "k3-rcpu0", feature = "k3-rcpu1"))]
pub use mailbox::Mailbox;

/// Rounded PXA/16550 divisor for an inherited, board-confirmed clock.
/// Uses only the low/high 8-bit divisor views proven by the C driver.
pub fn uart_divisor(clock_hz: u32, baud: u32) -> Option<u16> {
    let denominator = u64::from(baud).checked_mul(16)?;
    if denominator == 0 || clock_hz == 0 {
        return None;
    }
    let divisor = (u64::from(clock_hz) + denominator / 2) / denominator;
    if divisor == 0 || divisor > u64::from(u16::MAX) {
        None
    } else {
        Some(divisor as u16)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn inherited_clock_divisor_rounds_without_overflow() {
        assert_eq!(uart_divisor(14_480_000, 115_200), Some(8));
        assert_eq!(uart_divisor(24_000_000, 115_200), Some(13));
        assert_eq!(uart_divisor(0, 115_200), None);
        assert_eq!(uart_divisor(24_000_000, 0), None);
        assert_eq!(uart_divisor(24_000_000, u32::MAX), None);
        assert_eq!(uart_divisor(u32::MAX, 1), None);
        assert_eq!(uart_divisor(u32::MAX, 115_200), Some(2330));
    }
}
