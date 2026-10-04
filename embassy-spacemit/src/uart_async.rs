//! Allocator-free, same-hart UART RX/TX waits. ISR masks and wakes; task alone
//! reads LSR/RBR so read-to-clear errors and FIFO bytes cannot be lost in the ISR.
use super::*;
use core::{
    cell::RefCell,
    future::Future,
    pin::Pin,
    task::{Context, Poll, Waker},
};
use critical_section::Mutex;
const RX: u32 = 1;
const TX: u32 = 2;
const LINE: u32 = 4;
const TIMEOUT: u32 = 1 << 4;
const OWNED: u32 = RX | TX | LINE | TIMEOUT;
trait Io: Unpin {
    fn status(&mut self) -> u32;
    fn receive(&mut self) -> u8;
    fn transmit(&mut self, byte: u8);
    fn interrupts(&mut self, bits: u32);
}
struct PacIo(pac::pxa_uart::Uart);
impl Io for PacIo {
    fn status(&mut self) -> u32 {
        self.0.lsr().read().0
    }
    fn receive(&mut self) -> u8 {
        self.0.rbr().read() as u8
    }
    fn transmit(&mut self, byte: u8) {
        self.0.thr().write_value(u32::from(byte));
    }
    fn interrupts(&mut self, bits: u32) {
        self.0.ier().modify(|v| *v = (*v & !OWNED) | bits);
        crate::mailbox::mmio_fence(); // Enable-before-status or mask-before-completion.
    }
}
struct State<I> {
    io: I,
    waker: Option<Waker>,
}
impl<I: Io> State<I> {
    fn cancel(&mut self) -> Option<Waker> {
        self.io.interrupts(0);
        self.waker.take()
    }
    fn interrupt(&mut self) -> Option<Waker> {
        self.io.interrupts(0); // No status/FIFO reads, no open-ended drain, no THRE storm.
        self.waker.take()
    }
}
/// Storage borrowed exclusively by one UART/ISR pair for its entire lifetime.
pub struct UartIrqState {
    inner: Mutex<RefCell<Option<State<PacIo>>>>,
}
impl UartIrqState {
    pub const fn new() -> Self {
        Self {
            inner: Mutex::new(RefCell::new(None)),
        }
    }
}
impl Default for UartIrqState {
    fn default() -> Self {
        Self::new()
    }
}
pub struct AsyncUart<'d> {
    uart: Uart,
    state: &'d UartIrqState,
}
/// Local-only ISR handle. It cannot be moved to another hart/thread.
///
/// ```compile_fail
/// use embassy_spacemit::UartIrq;
/// fn send_to_another_hart(irq: UartIrq<'static>) {
///     fn require_send<T: Send>(_: T) {}
///     require_send(irq);
/// }
/// ```
pub struct UartIrq<'d> {
    state: &'d UartIrqState,
    _local: PhantomData<*mut ()>,
}
impl Uart {
    /// Preserve idle, enabled UART/FIFO/baud configuration; reserve RX/TX IRQs.
    /// No FIFO reset, clock setup, interrupt-controller or OUT2 routing writes.
    ///
    /// # Safety
    /// Existing UART ownership and mapping requirements remain. Board must route
    /// this UART's IRQ to the returned handle on this hart, using the same local
    /// critical-section backend, and establish the inherited IRQ output gating.
    /// DLAB must stay clear; no other accessor/ISR may read LSR, IIR or RBR, or
    /// change IER/aliases. IRQ handling must precede controller completion.
    pub unsafe fn into_async(
        self,
        state: &mut UartIrqState,
    ) -> Result<(AsyncUart<'_>, UartIrq<'_>), UartError> {
        if self.regs.lcr().read() & 0x80 != 0 {
            return Err(UartError::AliasedDivisor);
        }
        // UUE is not an interrupt. Reject inherited DMA/other IRQ modes instead
        // of silently clearing an unowned producer or changing the loader policy.
        if self.regs.ier().read() != 0x40 {
            return Err(UartError::UnsupportedMode);
        }
        drop(critical_section::with(|cs| {
            state.inner.borrow(cs).borrow_mut().replace(State {
                io: PacIo(self.regs),
                waker: None,
            })
        }));
        Ok((
            AsyncUart { uart: self, state },
            UartIrq {
                state,
                _local: PhantomData,
            },
        ))
    }
}
impl UartIrq<'_> {
    pub fn on_interrupt(&self) {
        let waker = critical_section::with(|cs| {
            self.state
                .inner
                .borrow(cs)
                .borrow_mut()
                .as_mut()
                .and_then(State::interrupt)
        });
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}
impl Drop for AsyncUart<'_> {
    fn drop(&mut self) {
        drop(critical_section::with(|cs| {
            let mut removed = self.state.inner.borrow(cs).borrow_mut().take();
            let wake = removed.as_mut().and_then(State::cancel);
            (removed, wake)
        }));
    }
}
#[derive(Clone, Copy)]
enum Operation {
    Read,
    Write(u8),
}
struct ByteWait<'a, I: Io> {
    state: &'a Mutex<RefCell<Option<State<I>>>>,
    operation: Operation,
}
impl<I: Io> Future for ByteWait<'_, I> {
    type Output = Result<u8, UartError>;
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let mut incoming = Some(cx.waker().clone());
        let mut displaced = None;
        let mut completed = None;
        let result = critical_section::with(|cs| {
            let mut storage = self.state.borrow(cs).borrow_mut();
            let state = storage.as_mut().expect("live driver owns its state");
            displaced = state.waker.replace(incoming.take().unwrap());
            state.io.interrupts(
                LINE | match self.operation {
                    Operation::Read => RX | TIMEOUT,
                    Operation::Write(_) => TX,
                },
            );
            // Enable and recheck under the ISR lock. A condition that races with
            // this read remains latched/interrupting after the critical section.
            let status = state.io.status();
            if let Err(error) = check_line_status(status) {
                completed = state.cancel();
                return Poll::Ready(Err(error));
            }
            let bit = match self.operation {
                Operation::Read => 1,
                Operation::Write(_) => 0x20,
            };
            if status & bit == 0 {
                return Poll::Pending;
            }
            let byte = match self.operation {
                Operation::Read => state.io.receive(),
                Operation::Write(byte) => {
                    state.io.transmit(byte);
                    byte
                }
            };
            completed = state.cancel();
            Poll::Ready(Ok(byte))
        });
        drop((incoming, displaced, completed));
        result
    }
}
impl<I: Io> Drop for ByteWait<'_, I> {
    fn drop(&mut self) {
        drop(critical_section::with(|cs| {
            self.state
                .borrow(cs)
                .borrow_mut()
                .as_mut()
                .and_then(State::cancel)
        }));
    }
}
impl core::fmt::Display for UartError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Timeout => f.write_str("UART polling budget exhausted"),
            Self::AliasedDivisor => f.write_str("UART DLAB aliases active"),
            Self::Line(bits) => write!(f, "UART line-error snapshot {bits:#x}"),
            Self::InvalidBaud => f.write_str("invalid UART clock/baud divisor"),
            Self::UnsupportedMode => {
                f.write_str("UART disabled or unsupported inherited IRQ/DMA mode")
            }
        }
    }
}
impl core::error::Error for UartError {}
impl embedded_io_async::Error for UartError {
    fn kind(&self) -> embedded_io_async::ErrorKind {
        embedded_io_async::ErrorKind::Other
    }
}
impl embedded_io_async::ErrorType for AsyncUart<'_> {
    type Error = UartError;
}
impl embedded_io_async::Read for AsyncUart<'_> {
    /// One byte per call. Pending reads consume no bytes; cancellation disarms.
    async fn read(&mut self, buffer: &mut [u8]) -> Result<usize, UartError> {
        if buffer.is_empty() {
            return Ok(0);
        }
        buffer[0] = ByteWait {
            state: &self.state.inner,
            operation: Operation::Read,
        }
        .await?;
        Ok(1)
    }
}
impl embedded_io_async::Write for AsyncUart<'_> {
    /// One byte per call. Pending writes send nothing; cancellation disarms.
    async fn write(&mut self, buffer: &[u8]) -> Result<usize, UartError> {
        let Some(&byte) = buffer.first() else {
            return Ok(0);
        };
        ByteWait {
            state: &self.state.inner,
            operation: Operation::Write(byte),
        }
        .await?;
        Ok(1)
    }
    /// TEMT is not THRE and has no proven dedicated IRQ. Sample it using actual
    /// Embassy time, without enabling a level-THRE interrupt storm. Requires a
    /// working Embassy time driver; this delay is not a baud/rate inference.
    async fn flush(&mut self) -> Result<(), UartError> {
        loop {
            match critical_section::with(|_| self.uart.flush(1)) {
                Ok(()) => return Ok(()),
                Err(UartError::Timeout) => embassy_time::Timer::after_micros(50).await,
                Err(error) => return Err(error),
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::VecDeque, vec::Vec};
    struct Model {
        status: VecDeque<u32>,
        reads: usize,
        rx: u8,
        rx_count: usize,
        tx: Vec<u8>,
        interrupts: u32,
    }
    impl Io for Model {
        fn status(&mut self) -> u32 {
            self.reads += 1;
            self.status.pop_front().unwrap_or(0)
        }
        fn receive(&mut self) -> u8 {
            self.rx_count += 1;
            self.rx
        }
        fn transmit(&mut self, byte: u8) {
            self.tx.push(byte);
        }
        fn interrupts(&mut self, bits: u32) {
            self.interrupts = bits;
        }
    }
    #[test]
    fn public_traits_pending_cancel_empty_buffers_and_drop_quiesce() {
        use embedded_io_async::{Read as _, Write as _};
        let mut words = [0u32; 8];
        words[1] = 0x40;
        words[3] = 3;
        let uart = Uart::inherited(UartToken::new(words.as_mut_ptr() as u64));
        let mut state = UartIrqState::new();
        let (mut uart, irq) = unsafe { uart.into_async(&mut state) }.unwrap();
        let (waker, count) = crate::async_test::waker();
        let mut cx = Context::from_waker(&waker);
        let mut buffer = [0u8; 2];
        let mut read = std::boxed::Box::pin(uart.read(&mut buffer));
        assert!(read.as_mut().poll(&mut cx).is_pending());
        assert_eq!(words[1], 0x55);
        drop(read);
        assert_eq!(buffer, [0, 0]);
        assert_eq!(words[1], 0x40);
        irq.on_interrupt();
        assert_eq!(count.get(), 0);
        let mut write = std::boxed::Box::pin(uart.write(&[]));
        assert_eq!(write.as_mut().poll(&mut cx), Poll::Ready(Ok(0)));
        drop(write);
        words[5] = 0x21;
        let mut write = std::boxed::Box::pin(uart.write(b"ab"));
        assert_eq!(write.as_mut().poll(&mut cx), Poll::Ready(Ok(1)));
        drop(write);
        assert_eq!(words[0], u32::from(b'a'));
        let mut read = std::boxed::Box::pin(uart.read(&mut buffer));
        assert_eq!(read.as_mut().poll(&mut cx), Poll::Ready(Ok(1)));
        drop(read);
        assert_eq!(buffer, [b'a', 0]); // Ordinary alias RAM, not a hardware FIFO.
        words[5] = 0x40;
        let mut flush = std::boxed::Box::pin(uart.flush());
        assert_eq!(flush.as_mut().poll(&mut cx), Poll::Ready(Ok(())));
        drop(flush);
        drop(uart);
        let before = words;
        irq.on_interrupt();
        assert_eq!(words, before);
    }
    fn state(status: &[u32]) -> Mutex<RefCell<Option<State<Model>>>> {
        Mutex::new(RefCell::new(Some(State {
            io: Model {
                status: status.iter().copied().collect(),
                reads: 0,
                rx: 0xa5,
                rx_count: 0,
                tx: Vec::new(),
                interrupts: 0,
            },
            waker: None,
        })))
    }
    #[test]
    fn irq_never_consumes_lsr_errors_or_rx_and_task_retains_error_snapshot() {
        let state = state(&[0, 0x03]);
        let mut wait = ByteWait {
            state: &state,
            operation: Operation::Read,
        };
        let (waker, count) = crate::async_test::waker();
        let mut cx = Context::from_waker(&waker);
        assert!(Pin::new(&mut wait).poll(&mut cx).is_pending());
        critical_section::with(|cs| {
            let mut state = state.borrow(cs).borrow_mut();
            let state = state.as_mut().unwrap();
            assert_eq!(state.io.interrupts, RX | LINE | TIMEOUT);
            let wake = state.interrupt().unwrap();
            assert_eq!(
                (state.io.reads, state.io.rx_count, state.io.interrupts),
                (1, 0, 0)
            );
            wake.wake();
        });
        assert_eq!(count.get(), 1);
        assert_eq!(
            Pin::new(&mut wait).poll(&mut cx),
            Poll::Ready(Err(UartError::Line(2)))
        );
        critical_section::with(|cs| {
            assert_eq!(state.borrow(cs).borrow().as_ref().unwrap().io.rx_count, 0)
        });
    }
    #[test]
    fn pending_tx_cancel_has_no_stream_side_effect_and_late_irq_is_inert() {
        let state = state(&[0]);
        let mut wait = ByteWait {
            state: &state,
            operation: Operation::Write(b'x'),
        };
        assert!(
            Pin::new(&mut wait)
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending()
        );
        drop(wait);
        critical_section::with(|cs| {
            let mut state = state.borrow(cs).borrow_mut();
            let state = state.as_mut().unwrap();
            assert!(state.io.tx.is_empty());
            assert_eq!(state.io.interrupts, 0);
            assert!(state.interrupt().is_none());
            assert_eq!(state.io.reads, 1);
        });
    }
    #[test]
    fn ready_tx_and_rx_complete_once_and_mask_interrupts() {
        for operation in [Operation::Read, Operation::Write(b'x')] {
            let state = state(&[0x21]);
            let mut wait = ByteWait {
                state: &state,
                operation,
            };
            assert!(
                Pin::new(&mut wait)
                    .poll(&mut Context::from_waker(Waker::noop()))
                    .is_ready()
            );
            critical_section::with(|cs| {
                let state = state.borrow(cs).borrow();
                let state = state.as_ref().unwrap();
                assert_eq!(state.io.interrupts, 0);
                assert!(state.waker.is_none());
                assert_eq!(state.io.rx_count + state.io.tx.len(), 1);
            });
        }
    }
    #[test]
    fn late_ready_after_enable_and_waker_replacement_do_not_lose_wakeup() {
        let state = state(&[0, 0, 0x21]);
        let mut wait = ByteWait {
            state: &state,
            operation: Operation::Read,
        };
        let (first, old) = crate::async_test::waker();
        let (second, new) = crate::async_test::waker();
        assert!(
            Pin::new(&mut wait)
                .poll(&mut Context::from_waker(&first))
                .is_pending()
        );
        assert!(
            Pin::new(&mut wait)
                .poll(&mut Context::from_waker(&second))
                .is_pending()
        );
        critical_section::with(|cs| state.borrow(cs).borrow_mut().as_mut().unwrap().interrupt())
            .unwrap()
            .wake();
        assert_eq!((old.get(), new.get()), (0, 1));
        assert_eq!(
            Pin::new(&mut wait).poll(&mut Context::from_waker(&second)),
            Poll::Ready(Ok(0xa5))
        );
    }
    #[test]
    fn adopt_rejects_disabled_uart_dlab_and_inherited_irq_modes_without_writes() {
        for (lcr, ier, error) in [
            (0x80, 0x40, UartError::AliasedDivisor),
            (3, 0, UartError::UnsupportedMode),
            (3, 0x41, UartError::UnsupportedMode),
        ] {
            let mut words = [0u32; 8];
            words[3] = lcr;
            words[1] = ier;
            let before = words;
            let uart = Uart::inherited(UartToken::new(words.as_mut_ptr() as u64));
            let mut state = UartIrqState::new();
            assert!(matches!(unsafe { uart.into_async(&mut state) }, Err(e) if e == error));
            assert_eq!(words, before);
        }
    }
    #[test]
    fn below_threshold_timeout_wakes_without_destructive_isr_reads() {
        let state = state(&[0, 1]); // Single byte, below inherited FIFO threshold.
        let mut wait = ByteWait {
            state: &state,
            operation: Operation::Read,
        };
        let (w, count) = crate::async_test::waker();
        assert!(
            Pin::new(&mut wait)
                .poll(&mut Context::from_waker(&w))
                .is_pending()
        );
        let wake = critical_section::with(|cs| {
            let mut storage = state.borrow(cs).borrow_mut();
            let state = storage.as_mut().unwrap();
            assert_ne!(
                state.io.interrupts & (1 << 4),
                0,
                "character timeout must be enabled"
            );
            let wake = state.interrupt(); // Documented timeout event, not RX threshold.
            assert_eq!(
                (state.io.reads, state.io.rx_count, state.io.interrupts),
                (1, 0, 0)
            );
            wake
        })
        .unwrap();
        wake.wake();
        assert_eq!(count.get(), 1);
        assert_eq!(
            Pin::new(&mut wait).poll(&mut Context::from_waker(&w)),
            Poll::Ready(Ok(0xa5))
        );
    }
    #[test]
    fn reentrant_waker_drop_on_replace_ready_error_cancel_and_teardown() {
        use std::{boxed::Box, rc::Rc};
        for statuses in [&[0, 0][..], &[0, 1][..], &[0, 3][..], &[0][..]] {
            let state = Rc::new(state(statuses));
            let nested = state.clone();
            let (w, _guard) = crate::async_test::reentrant(move || {
                let wake = critical_section::with(|cs| {
                    nested.borrow(cs).borrow_mut().as_mut().unwrap().interrupt()
                });
                if let Some(wake) = wake {
                    wake.wake();
                }
            });
            let mut wait = ByteWait {
                state: &state,
                operation: Operation::Read,
            };
            assert!(
                Pin::new(&mut wait)
                    .poll(&mut Context::from_waker(&w))
                    .is_pending()
            );
            drop(w);
            if statuses.len() == 2 {
                let _ = Pin::new(&mut wait).poll(&mut Context::from_waker(Waker::noop()));
            }
            drop(wait);
            assert!(critical_section::with(|cs| state
                .borrow(cs)
                .borrow()
                .as_ref()
                .unwrap()
                .waker
                .is_none()));
        }
        let words = Box::leak(Box::new([0u32; 8]));
        words[1] = 0x40;
        words[3] = 3;
        let storage = Box::leak(Box::new(UartIrqState::new()));
        let (uart, irq) = unsafe {
            Uart::inherited(UartToken::new(words.as_mut_ptr() as u64)).into_async(storage)
        }
        .unwrap();
        let irq = Rc::new(irq);
        let nested = irq.clone();
        let (w, _guard) = crate::async_test::reentrant(move || nested.on_interrupt());
        critical_section::with(|cs| {
            uart.state
                .inner
                .borrow(cs)
                .borrow_mut()
                .as_mut()
                .unwrap()
                .waker = Some(w)
        });
        drop(uart);
        irq.on_interrupt();
    }
}
