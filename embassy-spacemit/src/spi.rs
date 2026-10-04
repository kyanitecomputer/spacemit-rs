//! Bounded polling, unpacked 8-bit Motorola SPI master. Inherited clocks and
//! external chip-select ownership are explicit; this is SpiBus, not SpiDevice.
use core::marker::PhantomData;
#[cfg(feature = "k1-rcpu")]
use spacemit_pac::k1_io::Ssp as Registers;
#[cfg(not(feature = "k1-rcpu"))]
use spacemit_pac::k3_io::Spi as Registers;
const BUSY: u32 = 1;
const TX_SPACE: u32 = 1 << 6;
const RX_DATA: u32 = 1 << 14;
const TX_LEVEL: u32 = 0x1f << 7;
const ERRORS: u32 = (1 << 20) | (1 << 21);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    UnsupportedMode,
    InvalidBudget,
    InvalidTimeout,
    Busy,
    Timeout,
    Overrun,
    Collision,
    RecoveryRequired,
}
impl embedded_hal::spi::Error for Error {
    fn kind(&self) -> embedded_hal::spi::ErrorKind {
        match self {
            Self::Overrun => embedded_hal::spi::ErrorKind::Overrun,
            _ => embedded_hal::spi::ErrorKind::Other,
        }
    }
}
trait Io {
    fn status(&mut self) -> u32;
    fn transmit(&mut self, byte: u8);
    fn receive(&mut self) -> u8;
}
struct PacIo(Registers);
impl Io for PacIo {
    fn status(&mut self) -> u32 {
        #[cfg(feature = "k1-rcpu")]
        {
            self.0.sssr().read().0
        }
        #[cfg(not(feature = "k1-rcpu"))]
        {
            self.0.sssr_read().read().0
        }
    }
    fn transmit(&mut self, byte: u8) {
        self.0.ssdatr_write().write(|v| v.0 = u32::from(byte));
    }
    fn receive(&mut self) -> u8 {
        #[cfg(feature = "k1-rcpu")]
        {
            self.0.ssdatr().read().0 as u8
        }
        #[cfg(not(feature = "k1-rcpu"))]
        {
            self.0.ssdatr_read().read().0 as u8
        }
    }
}
struct Engine<I> {
    io: I,
    attempts: u32,
    poisoned: bool,
}
impl<I: Io> Engine<I> {
    fn status(&mut self, remaining: &mut u32) -> Result<u32, Error> {
        if *remaining == 0 {
            return Err(Error::Timeout);
        }
        *remaining -= 1;
        let status = self.io.status();
        let errors = status & ERRORS;
        if errors & (1 << 20) != 0 {
            return Err(Error::Overrun);
        }
        if errors & (1 << 21) != 0 {
            return Err(Error::Collision);
        }
        Ok(status)
    }
    fn wait(&mut self, remaining: &mut u32, bit: u32) -> Result<(), Error> {
        loop {
            if self.status(remaining)? & bit != 0 {
                return Ok(());
            }
        }
    }
    fn exchange(&mut self, byte: u8, remaining: &mut u32) -> Result<u8, Error> {
        self.wait(remaining, TX_SPACE)?;
        self.io.transmit(byte);
        self.wait(remaining, RX_DATA)?;
        Ok(self.io.receive())
    }
    fn flush(&mut self, remaining: &mut u32) -> Result<(), Error> {
        loop {
            if self.status(remaining)? & (BUSY | TX_LEVEL) == 0 {
                return Ok(());
            }
        }
    }
    fn execute(
        &mut self,
        operation: impl FnOnce(&mut Self, &mut u32) -> Result<(), Error>,
    ) -> Result<(), Error> {
        if self.poisoned {
            return Err(Error::RecoveryRequired);
        }
        let mut remaining = self.attempts;
        let status = self.status(&mut remaining)?;
        if status & (BUSY | TX_LEVEL | RX_DATA) != 0 {
            return Err(Error::Busy);
        }
        let result = operation(self, &mut remaining).and_then(|_| self.flush(&mut remaining));
        if result.is_err() {
            self.poisoned = true;
        }
        result
    }
}
pub struct Spi {
    engine: Engine<PacIo>,
    _local: PhantomData<*mut ()>,
}
fn validate_configuration(
    top: u32,
    fifo: u32,
    interrupt: u32,
    network: u32,
    rwot: u32,
) -> Result<(), Error> {
    // DSS=7 encodes eight bits. FRF=0 is Motorola; both clock/frame directions
    // must be output. No loopback, packed/extended/endian FIFO modes, DMA,
    // network or receive-only mode.
    if top & 1 == 0
        || (top >> 5) & 31 != 7
        || top & ((3 << 1) | (3 << 3) | (1 << 12) | (1 << 18)) != 0
        || fifo & ((0xf << 16) | (0xf << 12) | (3 << 10)) != 0
        || interrupt & !0x30 != 0
        || network & 1 != 0
        || rwot & 1 != 0
    {
        Err(Error::UnsupportedMode)
    } else {
        Ok(())
    }
}
impl Spi {
    /// Adopt an enabled, idle eight-bit master without clock/FIFO reset writes.
    /// `attempts` is shared by the entire operation, not a wall-clock timeout.
    ///
    /// # Safety
    /// Reserve controller, pins, CS routing and device mapping against Linux,
    /// other images and ISRs. Confirm inherited serial clock and pinmux. Disable
    /// DMA/slave producers and mask the dedicated board IRQ. SSINTEN RIM/TIM
    /// have inverted polarity; their mask settings are accepted, not IRQ enables.
    /// No stale RX/TX data may remain. After
    /// an active error, board must recover/quiesce before recreating the driver.
    pub unsafe fn inherited(regs: Registers, attempts: u32) -> Result<Self, Error> {
        if attempts == 0 {
            return Err(Error::InvalidBudget);
        }
        #[cfg(feature = "k1-rcpu")]
        let rwot = regs.ssrwt().read().0;
        #[cfg(not(feature = "k1-rcpu"))]
        let rwot = regs.ssrwt_read().read().0;
        validate_configuration(
            regs.sscr().read().0,
            regs.ssfcr().read().0,
            regs.ssinten().read().0,
            regs.ssnwcr().read().0,
            rwot,
        )?;
        Ok(Self {
            engine: Engine {
                io: PacIo(regs),
                attempts,
                poisoned: false,
            },
            _local: PhantomData,
        })
    }
}
impl embedded_hal::spi::ErrorType for Spi {
    type Error = Error;
}
impl embedded_hal::spi::SpiBus<u8> for Spi {
    fn read(&mut self, words: &mut [u8]) -> Result<(), Error> {
        if words.is_empty() {
            return Ok(());
        }
        self.engine.execute(|engine, budget| {
            for byte in words {
                *byte = engine.exchange(0, budget)?;
            }
            Ok(())
        })
    }
    fn write(&mut self, words: &[u8]) -> Result<(), Error> {
        if words.is_empty() {
            return Ok(());
        }
        self.engine.execute(|engine, budget| {
            for byte in words {
                engine.exchange(*byte, budget)?;
            }
            Ok(())
        })
    }
    fn transfer(&mut self, read: &mut [u8], write: &[u8]) -> Result<(), Error> {
        let len = read.len().max(write.len());
        if len == 0 {
            return Ok(());
        }
        self.engine.execute(|engine, budget| {
            for index in 0..len {
                let value = engine.exchange(write.get(index).copied().unwrap_or(0), budget)?;
                if let Some(byte) = read.get_mut(index) {
                    *byte = value;
                }
            }
            Ok(())
        })
    }
    fn transfer_in_place(&mut self, words: &mut [u8]) -> Result<(), Error> {
        if words.is_empty() {
            return Ok(());
        }
        self.engine.execute(|engine, budget| {
            for byte in words {
                *byte = engine.exchange(*byte, budget)?;
            }
            Ok(())
        })
    }
    fn flush(&mut self) -> Result<(), Error> {
        if self.engine.poisoned {
            return Err(Error::RecoveryRequired);
        }
        let mut budget = self.engine.attempts;
        let result = self.engine.flush(&mut budget);
        if result.is_err() {
            self.engine.poisoned = true;
        }
        result
    }
}
#[path = "spi_async.rs"]
mod asynchronous;
pub use asynchronous::{AsyncSpi, IrqState, SpiIrq};

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::VecDeque, vec::Vec};
    #[derive(Default)]
    struct Model {
        status: VecDeque<u32>,
        tx: Vec<u8>,
        rx: VecDeque<u8>,
    }
    impl Io for Model {
        fn status(&mut self) -> u32 {
            self.status.pop_front().unwrap_or(0)
        }
        fn transmit(&mut self, byte: u8) {
            self.tx.push(byte);
        }
        fn receive(&mut self) -> u8 {
            self.rx.pop_front().unwrap()
        }
    }
    #[test]
    fn each_transmit_drains_exactly_one_receive_and_flushes_busy() {
        let mut engine = Engine {
            io: Model {
                status: [0, TX_SPACE, RX_DATA, TX_SPACE, RX_DATA, BUSY, 0].into(),
                rx: [9, 8].into(),
                ..Model::default()
            },
            attempts: 7,
            poisoned: false,
        };
        let mut read = [0; 2];
        engine
            .execute(|engine, budget| {
                for (n, byte) in read.iter_mut().enumerate() {
                    *byte = engine.exchange(n as u8, budget)?;
                }
                Ok(())
            })
            .unwrap();
        assert_eq!(read, [9, 8]);
        assert_eq!(engine.io.tx, [0, 1]);
        assert!(engine.io.rx.is_empty());
    }
    #[test]
    fn replenished_fifo_and_busy_polling_share_a_finite_budget() {
        let mut engine = Engine {
            io: Model {
                status: [0, TX_SPACE].into(),
                ..Model::default()
            },
            attempts: 3,
            poisoned: false,
        };
        assert_eq!(
            engine.execute(|e, b| e.exchange(1, b).map(|_| ())),
            Err(Error::Timeout)
        );
        assert_eq!(engine.io.tx, [1]);
        assert_eq!(engine.execute(|_, _| Ok(())), Err(Error::RecoveryRequired));
    }
    #[test]
    fn unsupported_protocols_and_stale_data_do_not_become_success() {
        assert_eq!(validate_configuration((7 << 5) | 1, 0, 0, 0, 0), Ok(()));
        for extra in [1 << 3, 1 << 12, 1 << 1] {
            assert_eq!(
                validate_configuration((7 << 5) | 1 | extra, 0, 0, 0, 0),
                Err(Error::UnsupportedMode)
            );
        }
        assert_eq!(
            validate_configuration((7 << 5) | 1, 1 << 16, 0, 0, 0),
            Err(Error::UnsupportedMode)
        );
        let mut engine = Engine {
            io: Model {
                status: [RX_DATA].into(),
                ..Model::default()
            },
            attempts: 1,
            poisoned: false,
        };
        assert_eq!(engine.execute(|_, _| Ok(())), Err(Error::Busy));
        assert!(engine.io.tx.is_empty());
    }
    #[test]
    fn native_status_errors_are_not_cleared_or_masked_into_success() {
        let mut engine = Engine {
            io: Model {
                status: [ERRORS].into(),
                ..Model::default()
            },
            attempts: 1,
            poisoned: false,
        };
        assert_eq!(engine.execute(|_, _| Ok(())), Err(Error::Overrun));
    }
    #[test]
    fn motorola_ttelp_is_rejected_with_and_without_tte_before_writes() {
        for tte in [0, 1 << 17] {
            let mut words = [0u32; 0x100 / 4];
            words[0] = 1 | (7 << 5) | (1 << 18) | tte;
            let before = words;
            let regs = unsafe { Registers::from_ptr(words.as_mut_ptr().cast()) };
            assert_eq!(
                unsafe { Spi::inherited(regs, 8) }.err(),
                Some(Error::UnsupportedMode)
            );
            assert_eq!(words, before);
        }
    }
}
