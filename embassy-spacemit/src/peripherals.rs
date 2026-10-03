use core::{
    marker::PhantomData,
    sync::atomic::{AtomicBool, Ordering},
};
use spacemit_pac as pac;
#[path = "uart_async.rs"]
mod asynchronous;
pub use asynchronous::{AsyncUart, UartIrq, UartIrqState};

static TAKEN: AtomicBool = AtomicBool::new(false);

/// Exclusive ownership within one firmware image. Board integration must also
/// reserve these instances against Linux and the other independent RCPU image.
pub struct Peripherals {
    pub uart0: UartToken,
    pub uart1: UartToken,
    #[cfg(not(feature = "k1-rcpu"))]
    pub uart2: UartToken,
    #[cfg(not(feature = "k1-rcpu"))]
    pub uart3: UartToken,
    #[cfg(not(feature = "k1-rcpu"))]
    pub uart4: UartToken,
    pub timer: TimerToken,
    pub interrupts: InterruptToken,
    #[cfg(feature = "k1-rcpu")]
    pub mailbox: MailboxToken,
    #[cfg(not(feature = "k1-rcpu"))]
    pub mailbox3: MailboxToken,
    #[cfg(not(feature = "k1-rcpu"))]
    pub mailbox4: MailboxToken,
    #[cfg(not(feature = "k1-rcpu"))]
    pub mailbox5: MailboxToken,
    #[cfg(not(feature = "k1-rcpu"))]
    pub mailbox6: MailboxToken,
    #[cfg(not(feature = "k1-rcpu"))]
    pub mailbox7: MailboxToken,
}
impl Peripherals {
    /// Reserve the generated auxiliary address view. Does not write any MMIO,
    /// clock, reset or pinmux registers. Validates mhartid on RISC-V targets.
    /// No steal/release API is supplied.
    ///
    /// # Safety
    /// Must run on the feature-selected core in machine mode, with MMIO mapped
    /// as device memory. Board/runtime must guarantee sole ownership of every
    /// token actually used (including against Linux and the other RCPU image),
    /// correct inherited clocks/pinmux, and no prior live driver for these blocks.
    pub unsafe fn take() -> Option<Self> {
        crate::controllers::check_hart().ok()?;
        TAKEN
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()?;
        Some(Self {
            uart0: UartToken::new(pac::chip::UART0_BASE),
            uart1: UartToken::new(pac::chip::UART1_BASE),
            #[cfg(not(feature = "k1-rcpu"))]
            uart2: UartToken::new(pac::chip::UART2_BASE),
            #[cfg(not(feature = "k1-rcpu"))]
            uart3: UartToken::new(pac::chip::UART3_BASE),
            #[cfg(not(feature = "k1-rcpu"))]
            uart4: UartToken::new(pac::chip::UART4_BASE),
            timer: TimerToken { _private: () },
            interrupts: InterruptToken { _private: () },
            #[cfg(feature = "k1-rcpu")]
            mailbox: MailboxToken::new(pac::chip::MAILBOX_BASE),
            #[cfg(not(feature = "k1-rcpu"))]
            mailbox3: MailboxToken::new(pac::chip::MAILBOX3_BASE),
            #[cfg(not(feature = "k1-rcpu"))]
            mailbox4: MailboxToken::new(pac::chip::MAILBOX4_BASE),
            #[cfg(not(feature = "k1-rcpu"))]
            mailbox5: MailboxToken::new(pac::chip::MAILBOX5_BASE),
            #[cfg(not(feature = "k1-rcpu"))]
            mailbox6: MailboxToken::new(pac::chip::MAILBOX6_BASE),
            #[cfg(not(feature = "k1-rcpu"))]
            mailbox7: MailboxToken::new(pac::chip::MAILBOX7_BASE),
        })
    }
}

pub struct UartToken {
    base: u64,
    _not_send: PhantomData<*mut ()>,
}
impl UartToken {
    fn new(base: u64) -> Self {
        Self {
            base,
            _not_send: PhantomData,
        }
    }
}
pub struct TimerToken {
    _private: (),
}
pub struct InterruptToken {
    _private: (),
}
pub struct MailboxToken {
    pub(crate) base: u64,
    _not_send: PhantomData<*mut ()>,
}
impl MailboxToken {
    fn new(base: u64) -> Self {
        Self {
            base,
            _not_send: PhantomData,
        }
    }
}

/// Polling-only console for diagnosis; never advertised as async IO.
pub struct Uart {
    regs: pac::pxa_uart::Uart,
    _token: UartToken,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UartError {
    Timeout,
    AliasedDivisor,
    Line(u32),
    InvalidBaud,
    UnsupportedMode,
}
fn check_line_status(lsr: u32) -> Result<(), UartError> {
    let errors = lsr & 0x1e;
    if errors != 0 {
        Err(UartError::Line(errors))
    } else {
        Ok(())
    }
}
impl Uart {
    /// Preserve the loader's baud/FIFO configuration, without changing clocks.
    pub fn inherited(token: UartToken) -> Self {
        Self {
            regs: unsafe { pac::pxa_uart::Uart::from_ptr(token.base as *mut ()) },
            _token: token,
        }
    }
    /// Configure 8N1 using a board-confirmed inherited clock. No gate/rate/reset
    /// or pinmux changes. FIFO contents are preserved.
    ///
    /// # Safety
    /// Board must establish UART idle before changing DLAB (the reviewed PAC
    /// does not expose the vendor USR busy register). No ISR may access aliases
    /// during reconfiguration. `clock_hz` must be its actual UART input clock.
    pub unsafe fn configure_8n1_idle(&mut self, clock_hz: u32, baud: u32) -> Result<(), UartError> {
        let divisor = crate::uart_divisor(clock_hz, baud).ok_or(UartError::InvalidBaud)?;
        self.regs.lcr().write_value(3); // 8N1, DLAB clear before IER access
        self.regs.ier().write_value(0); // Disable UART/IRQs during divisor update.
        self.regs.lcr().write_value(0x83);
        self.regs.dll().write_value(u32::from(divisor & 0xff));
        self.regs.dlh().write_value(u32::from(divisor >> 8));
        self.regs.lcr().write_value(3);
        // ESOS pxa_uart.h UART_IER_UUE: bit 6 enables the UART, not an IRQ.
        // Clearing the entire IER permanently would disable polling too.
        self.regs.ier().write_value(0x40);
        Ok(())
    }
    pub fn try_write(&mut self, byte: u8) -> Result<bool, UartError> {
        if self.regs.lcr().read() & 0x80 != 0 {
            return Err(UartError::AliasedDivisor);
        }
        // LSR can clear error indications on read; read once, retain snapshot.
        let lsr = self.regs.lsr().read();
        check_line_status(lsr.0)?;
        if lsr.0 & (1 << 5) == 0 {
            return Ok(false);
        }
        self.regs.thr().write_value(u32::from(byte));
        Ok(true)
    }
    pub fn try_read(&mut self) -> Result<Option<u8>, UartError> {
        if self.regs.lcr().read() & 0x80 != 0 {
            return Err(UartError::AliasedDivisor);
        }
        let lsr = self.regs.lsr().read();
        check_line_status(lsr.0)?;
        Ok(if lsr.dr() {
            Some(self.regs.rbr().read() as u8)
        } else {
            None
        })
    }
    /// Bounded polling, in register attempts (not a fabricated clock timeout).
    pub fn write_byte(&mut self, byte: u8, attempts: u32) -> Result<(), UartError> {
        for _ in 0..attempts {
            if self.try_write(byte)? {
                return Ok(());
            }
        }
        Err(UartError::Timeout)
    }
    pub fn flush(&mut self, attempts: u32) -> Result<(), UartError> {
        for _ in 0..attempts {
            let lsr = self.regs.lsr().read();
            check_line_status(lsr.0)?;
            if lsr.temt() {
                return Ok(());
            }
        }
        Err(UartError::Timeout)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn line_error_snapshot_is_not_lost_among_ready_flags() {
        assert_eq!(check_line_status(0x61), Ok(()));
        assert_eq!(check_line_status(0x63), Err(UartError::Line(2)));
        assert_eq!(check_line_status(0x7f), Err(UartError::Line(0x1e)));
    }
    #[test]
    fn polling_uart_uses_pac_aliases_and_retains_flush_errors() {
        // Ordinary aligned storage, not a UART/FIFO or DLAB hardware model.
        // Construct a private test token without consuming the image singleton.
        let mut words = [0u32; 8];
        let mut uart = Uart::inherited(UartToken::new(words.as_mut_ptr() as u64));
        assert_eq!(uart.try_write(b'x'), Ok(false));
        assert_eq!(uart.try_read(), Ok(None));
        assert_eq!(uart.write_byte(b'x', 0), Err(UartError::Timeout));
        words[3] = 0x80;
        assert_eq!(uart.try_write(b'x'), Err(UartError::AliasedDivisor));
        assert_eq!(uart.try_read(), Err(UartError::AliasedDivisor));
        words[3] = 3;
        words[5] = 0x20;
        assert_eq!(uart.try_write(b'x'), Ok(true));
        assert_eq!(words[0], u32::from(b'x'));
        words[0] = u32::from(b'y');
        words[5] = 1;
        assert_eq!(uart.try_read(), Ok(Some(b'y')));
        assert_eq!(uart.flush(1), Err(UartError::Timeout));
        words[5] = 0x42;
        assert_eq!(uart.flush(1), Err(UartError::Line(2)));
        words[5] = 0x40;
        assert_eq!(uart.flush(1), Ok(()));
        assert_eq!(words[5], 0x40); // Read-only LSR storage was not modified.
    }
    #[test]
    fn configure_8n1_enables_uart_without_enabling_interrupts() {
        let mut words = [0u32; 8];
        words[2] = 0x1234; // Must not write the FCR alias/reset FIFO contents.
        let mut uart = Uart::inherited(UartToken::new(words.as_mut_ptr() as u64));
        unsafe { uart.configure_8n1_idle(24_000_000, 115_200) }.unwrap();
        assert_eq!(words[0], 13); // DLL, not a hardware model of the RBR alias.
        assert_eq!(words[1], 0x40); // Final IER after restoring DLAB=0.
        assert_eq!(words[2], 0x1234);
        assert_eq!(words[3], 3);
        assert_eq!(
            unsafe { uart.configure_8n1_idle(24_000_000, 0) },
            Err(UartError::InvalidBaud)
        );
        assert_eq!(words[1], 0x40);
    }
    #[test]
    fn singleton_tokens_cannot_be_taken_twice() {
        // Pure ownership construction: take performs no MMIO or CSR access.
        assert!(unsafe { Peripherals::take() }.is_some());
        assert!(unsafe { Peripherals::take() }.is_none());
    }
}
