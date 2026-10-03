//! Protected 16-bit watchdog words. Never changes global reset routing, clocks
//! or general timer channels. Counter reads are bounded double-read snapshots.
use core::{marker::PhantomData, num::NonZeroU16, time::Duration};
#[cfg(feature = "k1-rcpu")]
use spacemit_pac::k1_system::TimerWatchdog as Registers;
#[cfg(not(feature = "k1-rcpu"))]
use spacemit_pac::k3_system::TimerWatchdog as Registers;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    InvalidClock,
    InvalidTimeout,
    UnstableCounter,
}
/// Round upward to avoid shortening a requested watchdog interval. The public
/// match field is 16-bit despite prose calling the hardware counter 24-bit.
pub fn timeout_ticks(clock_hz: u32, timeout: Duration) -> Result<NonZeroU16, Error> {
    if clock_hz == 0 {
        return Err(Error::InvalidClock);
    }
    let ticks = (u128::from(clock_hz) * timeout.as_nanos()).div_ceil(1_000_000_000);
    u16::try_from(ticks)
        .ok()
        .and_then(NonZeroU16::new)
        .ok_or(Error::InvalidTimeout)
}
pub struct Watchdog {
    regs: Registers,
    _local: PhantomData<*mut ()>,
}
impl Watchdog {
    /// No access, clock change or automatic watchdog start.
    ///
    /// # Safety
    /// Reserve the watchdog/protection words against Linux, ISRs and other
    /// images. Supply a board-confirmed mapped device view with a running,
    /// confirmed watchdog clock and valid local interrupt critical sections.
    /// Other general timer channels may be used only without watchdog accesses.
    pub unsafe fn new(regs: Registers) -> Self {
        Self {
            regs,
            _local: PhantomData,
        }
    }
    fn unlock(&self) {
        self.regs
            .timer_watchdog_first_access()
            .write(|v| v.set_key(0xbaba));
        self.regs
            .timer_watchdog_second_access()
            .write(|v| v.set_key(0xeb10));
    }
    fn start(&mut self, ticks: NonZeroU16, reset: bool) {
        critical_section::with(|_| {
            self.unlock();
            self.regs
                .timer_watchdog_match_enable()
                .write(|v| v.set_we(false));
            self.unlock();
            self.regs
                .timer_watchdog_match()
                .write(|v| v.set_wtm(ticks.get()));
            self.unlock();
            self.regs
                .timer_watchdog_status_write()
                .write(|v| v.set_wts(false)); // W0C
            self.unlock();
            self.regs.timer_watchdog_match_enable().write(|v| {
                v.set_we(true);
                v.set_wrie(reset);
            });
        });
    }
    /// Request counting in interrupt mode; board must route/handle its actual IRQ.
    /// Enable/disable synchronizers are not claimed to complete synchronously.
    pub fn start_interrupt(&mut self, ticks: NonZeroU16) {
        self.start(ticks, false);
    }
    /// Request reset mode without touching global PM/reset registers.
    ///
    /// # Safety
    /// Board must establish and exclusively own the complete reset route and
    /// approve its reset domain/policy; register programming alone cannot do so.
    pub unsafe fn start_reset(&mut self, ticks: NonZeroU16) {
        self.start(ticks, true);
    }
    pub fn feed(&mut self) {
        critical_section::with(|_| {
            self.unlock();
            self.regs
                .timer_watchdog_counter_reset()
                .write(|v| v.set_wcr(true));
        });
    }
    /// Requests stop, does not gate the clock or claim completed synchronization.
    pub fn request_stop(&mut self) {
        critical_section::with(|_| {
            self.unlock();
            self.regs
                .timer_watchdog_match_enable()
                .write(|v| v.set_we(false));
        });
    }
    pub fn acknowledge_interrupt(&mut self) {
        critical_section::with(|_| {
            self.unlock();
            self.regs
                .timer_watchdog_interrupt_clear()
                .write(|v| v.set_wiclr(true));
        });
    }
    pub fn reset_observed(&self) -> bool {
        self.regs.timer_watchdog_status_read().read().wts()
    }
    pub fn clear_reset_observed(&mut self) {
        critical_section::with(|_| {
            self.unlock();
            self.regs
                .timer_watchdog_status_write()
                .write(|v| v.set_wts(false));
        });
    }
    pub fn count(&self, attempts: u32) -> Result<u16, Error> {
        for _ in 0..attempts {
            let first = self.regs.timer_watchdog_value().read().wtv();
            let second = self.regs.timer_watchdog_value().read().wtv();
            if first == second {
                return Ok(second);
            }
        }
        Err(Error::UnstableCounter)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn match_width_and_inherited_rate_are_explicit() {
        assert_eq!(
            timeout_ticks(256, Duration::from_secs(255)).unwrap().get(),
            65280
        );
        assert_eq!(
            timeout_ticks(256, Duration::from_secs(256)),
            Err(Error::InvalidTimeout)
        );
        assert_eq!(
            timeout_ticks(0, Duration::from_secs(1)),
            Err(Error::InvalidClock)
        );
        assert_eq!(
            timeout_ticks(256, Duration::ZERO),
            Err(Error::InvalidTimeout)
        );
        assert_eq!(
            timeout_ticks(256, Duration::from_nanos(1)).unwrap().get(),
            1
        );
        assert_eq!(
            timeout_ticks(u32::MAX, Duration::MAX),
            Err(Error::InvalidTimeout)
        );
    }
    #[test]
    fn keys_modes_w0c_and_commands_leave_general_timers_untouched() {
        let mut words = [0xa5a5_5a5au32; 0x100 / 4];
        let mut watchdog = unsafe { Watchdog::new(Registers::from_ptr(words.as_mut_ptr().cast())) };
        watchdog.start_interrupt(NonZeroU16::new(123).unwrap());
        assert_eq!(words[0xb0 / 4], 0xbaba);
        assert_eq!(words[0xb4 / 4], 0xeb10);
        assert_eq!(words[0xb8 / 4], 1);
        assert_eq!(words[0xbc / 4], 123);
        assert_eq!(words[0xc0 / 4], 0);
        assert!(words[..0xb0 / 4].iter().all(|v| *v == 0xa5a5_5a5a));
        watchdog.feed();
        assert_eq!(words[0xc8 / 4], 1);
        watchdog.acknowledge_interrupt();
        assert_eq!(words[0xc4 / 4], 1);
        watchdog.request_stop();
        assert_eq!(words[0xb8 / 4], 0);
        assert_eq!(watchdog.count(0), Err(Error::UnstableCounter));
        assert_eq!(watchdog.count(1), Ok(0x5a5a));
        unsafe { watchdog.start_reset(NonZeroU16::new(456).unwrap()) };
        assert_eq!(words[0xb8 / 4], 3);
    }
}
