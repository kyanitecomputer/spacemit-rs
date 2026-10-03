//! Explicit per-peripheral clock/reset requests. No PLL, rate, parent, PM vote,
//! self-clearing request word or global reset is modified by this driver.
use core::marker::PhantomData;
use spacemit_pac::common::{RW, Reg};
mod sealed {
    pub trait Sealed {}
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct State {
    pub apb_clock: bool,
    pub function_clock: bool,
    pub reset_asserted: bool,
}
/// Only reviewed ordinary RW peripheral gate words can implement this trait.
/// Request/command registers cannot enter this RMW API.
pub trait GateWord: Copy + sealed::Sealed {
    #[doc(hidden)]
    fn set_apb(&mut self, enabled: bool);
    #[doc(hidden)]
    fn set_function(&mut self, enabled: bool);
    #[doc(hidden)]
    fn set_reset(&mut self, asserted: bool);
    #[doc(hidden)]
    fn state(self) -> State;
}
macro_rules! gates {
    ($($ty:path),+ $(,)?) => { $(
        impl sealed::Sealed for $ty {}
        impl GateWord for $ty {
            fn set_apb(&mut self, enabled: bool) { self.set_apbclk(enabled); }
            fn set_function(&mut self, enabled: bool) { self.set_fnclk(enabled); }
            fn set_reset(&mut self, asserted: bool) { self.set_rst(asserted); }
            fn state(self) -> State { State { apb_clock: self.apbclk(), function_clock: self.fnclk(), reset_asserted: self.rst() } }
        }
    )+ };
}
#[cfg(feature = "k1-rcpu")]
gates!(
    spacemit_pac::k1_system::regs::Apbc_apbc_gpio_clk_rst,
    spacemit_pac::k1_system::regs::Apbc_apbc_pwmx_clk_rst,
    spacemit_pac::k1_system::regs::Apbc_apbc_sspx_clk_rst,
    spacemit_pac::k1_system::regs::Apbc_apbc_timerx_clk_rst,
    spacemit_pac::k1_system::regs::Apbc_apbc_uartx_clk_rst,
    spacemit_pac::k1_system::regs::Apbc_apbc_twsi0_clk_rst,
    spacemit_pac::k1_system::regs::Apbc_apbc_twsi1_clk_rst,
    spacemit_pac::k1_system::regs::Apbc_apbc_twsi2_clk_rst,
    spacemit_pac::k1_system::regs::Apbc_apbc_twsi4_clk_rst,
    spacemit_pac::k1_system::regs::Apbc_apbc_twsi5_clk_rst,
    spacemit_pac::k1_system::regs::Apbc_apbc_twsi6_clk_rst,
    spacemit_pac::k1_system::regs::Apbc_apbc_twsi7_clk_rst,
    spacemit_pac::k1_system::regs::Apbc_apbc_twsi8_clk_rst,
    spacemit_pac::k1_system::regs::RcpuPwmClock_r_pwmx_clk_rst,
);
#[cfg(not(feature = "k1-rcpu"))]
gates!(
    spacemit_pac::k3_system::Apbclock_apbc_gpio_clk_rst,
    spacemit_pac::k3_system::Apbclock_apbc_pwmn_clk_rst,
    spacemit_pac::k3_system::Apbclock_apbc_sspn_clk_rst,
    spacemit_pac::k3_system::Apbclock_apbc_timersn_clk_rst,
    spacemit_pac::k3_system::Apbclock_apbc_uartn_clk_rst,
    spacemit_pac::k3_system::Apbclock_apbc_twsin_clk_rst,
    spacemit_pac::k3_system::RcpuI2Cctrl_pwr_i2c_clk_rst,
    spacemit_pac::k3_system::RcpuI2Cctrl_r_i2cn_clk_rst,
    spacemit_pac::k3_system::RcpuPwmctrl_r_pwmn_clk_rst,
    spacemit_pac::k3_system::RcpuSpictrl_pwr_ssp_clk_rst,
    spacemit_pac::k3_system::RcpuSpictrl_r_sspn_clk_rst,
    spacemit_pac::k3_system::RcpuUartctrl_r_uartn_clk_rst,
);
/// Unclassified/raw words cannot acquire an RMW capability.
/// ```compile_fail
/// use embassy_spacemit::clock::ClockGate;
/// use spacemit_pac::common::{Reg, RW};
/// let mut word = 0u32;
/// let raw = unsafe { Reg::<u32, RW>::from_ptr((&raw mut word).cast()) };
/// let _ = unsafe { ClockGate::new(raw) };
/// ```
pub struct ClockGate<T: GateWord> {
    reg: Reg<T, RW>,
    _local: PhantomData<*mut ()>,
}
impl<T: GateWord> ClockGate<T> {
    /// Adopt exactly one generated word; no access or state change at creation.
    ///
    /// # Safety
    /// Prove mapped view/security privilege and exclusive ownership of this
    /// word AND every consumer of its gate/reset against Linux, other images
    /// and ISRs. Board must quiesce consumers before changing their clocks/reset,
    /// sequence requests correctly and enforce source-confirmed settling delays.
    /// Reading APB register state does not prove downstream propagation.
    pub unsafe fn new(reg: Reg<T, RW>) -> Self {
        Self {
            reg,
            _local: PhantomData,
        }
    }
    pub fn state(&self) -> State {
        self.reg.read().state()
    }
    pub fn request_apb_clock(&mut self, enabled: bool) {
        self.reg.modify(|v| v.set_apb(enabled));
    }
    pub fn request_function_clock(&mut self, enabled: bool) {
        self.reg.modify(|v| v.set_function(enabled));
    }
    pub fn request_reset(&mut self, asserted: bool) {
        self.reg.modify(|v| v.set_reset(asserted));
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "k1-rcpu")]
    type Word = spacemit_pac::k1_system::regs::RcpuPwmClock_r_pwmx_clk_rst;
    #[cfg(not(feature = "k1-rcpu"))]
    type Word = spacemit_pac::k3_system::RcpuPwmctrl_r_pwmn_clk_rst;
    #[test]
    fn gate_requests_preserve_clock_select_divider_and_reserved_bits() {
        let mut word = 0xa5a5_1230u32;
        let reg = unsafe { Reg::<Word, RW>::from_ptr((&raw mut word).cast()) };
        let mut gate = unsafe { ClockGate::new(reg) };
        assert_eq!(word, 0xa5a5_1230); // Constructor is inert.
        gate.request_apb_clock(true);
        gate.request_function_clock(true);
        gate.request_reset(true);
        assert_eq!(word, 0xa5a5_1237);
        assert_eq!(
            gate.state(),
            State {
                apb_clock: true,
                function_clock: true,
                reset_asserted: true
            }
        );
        gate.request_reset(false);
        gate.request_function_clock(false);
        gate.request_apb_clock(false);
        assert_eq!(word, 0xa5a5_1230);
    }
}
