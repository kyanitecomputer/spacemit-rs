//! IRQ-backed byte master. Commands are synthesized, never read/replayed.
//! One deadline covers the transaction including STOP and bus release.
use super::*;
use core::{
    cell::RefCell,
    future::Future,
    pin::Pin,
    task::{Context, Poll, Waker},
};
use critical_section::Mutex;
use embassy_time::{Duration, Instant};
const STOP_IRQ: u32 = 1 << 25;
const OVERRUN: u32 = 1 << 31;
const ACK_NAK: u32 = 1 << 14;
const ERRORS: u32 = ARBITRATION | BUS_ERROR | OVERRUN;
const EVENTS: u32 = ERRORS | TX_EMPTY | RX_FULL | STOPPED;
// ICR[26] is detection enable, not the interrupt bit (25). GCD[21] is policy.
const IRQ_BITS: u32 = 0xfffc_0000 & !((1 << 21) | (1 << 26));
trait AsyncIo: Io {
    fn control(&mut self) -> u32;
}
impl AsyncIo for PacIo {
    fn control(&mut self) -> u32 {
        #[cfg(feature = "k1-rcpu")]
        {
            self.0.icr().read().0
        }
        #[cfg(not(feature = "k1-rcpu"))]
        {
            self.0.icr_read().read().0
        }
    }
}
struct State<I> {
    io: I,
    control: u32,
    hold: u32,
    armed: u32,
    pending: u32,
    waker: Option<Waker>,
    dirty: bool,
    poisoned: bool,
}
type Shared<I> = Mutex<RefCell<Option<State<I>>>>;
impl<I: AsyncIo> State<I> {
    fn mask(&mut self) {
        // Preserve final STOP/NAK policy, but never replay START/TB/reset/abort.
        self.io.command(self.control | self.hold);
        self.armed = 0;
    }
    fn arm(&mut self, ready: u32) {
        self.armed = ERRORS | STOP_IRQ | (ready & (TX_EMPTY | RX_FULL));
        self.io.command(self.control | self.hold | self.armed);
    }
    fn capture(&mut self) -> u32 {
        let status = self.io.status();
        let events = status & EVENTS;
        if events != 0 {
            self.pending |= events;
            if events & TX_EMPTY != 0 {
                self.pending |= status & ACK_NAK;
            }
            self.io.acknowledge(events); // Retain exact observed snapshot before W1C.
        }
        status
    }
    fn interrupt(&mut self) -> Option<Waker> {
        if self.armed == 0 {
            return None;
        }
        // ITE/IRF mean the byte (including ACK) completed; TB is hardware-cleared.
        // No FIFO/data reads, callbacks or user-buffer pointers live in the ISR.
        let status = self.capture();
        if status & EVENTS == 0 {
            return None;
        }
        self.mask();
        self.waker.take()
    }
    fn cancel(&mut self) -> Option<Waker> {
        // Cancellation is NOT bus recovery. No forced STOP after arbitration,
        // reset, GPIO pulses or replay of a possibly completed byte command.
        self.hold = 0;
        self.mask();
        if self.dirty {
            self.poisoned = true;
        }
        self.waker.take()
    }
    fn issue(&mut self, byte: Option<u8>, command: u32, ready: u32) -> Result<(), Error> {
        self.capture(); // Also observe errors that arrived while IRQs were masked.
        if let Some(error) = self.error(false) {
            return Err(error);
        }
        if self.pending & STOPPED != 0 {
            return Err(Error::Bus);
        } // Unexpected early STOP.
        // ITE can coexist with IRF in receive mode. Its NAK status must never
        // satisfy/reject the NEXT address or data byte's transmit wait.
        self.pending &= !(TX_EMPTY | RX_FULL | ACK_NAK);
        self.io.acknowledge(TX_EMPTY | RX_FULL);
        if let Some(byte) = byte {
            self.io.transmit(byte);
        }
        self.hold = command & (STOP | NAK);
        self.armed = ERRORS | STOP_IRQ | (ready & (TX_EMPTY | RX_FULL));
        self.dirty = true;
        self.io.command(self.control | self.armed | command);
        Ok(())
    }
    fn error(&mut self, transmitting: bool) -> Option<Error> {
        let error = if self.pending & ARBITRATION != 0 {
            Some(Error::Arbitration)
        } else if transmitting && self.pending & (TX_EMPTY | ACK_NAK) == TX_EMPTY | ACK_NAK {
            Some(Error::NoAcknowledge)
        } else if self.pending & BUS_ERROR != 0 {
            Some(Error::Bus)
        } else if self.pending & OVERRUN != 0 {
            Some(Error::Overrun)
        } else {
            None
        };
        self.poisoned |= error.is_some();
        error
    }
}
/// Caller-owned, exclusively borrowed ISR state; no global slot or heap.
pub struct IrqState {
    inner: Shared<PacIo>,
}
impl IrqState {
    pub const fn new() -> Self {
        Self {
            inner: Mutex::new(RefCell::new(None)),
        }
    }
}
impl Default for IrqState {
    fn default() -> Self {
        Self::new()
    }
}
pub struct AsyncI2c<'d> {
    state: &'d IrqState,
    timeout: Duration,
    _local: PhantomData<*mut ()>,
}
/// Local-only ISR capability, not a transferable interrupt-global slot.
///
/// ```compile_fail
/// use embassy_spacemit::i2c::I2cIrq;
/// fn migrate(irq: I2cIrq<'static>) {
///     fn send<T: Send>(_: T) {}
///     send(irq);
/// }
/// ```
pub struct I2cIrq<'d> {
    state: &'d IrqState,
    _local: PhantomData<*mut ()>,
}
impl I2c {
    /// Adopt this reserved idle byte master with a real transaction-wide timeout.
    ///
    /// ```compile_fail
    /// use embassy_spacemit::i2c::{I2c, IrqState};
    /// use embassy_time::Duration;
    /// fn duplicate(a: I2c, b: I2c, storage: &mut IrqState) {
    ///     let pair_a = unsafe { a.into_async(storage, Duration::from_secs(1)) }.unwrap();
    ///     let pair_b = unsafe { b.into_async(storage, Duration::from_secs(1)) }.unwrap();
    ///     drop((pair_a, pair_b));
    /// }
    /// ```
    /// The polling API remains separate; its register-attempt budget is unused.
    ///
    /// # Safety
    /// Existing mapping, pins, timing and exclusive ownership requirements apply.
    /// Board must route the dedicated IRQ to the returned handle on this hart,
    /// before controller completion, using the same local critical sections.
    /// All inherited internal IRQs must be disabled; no slave/DMA producer may
    /// access the controller. A working Embassy time driver is required. After
    /// partial cancellation/error, explicitly quiesce/recover before rebuilding.
    pub unsafe fn into_async(
        mut self,
        state: &mut IrqState,
        timeout: Duration,
    ) -> Result<(AsyncI2c<'_>, I2cIrq<'_>), Error> {
        if timeout.as_ticks() == 0 {
            return Err(Error::InvalidTimeout);
        }
        if self.master.poisoned {
            return Err(Error::RecoveryRequired);
        }
        let raw = self.master.io.control();
        if raw & IRQ_BITS != 0 {
            return Err(Error::UnsupportedMode);
        }
        let control = inherited_control(raw)?;
        if self.master.io.status() & BUSY != 0 {
            return Err(Error::Busy);
        }
        drop(critical_section::with(|cs| {
            state.inner.borrow(cs).borrow_mut().replace(State {
                io: self.master.io,
                control,
                hold: 0,
                armed: 0,
                pending: 0,
                waker: None,
                dirty: false,
                poisoned: false,
            })
        }));
        Ok((
            AsyncI2c {
                state,
                timeout,
                _local: PhantomData,
            },
            I2cIrq {
                state,
                _local: PhantomData,
            },
        ))
    }
}
impl I2cIrq<'_> {
    pub fn on_interrupt(&self) {
        let wake = critical_section::with(|cs| {
            self.state
                .inner
                .borrow(cs)
                .borrow_mut()
                .as_mut()
                .and_then(State::interrupt)
        });
        if let Some(wake) = wake {
            wake.wake();
        }
    }
}
impl AsyncI2c<'_> {
    pub fn recovery_required(&self) -> bool {
        critical_section::with(|cs| {
            self.state
                .inner
                .borrow(cs)
                .borrow()
                .as_ref()
                .is_some_and(|s| s.poisoned)
        })
    }
}
impl Drop for AsyncI2c<'_> {
    fn drop(&mut self) {
        drop(critical_section::with(|cs| {
            let mut removed = self.state.inner.borrow(cs).borrow_mut().take();
            let wake = removed.as_mut().and_then(State::cancel);
            (removed, wake)
        }));
    }
}
async fn run_with_deadline<I: AsyncIo>(
    shared: &Shared<I>,
    deadline: Instant,
    future: impl Future<Output = Result<(), Error>>,
) -> Result<(), Error> {
    match embassy_time::with_deadline(deadline, future).await {
        Ok(result) => result,
        Err(_) => {
            // Disarm before returning timeout, even if the completed wrapper
            // retains its inner future until the caller drops it.
            drop(critical_section::with(|cs| {
                shared.borrow(cs).borrow_mut().as_mut().unwrap().cancel()
            }));
            Err(Error::Timeout)
        }
    }
}
fn check_deadline(deadline: Option<Instant>) -> Result<(), Error> {
    if deadline.is_some_and(|d| Instant::now() >= d) {
        Err(Error::Timeout)
    } else {
        Ok(())
    }
}
struct Transaction<'a, I: AsyncIo> {
    shared: &'a Shared<I>,
    deadline: Option<Instant>,
}
impl<'a, I: AsyncIo> Transaction<'a, I> {
    fn begin(shared: &'a Shared<I>, deadline: Option<Instant>) -> Result<Self, Error> {
        check_deadline(deadline)?;
        critical_section::with(|cs| {
            let mut storage = shared.borrow(cs).borrow_mut();
            let state = storage.as_mut().expect("live driver");
            if state.poisoned {
                return Err(Error::RecoveryRequired);
            }
            if state.io.status() & BUSY != 0 {
                return Err(Error::Busy);
            }
            state.pending = 0;
            state.io.acknowledge(EVENTS); // Only this owned engine's stale events.
            Ok(Self { shared, deadline })
        })
    }
    fn issue(&self, byte: Option<u8>, command: u32, ready: u32) -> Result<(), Error> {
        check_deadline(self.deadline)?;
        critical_section::with(|cs| {
            self.shared
                .borrow(cs)
                .borrow_mut()
                .as_mut()
                .unwrap()
                .issue(byte, command, ready)
        })
    }
    async fn wait(&self, ready: u32, transmitting: bool) -> Result<(), Error> {
        Wait {
            shared: self.shared,
            ready,
            transmitting,
            deadline: self.deadline,
        }
        .await
    }
    fn receive(&self) -> u8 {
        critical_section::with(|cs| {
            self.shared
                .borrow(cs)
                .borrow_mut()
                .as_mut()
                .unwrap()
                .io
                .receive()
        })
    }
    async fn finish(&self) -> Result<(), Error> {
        self.wait(STOPPED, false).await?;
        // STOP is now observed. Removing its policy cannot retrigger a byte.
        critical_section::with(|cs| {
            let mut storage = self.shared.borrow(cs).borrow_mut();
            let state = storage.as_mut().unwrap();
            state.hold = 0;
            state.mask();
        });
        loop {
            check_deadline(self.deadline)?;
            let mut completed = None;
            let done = critical_section::with(|cs| {
                let mut storage = self.shared.borrow(cs).borrow_mut();
                let state = storage.as_mut().unwrap();
                let status = state.capture();
                if let Some(error) = state.error(false) {
                    return Err(error);
                }
                if status & BUSY != 0 {
                    return Ok(false);
                }
                state.dirty = false;
                state.pending = 0;
                completed = state.waker.take();
                Ok(true)
            });
            drop(completed);
            let done = done?;
            if done {
                return Ok(());
            }
            // There is no separate proven bus-release IRQ after MSD. Do not spin.
            embassy_time::Timer::after_micros(50).await;
        }
    }
}
impl<I: AsyncIo> Drop for Transaction<'_, I> {
    fn drop(&mut self) {
        drop(critical_section::with(|cs| {
            self.shared
                .borrow(cs)
                .borrow_mut()
                .as_mut()
                .and_then(State::cancel)
        }));
    }
}
struct Wait<'a, I> {
    shared: &'a Shared<I>,
    ready: u32,
    transmitting: bool,
    deadline: Option<Instant>,
}
impl<I: AsyncIo> Future for Wait<'_, I> {
    type Output = Result<(), Error>;
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        if let Err(e) = check_deadline(self.deadline) {
            return Poll::Ready(Err(e));
        }
        let mut incoming = Some(cx.waker().clone());
        let mut displaced = None;
        let mut completed = None;
        let result = critical_section::with(|cs| {
            let mut storage = self.shared.borrow(cs).borrow_mut();
            let state = storage.as_mut().unwrap();
            displaced = state.waker.replace(incoming.take().unwrap());
            state.capture();
            if let Some(error) = state.error(self.transmitting) {
                state.mask();
                completed = state.waker.take();
                return Poll::Ready(Err(error));
            }
            if state.pending & self.ready != 0 {
                state.pending &= !(self.ready | if self.transmitting { ACK_NAK } else { 0 });
                state.mask();
                completed = state.waker.take();
                Poll::Ready(Ok(()))
            } else {
                // Issue() already armed before TB. Only rearm here after an ISR
                // captured a completed byte/STOP; never replay TB from a read.
                if state.armed == 0 {
                    state.arm(self.ready);
                    state.capture();
                }
                Poll::Pending
            }
        });
        drop((incoming, displaced, completed));
        let recheck = result.is_pending()
            && critical_section::with(|cs| {
                self.shared.borrow(cs).borrow().as_ref().unwrap().pending & (self.ready | ERRORS)
                    != 0
            });
        if recheck {
            cx.waker().wake_by_ref();
        } // Outside the state borrow.
        result
    }
}
fn validate(address: u8, ops: &[Operation<'_>]) -> Result<(), Error> {
    if address > 0x7f {
        return Err(Error::InvalidAddress);
    }
    if ops.iter().any(|op| match op {
        Operation::Read(v) => v.is_empty(),
        Operation::Write(v) => v.is_empty(),
    }) {
        return Err(Error::EmptyOperation);
    }
    Ok(())
}
async fn cooperate() {
    let mut yielded = false;
    core::future::poll_fn(|cx| {
        if yielded {
            Poll::Ready(())
        } else {
            yielded = true;
            cx.waker().wake_by_ref();
            Poll::Pending
        }
    })
    .await;
}
async fn transfer<I: AsyncIo>(
    shared: &Shared<I>,
    address: u8,
    ops: &mut [Operation<'_>],
    deadline: Option<Instant>,
) -> Result<(), Error> {
    validate(address, ops)?;
    if ops.is_empty() {
        return Ok(());
    }
    if address == 0
        && critical_section::with(|cs| {
            shared.borrow(cs).borrow().as_ref().unwrap().control & (1 << 21) == 0
        })
    {
        return Err(Error::UnsupportedMode);
    }
    let transaction = Transaction::begin(shared, deadline)?;
    let mut previous = None;
    for index in 0..ops.len() {
        let reading = matches!(ops[index], Operation::Read(_));
        let last = index + 1 == ops.len();
        let next_read = !last && matches!(ops[index + 1], Operation::Read(_));
        if previous != Some(reading) {
            transaction.issue(
                Some((address << 1) | u8::from(reading)),
                START | BYTE,
                TX_EMPTY,
            )?;
            transaction.wait(TX_EMPTY, true).await?;
        }
        match &mut ops[index] {
            Operation::Write(bytes) => {
                for (n, byte) in bytes.iter().enumerate() {
                    transaction.issue(
                        Some(*byte),
                        BYTE | if last && n + 1 == bytes.len() {
                            STOP
                        } else {
                            0
                        },
                        TX_EMPTY,
                    )?;
                    transaction.wait(TX_EMPTY, true).await?;
                    cooperate().await;
                }
            }
            Operation::Read(bytes) => {
                let len = bytes.len();
                for (n, byte) in bytes.iter_mut().enumerate() {
                    transaction.issue(
                        None,
                        BYTE | if n + 1 == len && !next_read { NAK } else { 0 }
                            | if last && n + 1 == len { STOP } else { 0 },
                        RX_FULL,
                    )?;
                    transaction.wait(RX_FULL, false).await?;
                    *byte = transaction.receive();
                    cooperate().await;
                }
            }
        }
        previous = Some(reading);
    }
    transaction.finish().await
}
impl embedded_hal::i2c::ErrorType for AsyncI2c<'_> {
    type Error = Error;
}
impl embedded_hal_async::i2c::I2c for AsyncI2c<'_> {
    /// Deadline/cancellation can leave bytes on the bus and partial read data.
    /// Every active error/drop poisons this driver; no automatic recovery/replay.
    async fn transaction(
        &mut self,
        address: u8,
        operations: &mut [Operation<'_>],
    ) -> Result<(), Error> {
        validate(address, operations)?;
        if self.recovery_required() {
            return Err(Error::RecoveryRequired);
        }
        if operations.is_empty() {
            return Ok(());
        }
        let deadline = Instant::now()
            .checked_add(self.timeout)
            .ok_or(Error::InvalidTimeout)?;
        run_with_deadline(
            &self.state.inner,
            deadline,
            transfer(&self.state.inner, address, operations, Some(deadline)),
        )
        .await
    }
}

#[cfg(test)]
#[path = "i2c_async_tests.rs"]
mod tests;
