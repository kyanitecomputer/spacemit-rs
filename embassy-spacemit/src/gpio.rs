//! Owned GPIO banks, explicit RCPU IRQ routing and borrowed embedded-hal pins.
//! No clock, pinmux, AP-to-RCPU translation or global interrupt changes.
use core::marker::PhantomData;
use embedded_hal::digital::{ErrorType, InputPin, OutputPin, StatefulOutputPin};
#[cfg(feature = "k1-rcpu")]
use spacemit_pac::k1_io::{Gpio as Registers, GpioBank as Bank};
#[cfg(not(feature = "k1-rcpu"))]
use spacemit_pac::k3_system::{Gpio as Registers, GpioBank as Bank};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    InvalidPin,
    InvalidBank,
}
impl embedded_hal::digital::Error for Error {
    fn kind(&self) -> embedded_hal::digital::ErrorKind {
        embedded_hal::digital::ErrorKind::Other
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Low,
    High,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edges {
    Disabled,
    Rising,
    Falling,
    Both,
}
pub struct Input;
pub struct Output;
/// One exclusive controller. Pin handles borrow it, so no pin can be duplicated.
pub struct Gpio {
    banks: [Bank; 4],
    pins: u8,
    _local: PhantomData<*mut ()>,
}
/// A pin borrow is neither Clone nor Send and cannot outlive its controller.
pub struct Pin<'a, Mode> {
    gpio: &'a mut Gpio,
    index: u8,
    level: Level,
    _mode: PhantomData<Mode>,
}

// Match actual generated names; no hand-written MMIO offsets or register layouts.
macro_rules! reg {
    ($bank:expr, $k1:ident, $k3:ident) => {{
        #[cfg(feature = "k1-rcpu")]
        {
            $bank.$k1()
        }
        #[cfg(not(feature = "k1-rcpu"))]
        {
            $bank.$k3()
        }
    }};
}
#[path = "gpio_async.rs"]
mod asynchronous;
pub use asynchronous::{AsyncGpio, AsyncInput, GpioIrq, IrqState};
impl Gpio {
    /// Reserve all four sparse AP banks, without accessing them.
    ///
    /// # Safety
    /// Every bank must be exclusively reserved against Linux, other images and
    /// ISRs. `regs` must use a board-confirmed, aligned, accessible device mapping;
    /// its generated AP base is not automatically an auxiliary-core address.
    /// Clocks, reset, GPIO pinmux and local critical sections must be established.
    pub unsafe fn new(regs: Registers) -> Self {
        #[cfg(feature = "k1-rcpu")]
        let banks =
            core::array::from_fn(|i| unsafe { Bank::from_ptr(regs.gpio_plr(i).as_ptr().cast()) });
        #[cfg(not(feature = "k1-rcpu"))]
        let banks = core::array::from_fn(|i| regs.bank(i));
        Self {
            banks,
            pins: 128,
            _local: PhantomData,
        }
    }
    #[cfg(not(feature = "k1-rcpu"))]
    /// Reserve the two R-GPIO banks (local numbers 0..35, not AP numbers 128..163).
    ///
    /// # Safety
    /// Same ownership, mapping and clock requirements as `new`, for R-GPIO.
    pub unsafe fn new_rcpu(regs: spacemit_pac::k3_system::Rgpio) -> Self {
        Self {
            banks: [regs.bank(0), regs.bank(1), regs.bank(0), regs.bank(1)],
            pins: 36,
            _local: PhantomData,
        }
    }
    fn locate(&self, pin: u8) -> Result<(Bank, u32), Error> {
        if pin >= self.pins {
            return Err(Error::InvalidPin);
        }
        Ok((self.banks[usize::from(pin / 32)], 1u32 << (pin % 32)))
    }
    pub fn input(&mut self, index: u8) -> Result<Pin<'_, Input>, Error> {
        let (bank, mask) = self.locate(index)?;
        reg!(bank, gpio_cdr, gcdr).write(|v| v.0 = mask);
        Ok(Pin {
            gpio: self,
            index,
            level: Level::Low,
            _mode: PhantomData,
        })
    }
    /// Configure output then its initial level, following the vendor sequence.
    /// This does not promise glitch-free pin handover; quiesce external circuits.
    pub fn output(&mut self, index: u8, initial: Level) -> Result<Pin<'_, Output>, Error> {
        let (bank, mask) = self.locate(index)?;
        critical_section::with(|_| {
            reg!(bank, gpio_sdr, gsdr).write(|v| v.0 = mask);
            Self::write_level(bank, mask, initial);
        });
        Ok(Pin {
            gpio: self,
            index,
            level: initial,
            _mode: PhantomData,
        })
    }
    fn write_level(bank: Bank, mask: u32, level: Level) {
        match level {
            Level::High => reg!(bank, gpio_psr, gpsr).write(|v| v.0 = mask),
            Level::Low => reg!(bank, gpio_pcr, gpcr).write(|v| v.0 = mask),
        }
    }
    /// Configure edge detection and the RCPU mask for one pin. Does not enable
    /// the owning interrupt controller. A stale event for this pin is cleared.
    pub fn set_edges(&mut self, index: u8, edges: Edges) -> Result<(), Error> {
        let (bank, mask) = self.locate(index)?;
        critical_section::with(|_| {
            bank.gcpmask().modify(|v| v.0 &= !mask);
            reg!(bank, gpio_rer, grer).modify(|v| {
                v.0 = (v.0 & !mask)
                    | if matches!(edges, Edges::Rising | Edges::Both) {
                        mask
                    } else {
                        0
                    };
            });
            reg!(bank, gpio_fer, gfer).modify(|v| {
                v.0 = (v.0 & !mask)
                    | if matches!(edges, Edges::Falling | Edges::Both) {
                        mask
                    } else {
                        0
                    };
            });
            reg!(bank, gpio_edr_write, gedr_write).write(|v| v.0 = mask);
            if edges != Edges::Disabled {
                bank.gcpmask().modify(|v| v.0 |= mask);
            }
        });
        Ok(())
    }
    /// Read enabled pending events once and acknowledge exactly that mask.
    /// The caller dispatches set bits outside this driver; no unbounded drain.
    pub fn take_pending(&mut self, bank_index: usize) -> Result<u32, Error> {
        if bank_index >= usize::from(self.pins).div_ceil(32) {
            return Err(Error::InvalidBank);
        }
        let bank = self.banks[bank_index];
        let valid = if self.pins == 36 && bank_index == 1 {
            0xf
        } else {
            u32::MAX
        };
        let pending = reg!(bank, gpio_edr, gedr_read).read().0 & bank.gcpmask().read().0 & valid;
        if pending != 0 {
            reg!(bank, gpio_edr_write, gedr_write).write(|v| v.0 = pending);
        }
        Ok(pending)
    }
}
impl<M> ErrorType for Pin<'_, M> {
    type Error = Error;
}
impl InputPin for Pin<'_, Input> {
    fn is_high(&mut self) -> Result<bool, Error> {
        let (bank, mask) = self.gpio.locate(self.index)?;
        Ok(reg!(bank, gpio_plr, gplr).read().0 & mask != 0)
    }
    fn is_low(&mut self) -> Result<bool, Error> {
        self.is_high().map(|high| !high)
    }
}
impl OutputPin for Pin<'_, Output> {
    fn set_low(&mut self) -> Result<(), Error> {
        let (bank, mask) = self.gpio.locate(self.index)?;
        Gpio::write_level(bank, mask, Level::Low);
        self.level = Level::Low;
        Ok(())
    }
    fn set_high(&mut self) -> Result<(), Error> {
        let (bank, mask) = self.gpio.locate(self.index)?;
        Gpio::write_level(bank, mask, Level::High);
        self.level = Level::High;
        Ok(())
    }
}
impl StatefulOutputPin for Pin<'_, Output> {
    fn is_set_high(&mut self) -> Result<bool, Error> {
        // GPLR is the observed pin level, not a separate output-latch readback.
        // Therefore StatefulOutputPin uses the software level retained by Pin.
        Ok(self.level == Level::High)
    }
    fn is_set_low(&mut self) -> Result<bool, Error> {
        self.is_set_high().map(|high| !high)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn driver(words: &mut [u32; 128]) -> Gpio {
        unsafe { Gpio::new(Registers::from_ptr(words.as_mut_ptr().cast())) }
    }
    #[test]
    fn sparse_banks_and_full_width_direct_commands() {
        let mut words = [0xa5a5_5a5a; 128];
        let mut gpio = driver(&mut words);
        for pin in [0, 31, 32, 64, 127] {
            let bank = gpio.banks[usize::from(pin / 32)];
            let ptr = reg!(bank, gpio_psr, gpsr).as_ptr() as usize;
            let offset = (ptr - words.as_ptr() as usize) / 4;
            let mut output = gpio.output(pin, Level::High).unwrap();
            assert_eq!(words[offset], 1u32 << (pin % 32));
            output.set_low().unwrap();
        }
        assert!(gpio.input(128).is_err());
        assert_eq!(gpio.take_pending(4), Err(Error::InvalidBank));
    }
    #[test]
    fn input_reads_levels_without_changing_pinmux() {
        let mut words = [0; 128];
        let mut gpio = driver(&mut words);
        words[0] = 1 << 31;
        assert_eq!(words[0], 1 << 31);
        assert!(gpio.input(31).unwrap().is_high().unwrap());
        assert!(gpio.input(0).unwrap().is_low().unwrap());
    }
    #[test]
    fn edges_preserve_unrelated_mask_bits_and_ack_only_enabled_events() {
        let mut words = [0; 128];
        let mut gpio = driver(&mut words);
        let bank = gpio.banks[0];
        bank.gcpmask().write(|v| v.0 = 0x8000_0000);
        gpio.set_edges(0, Edges::Both).unwrap();
        assert_eq!(bank.gcpmask().read().0, 0x8000_0001);
        assert_eq!(reg!(bank, gpio_rer, grer).read().0, 1);
        assert_eq!(reg!(bank, gpio_fer, gfer).read().0, 1);
        // RAM probe, not a W1C hardware model.
        reg!(bank, gpio_edr_write, gedr_write).write(|v| v.0 = 0x8000_0003);
        assert_eq!(gpio.take_pending(0), Ok(0x8000_0001));
        assert_eq!(reg!(bank, gpio_edr, gedr_read).read().0, 0x8000_0001);
        gpio.set_edges(0, Edges::Disabled).unwrap();
        assert_eq!(bank.gcpmask().read().0, 0x8000_0000);
    }
    #[cfg(not(feature = "k1-rcpu"))]
    #[test]
    fn rcpu_gpio_rejects_the_unimplemented_upper_bank_bits() {
        let mut words = [0; 128];
        let mut gpio = unsafe {
            Gpio::new_rcpu(spacemit_pac::k3_system::Rgpio::from_ptr(
                words.as_mut_ptr().cast(),
            ))
        };
        assert!(gpio.input(35).is_ok());
        assert!(gpio.input(36).is_err());
        assert_eq!(gpio.take_pending(2), Err(Error::InvalidBank));
    }
}
