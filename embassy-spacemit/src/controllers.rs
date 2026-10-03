//! Controller glue, not trap startup. Runtime owns mtvec/mtvt/mtvt2 and MIE.
use crate::InterruptToken;
use spacemit_pac as pac;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ControllerError {
    WrongHart,
    AddressOverflow,
    InvalidController,
    InvalidInterrupt,
    InvalidPriority,
}

pub(crate) fn check_hart() -> Result<(), ControllerError> {
    #[cfg(any(target_arch = "riscv32", target_arch = "riscv64"))]
    {
        let hart: usize;
        unsafe {
            core::arch::asm!("csrr {hart}, mhartid", hart = out(reg) hart, options(nomem, nostack))
        };
        if hart != pac::chip::HART_ID as usize {
            return Err(ControllerError::WrongHart);
        }
    }
    Ok(())
}

#[cfg(feature = "k1-rcpu")]
pub(crate) fn n308_regions() -> Result<(usize, usize), ControllerError> {
    #[cfg(target_arch = "riscv32")]
    {
        let config: usize;
        unsafe {
            core::arch::asm!("csrr {v}, {csr}", v = out(reg) config, csr = const pac::chip::CSR_MCFG_INFO, options(nomem, nostack))
        };
        if config & pac::chip::IREGION_PRESENT_MASK as usize != 0 {
            let info: usize;
            unsafe {
                core::arch::asm!("csrr {v}, {csr}", v = out(reg) info, csr = const pac::chip::CSR_MIRGB_INFO, options(nomem, nostack))
            };
            return regions_from_info(info);
        }
    }
    Ok((
        pac::chip::FALLBACK_ECLIC_BASE as usize,
        pac::chip::FALLBACK_TIMER_BASE as usize,
    ))
}
#[cfg(all(feature = "k1-rcpu", any(test, target_arch = "riscv32")))]
fn regions_from_info(info: usize) -> Result<(usize, usize), ControllerError> {
    let base = info & !(pac::chip::IREGION_ALIGNMENT as usize - 1);
    Ok((
        base.checked_add(pac::chip::IREGION_ECLIC_OFFSET as usize)
            .ok_or(ControllerError::AddressOverflow)?,
        base.checked_add(pac::chip::IREGION_TIMER_OFFSET as usize)
            .ok_or(ControllerError::AddressOverflow)?,
    ))
}

#[cfg(feature = "k1-rcpu")]
pub struct InterruptController {
    regs: pac::n308_eclic::Eclic,
    count: u16,
    bits: u8,
    _token: InterruptToken,
}
#[cfg(feature = "k1-rcpu")]
impl InterruptController {
    /// Initialize the owning N308 ECLIC with all implemented control bits used
    /// as levels, threshold zero, like SystemInit. Does not enable global MIE.
    pub fn init(token: InterruptToken) -> Result<Self, ControllerError> {
        check_hart()?;
        let (base, _) = n308_regions()?;
        let regs = unsafe { pac::n308_eclic::Eclic::from_ptr(base as *mut ()) };
        let info = regs.info().read();
        let bits = info.intctlbits();
        let count = info.numint();
        if !(1..=8).contains(&bits) || count == 0 || count > 4096 {
            return Err(ControllerError::InvalidController);
        }
        // Generated PAC covers only the source-backed firmware enum 0..68,
        // not all potential silicon inputs reported by INFO.numint.
        let count = count.min(69);
        regs.cfg().modify(|r| r.set_nlbits(bits));
        regs.mth().write_value(0);
        Ok(Self {
            regs,
            count,
            bits,
            _token: token,
        })
    }
    /// Configure a non-vectored level-triggered machine IRQ (runtime dispatches
    /// via mtvt2). Pass the actual ECLIC number, not an unverified DT +19 guess.
    pub fn enable_level(&mut self, irq: u16, level: u8) -> Result<(), ControllerError> {
        if irq >= self.count {
            return Err(ControllerError::InvalidInterrupt);
        }
        if u16::from(level) >= (1u16 << self.bits) {
            return Err(ControllerError::InvalidPriority);
        }
        let r = self.regs.irq(irq as usize);
        r.ie().write_value(0);
        r.attr().modify(|a| {
            a.set_shv(false);
            a.set_trig(0);
        });
        r.ctl().write_value(level << (8 - self.bits));
        r.ie().write_value(1);
        Ok(())
    }
    pub fn enable_timer(&mut self) -> Result<(), ControllerError> {
        self.enable_level(7, 0)
    }
    pub fn disable(&mut self, irq: u16) -> Result<(), ControllerError> {
        if irq >= self.count {
            return Err(ControllerError::InvalidInterrupt);
        }
        self.regs.irq(irq as usize).ie().write_value(0);
        Ok(())
    }
}

#[cfg(not(feature = "k1-rcpu"))]
pub struct InterruptController {
    regs: pac::rt24_plic::Plic,
    _token: InterruptToken,
}
#[cfg(not(feature = "k1-rcpu"))]
impl InterruptController {
    /// Use the already hart-banked generated base, never add the stride twice.
    pub fn init(token: InterruptToken) -> Result<Self, ControllerError> {
        check_hart()?;
        let regs = unsafe { pac::rt24_plic::Plic::from_ptr(pac::chip::PLIC_BASE as *mut ()) };
        for i in 0..4 {
            regs.enable(i).write_value(0);
        }
        regs.threshold().write_value(0);
        Ok(Self {
            regs,
            _token: token,
        })
    }
    /// Nonzero priority is caller-selected because hardware priority width is
    /// not established by the source. Only the 1..127 reviewed sources exist.
    pub fn enable(&mut self, source: u32, priority: u32) -> Result<(), ControllerError> {
        if !(1..128).contains(&source) {
            return Err(ControllerError::InvalidInterrupt);
        }
        if priority == 0 {
            return Err(ControllerError::InvalidPriority);
        }
        self.regs.priority(source as usize).write_value(priority);
        self.regs
            .enable(source as usize / 32)
            .modify(|r| *r |= 1 << (source % 32));
        Ok(())
    }
    pub fn disable(&mut self, source: u32) -> Result<(), ControllerError> {
        if !(1..128).contains(&source) {
            return Err(ControllerError::InvalidInterrupt);
        }
        self.regs
            .enable(source as usize / 32)
            .modify(|r| *r &= !(1 << (source % 32)));
        Ok(())
    }
    /// At most `budget` claim/completion transactions per trap. Claim is a
    /// destructive read; completion is a direct source write, never RMW.
    /// Unhandled sources are disabled before completion to contain storms.
    pub fn on_external_interrupt(&mut self, budget: u8, mut handle: impl FnMut(u32) -> bool) -> u8 {
        let mut count = 0;
        for _ in 0..budget {
            let source = self.regs.claim().read();
            if source == 0 {
                break;
            }
            if source < 128 && !handle(source) {
                let _ = self.disable(source);
            }
            self.regs.claim().write_value(source);
            count += 1;
        }
        count
    }
}

#[cfg(all(test, feature = "k1-rcpu"))]
mod tests {
    use super::*;
    #[test]
    fn discovered_regions_align_and_check_overflow() {
        assert_eq!(
            regions_from_info(0x1000_03ff),
            Ok((0x1002_0000, 0x1003_0000))
        );
        assert_eq!(
            regions_from_info(usize::MAX),
            Err(ControllerError::AddressOverflow)
        );
    }
}
