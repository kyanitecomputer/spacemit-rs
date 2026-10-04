//! IRQ-backed, one-outstanding-byte SPI. RFT=0 wakes even for a short tail.
//! Final BSY deassertion is timer-assisted, not a fictitious completion IRQ.
use super::*;
use core::{
    cell::RefCell,
    future::Future,
    pin::Pin,
    task::{Context, Poll, Waker},
};
use critical_section::Mutex;
use embassy_time::{Duration, Instant};
const TX_IRQ: u32 = 1 << 3;
const RX_IRQ: u32 = 1 << 2;
const COUNT_IRQ: u32 = 1 << 6;
const UNDERRUN_MASK: u32 = 1 << 5;
const OVERRUN_MASK: u32 = 1 << 4;
const MASKED: u32 = UNDERRUN_MASK | OVERRUN_MASK;
const FIFO_THRESHOLDS: u32 = 0x3ff;
trait AsyncIo: Io {
    fn interrupts(&mut self, bits: u32);
    fn acknowledge(&mut self, bits: u32);
}
impl AsyncIo for PacIo {
    fn interrupts(&mut self, bits: u32) {
        // RIM/TIM have inverted polarity. Zero would UNMASK error interrupts.
        self.0.ssinten().modify(|v| v.0 = (v.0 & !0x7f) | bits);
        crate::mailbox::mmio_fence();
    }
    fn acknowledge(&mut self, bits: u32) {
        self.0.sssr_write().write(|v| v.0 = bits & ERRORS);
        crate::mailbox::mmio_fence();
    }
}
struct State<I> {
    io: I,
    errors: u32,
    waker: Option<Waker>,
    dirty: bool,
    poisoned: bool,
}
type Shared<I> = Mutex<RefCell<Option<State<I>>>>;
impl<I: AsyncIo> State<I> {
    fn cancel(&mut self) -> Option<Waker> {
        self.io.interrupts(MASKED);
        if self.dirty {
            self.poisoned = true;
        }
        // No FIFO reset/drain, clock change, disable or CS assertion/deassertion.
        self.waker.take()
    }
    fn status(&mut self) -> Result<u32, Error> {
        let status = self.io.status();
        self.errors |= status & ERRORS;
        self.poisoned |= self.errors != 0;
        if self.errors & (1 << 20) != 0 {
            Err(Error::Overrun)
        } else if self.errors & (1 << 21) != 0 {
            Err(Error::Collision)
        } else {
            Ok(status)
        }
    }
    fn interrupt(&mut self) -> Option<Waker> {
        self.io.interrupts(MASKED); // Bounded one-shot service; no level storm.
        let status = self.io.status();
        self.errors |= status & ERRORS;
        self.poisoned |= self.errors != 0;
        if status & ERRORS != 0 {
            self.io.acknowledge(status & ERRORS);
        }
        self.waker.take() // Task owns all FIFO reads and user memory.
    }
}
/// Caller-owned state borrowed by exactly one driver/ISR pair.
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
pub struct AsyncSpi<'d> {
    state: &'d IrqState,
    timeout: Duration,
    _local: PhantomData<*mut ()>,
}
/// Same-hart IRQ capability; the driver and ISR must not migrate.
///
/// ```compile_fail
/// use embassy_spacemit::spi::SpiIrq;
/// fn migrate(irq: SpiIrq<'static>) {
///     fn send<T: Send>(_: T) {}
///     send(irq);
/// }
/// ```
pub struct SpiIrq<'d> {
    state: &'d IrqState,
    _local: PhantomData<*mut ()>,
}
impl Spi {
    /// Adopt this idle master and set only FIFO trigger thresholds to zero.
    ///
    /// ```compile_fail
    /// use embassy_spacemit::spi::{Spi, IrqState};
    /// use embassy_time::Duration;
    /// fn duplicate(a: Spi, b: Spi, storage: &mut IrqState) {
    ///     let pair_a = unsafe { a.into_async(storage, Duration::from_secs(1)) }.unwrap();
    ///     let pair_b = unsafe { b.into_async(storage, Duration::from_secs(1)) }.unwrap();
    ///     drop((pair_a, pair_b));
    /// }
    /// ```
    /// This conservative byte path does not pipeline, pack or use DMA. It owns
    /// SSINTEN (including inverted RIM/TIM); leaves rate/mode/CS unchanged.
    ///
    /// # Safety
    /// Existing mapping, clock, pin and exclusive bus/CS ownership requirements
    /// apply. Board must dispatch the dedicated IRQ here on this same hart,
    /// before controller completion, using the same local critical sections.
    /// A working Embassy time driver is required. Cancellation may leave an
    /// in-flight byte/stale FIFO data; quiesce/recover before rebuilding.
    pub unsafe fn into_async(
        mut self,
        state: &mut IrqState,
        timeout: Duration,
    ) -> Result<(AsyncSpi<'_>, SpiIrq<'_>), Error> {
        if timeout.as_ticks() == 0 {
            return Err(Error::InvalidTimeout);
        }
        if self.engine.poisoned {
            return Err(Error::RecoveryRequired);
        }
        let status = self.engine.io.status();
        if status & ERRORS != 0 {
            return Err(if status & (1 << 20) != 0 {
                Error::Overrun
            } else {
                Error::Collision
            });
        }
        if status & (BUSY | TX_LEVEL | RX_DATA) != 0 {
            return Err(Error::Busy);
        }
        self.engine.io.interrupts(MASKED);
        #[cfg(feature = "k1-rcpu")]
        {
            // STRF[19] selects FIFO test access, not a reset trigger. Keep
            // test access disabled using the conservative direct-write alias.
            let fifo = self.engine.io.0.ssfcr().read().0;
            self.engine
                .io
                .0
                .ssfcr_write()
                .write(|v| v.0 = fifo & !(FIFO_THRESHOLDS | (1 << 19)));
        }
        #[cfg(not(feature = "k1-rcpu"))]
        self.engine.io.0.ssfcr().modify(|v| v.0 &= !FIFO_THRESHOLDS);
        crate::mailbox::mmio_fence();
        drop(critical_section::with(|cs| {
            state.inner.borrow(cs).borrow_mut().replace(State {
                io: self.engine.io,
                errors: 0,
                waker: None,
                dirty: false,
                poisoned: false,
            })
        }));
        Ok((
            AsyncSpi {
                state,
                timeout,
                _local: PhantomData,
            },
            SpiIrq {
                state,
                _local: PhantomData,
            },
        ))
    }
}
impl SpiIrq<'_> {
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
impl AsyncSpi<'_> {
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
    async fn execute(&mut self, buffers: Buffers<'_>) -> Result<(), Error> {
        let deadline = Instant::now()
            .checked_add(self.timeout)
            .ok_or(Error::InvalidTimeout)?;
        run_with_deadline(
            &self.state.inner,
            deadline,
            transfer(&self.state.inner, buffers, Some(deadline)),
        )
        .await
    }
}
impl Drop for AsyncSpi<'_> {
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
            // TimeoutFuture can retain its inner future after returning Ready.
            // Disarm/poison BEFORE reporting timeout, not only on later Drop.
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
struct Transfer<'a, I: AsyncIo> {
    shared: &'a Shared<I>,
    deadline: Option<Instant>,
}
impl<'a, I: AsyncIo> Transfer<'a, I> {
    fn begin(shared: &'a Shared<I>, deadline: Option<Instant>) -> Result<Self, Error> {
        check_deadline(deadline)?;
        critical_section::with(|cs| {
            let mut storage = shared.borrow(cs).borrow_mut();
            let state = storage.as_mut().unwrap();
            if state.poisoned {
                return Err(Error::RecoveryRequired);
            }
            let status = state.status()?;
            if status & (BUSY | TX_LEVEL | RX_DATA) != 0 {
                return Err(Error::Busy);
            }
            Ok(Self { shared, deadline })
        })
    }
    async fn exchange(&self, byte: u8) -> Result<u8, Error> {
        Wait {
            shared: self.shared,
            bit: TX_SPACE,
            deadline: self.deadline,
        }
        .await?;
        check_deadline(self.deadline)?;
        critical_section::with(|cs| {
            let mut storage = self.shared.borrow(cs).borrow_mut();
            let state = storage.as_mut().unwrap();
            state.status()?;
            state.dirty = true; // Before the native FIFO write can clock any bits.
            state.io.transmit(byte);
            crate::mailbox::mmio_fence();
            Ok(())
        })?;
        Wait {
            shared: self.shared,
            bit: RX_DATA,
            deadline: self.deadline,
        }
        .await?;
        Ok(critical_section::with(|cs| {
            self.shared
                .borrow(cs)
                .borrow_mut()
                .as_mut()
                .unwrap()
                .io
                .receive()
        }))
    }
    async fn finish(&self) -> Result<(), Error> {
        loop {
            check_deadline(self.deadline)?;
            let mut completed = None;
            let done = critical_section::with(|cs| {
                let mut storage = self.shared.borrow(cs).borrow_mut();
                let state = storage.as_mut().unwrap();
                let status = state.status()?;
                if status & RX_DATA != 0 {
                    return Err(Error::Busy);
                } // Never discard unexpected data.
                if status & (BUSY | TX_LEVEL) != 0 {
                    state.dirty = true;
                    return Ok(false);
                }
                state.io.interrupts(MASKED);
                state.dirty = false;
                completed = state.waker.take();
                Ok(true)
            });
            drop(completed);
            let done = done?;
            if done {
                return Ok(());
            }
            // TFS can already be high while the shift register is still busy.
            // Do not enable TIE as a surrogate BSY-completion interrupt.
            embassy_time::Timer::after_micros(50).await;
        }
    }
}
impl<I: AsyncIo> Drop for Transfer<'_, I> {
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
    bit: u32,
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
            state.io.interrupts(
                UNDERRUN_MASK | COUNT_IRQ | if self.bit == TX_SPACE { TX_IRQ } else { RX_IRQ },
            );
            // Register/enable/recheck under the ISR lock. FIFO ownership ensures
            // a ready RX byte cannot disappear before the task reads it.
            match state.status() {
                Err(error) => {
                    state.io.interrupts(MASKED);
                    completed = state.waker.take();
                    Poll::Ready(Err(error))
                }
                Ok(status) if status & self.bit != 0 => {
                    state.io.interrupts(MASKED);
                    completed = state.waker.take();
                    Poll::Ready(Ok(()))
                }
                Ok(_) => Poll::Pending,
            }
        });
        drop((incoming, displaced, completed));
        result
    }
}
enum Buffers<'a> {
    Read(&'a mut [u8]),
    Write(&'a [u8]),
    Separate(&'a mut [u8], &'a [u8]),
    InPlace(&'a mut [u8]),
    Flush,
}
impl Buffers<'_> {
    fn len(&self) -> usize {
        match self {
            Self::Read(v) | Self::InPlace(v) => v.len(),
            Self::Write(v) => v.len(),
            Self::Separate(r, w) => r.len().max(w.len()),
            Self::Flush => 0,
        }
    }
    fn outgoing(&self, n: usize) -> u8 {
        match self {
            Self::Write(v) => v.get(n).copied().unwrap_or(0),
            Self::InPlace(v) => v.get(n).copied().unwrap_or(0),
            Self::Separate(_, v) => v.get(n).copied().unwrap_or(0),
            _ => 0,
        }
    }
    fn incoming(&mut self, n: usize, value: u8) {
        match self {
            Self::Read(v) | Self::InPlace(v) | Self::Separate(v, _) => {
                if let Some(byte) = v.get_mut(n) {
                    *byte = value;
                }
            }
            _ => {}
        }
    }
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
    mut buffers: Buffers<'_>,
    deadline: Option<Instant>,
) -> Result<(), Error> {
    let transfer = Transfer::begin(shared, deadline)?;
    for n in 0..buffers.len() {
        let value = transfer.exchange(buffers.outgoing(n)).await?;
        buffers.incoming(n, value);
        cooperate().await; // Bounded task work; the deadline also polls at this yield.
    }
    transfer.finish().await
}
impl embedded_hal::spi::ErrorType for AsyncSpi<'_> {
    type Error = Error;
}
impl embedded_hal_async::spi::SpiBus<u8> for AsyncSpi<'_> {
    async fn read(&mut self, words: &mut [u8]) -> Result<(), Error> {
        self.execute(Buffers::Read(words)).await
    }
    async fn write(&mut self, words: &[u8]) -> Result<(), Error> {
        self.execute(Buffers::Write(words)).await
    }
    async fn transfer(&mut self, read: &mut [u8], write: &[u8]) -> Result<(), Error> {
        self.execute(Buffers::Separate(read, write)).await
    }
    /// Earlier bytes may be overwritten before cancellation; no hidden rollback.
    async fn transfer_in_place(&mut self, words: &mut [u8]) -> Result<(), Error> {
        self.execute(Buffers::InPlace(words)).await
    }
    async fn flush(&mut self) -> Result<(), Error> {
        self.execute(Buffers::Flush).await
    }
}

#[cfg(test)]
#[path = "spi_async_tests.rs"]
mod tests;
