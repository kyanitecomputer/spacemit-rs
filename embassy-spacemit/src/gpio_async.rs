//! Same-hart IRQ-backed edge/level waits. One exclusive input wait per controller.
use super::*;
use core::{
    cell::RefCell,
    future::Future,
    pin::Pin as FuturePin,
    task::{Context, Poll, Waker},
};
use critical_section::Mutex;

trait EdgeIo: Copy + Unpin {
    fn high(self) -> bool;
    fn arm(self, edges: Edges);
    fn pending(self) -> bool;
    fn disarm(self);
}
#[derive(Clone, Copy)]
struct Hardware {
    bank: Bank,
    mask: u32,
}
impl EdgeIo for Hardware {
    fn high(self) -> bool {
        reg!(self.bank, gpio_plr, gplr).read().0 & self.mask != 0
    }
    fn arm(self, edges: Edges) {
        let Self { bank, mask } = self;
        bank.gcpmask().modify(|v| v.0 &= !mask);
        reg!(bank, gpio_rer, grer).modify(|v| {
            v.0 = (v.0 & !mask)
                | if matches!(edges, Edges::Rising | Edges::Both) {
                    mask
                } else {
                    0
                }
        });
        reg!(bank, gpio_fer, gfer).modify(|v| {
            v.0 = (v.0 & !mask)
                | if matches!(edges, Edges::Falling | Edges::Both) {
                    mask
                } else {
                    0
                }
        });
        reg!(bank, gpio_edr_write, gedr_write).write(|v| v.0 = mask);
        bank.gcpmask().modify(|v| v.0 |= mask);
        crate::mailbox::mmio_fence(); // Order IRQ enable before level recheck.
    }
    fn pending(self) -> bool {
        reg!(self.bank, gpio_edr, gedr_read).read().0 & self.mask != 0
    }
    fn disarm(self) {
        let Self { bank, mask } = self;
        bank.gcpmask().modify(|v| v.0 &= !mask);
        reg!(bank, gpio_rer, grer).modify(|v| v.0 &= !mask);
        reg!(bank, gpio_fer, gfer).modify(|v| v.0 &= !mask);
        reg!(bank, gpio_edr_write, gedr_write).write(|v| v.0 = mask);
        crate::mailbox::mmio_fence(); // Mask/ACK ordered before controller completion.
    }
}
struct State<H> {
    hw: Option<H>,
    fired: bool,
    waker: Option<Waker>,
}
impl<H: EdgeIo> State<H> {
    const fn new() -> Self {
        Self {
            hw: None,
            fired: false,
            waker: None,
        }
    }
    fn cancel(&mut self) -> Option<Waker> {
        if let Some(hw) = self.hw.take() {
            hw.disarm();
        }
        self.fired = false;
        self.waker.take()
    }
    fn interrupt(&mut self) -> Option<Waker> {
        if let Some(hw) = self.hw
            && hw.pending()
        {
            hw.disarm(); // One shot. Preserve the observed edge even if GPLR changes back.
            self.fired = true;
            return self.waker.take();
        }
        None
    }
}
/// Caller-owned storage, borrowed exclusively by the driver/ISR pair.
/// No global array, allocation, static pin-number alias or cross-hart waker.
///
/// ```compile_fail
/// use embassy_spacemit::gpio::{Gpio, IrqState};
/// fn alias_state(a: Gpio, b: Gpio, state: &mut IrqState) {
///     let (_, irq) = unsafe { a.into_async(state) };
///     let _second = unsafe { b.into_async(state) };
///     irq.on_interrupt();
/// }
/// ```
pub struct IrqState {
    inner: Mutex<RefCell<State<Hardware>>>,
}
impl IrqState {
    pub const fn new() -> Self {
        Self {
            inner: Mutex::new(RefCell::new(State::new())),
        }
    }
}
impl Default for IrqState {
    fn default() -> Self {
        Self::new()
    }
}
pub struct AsyncGpio<'d> {
    gpio: Gpio,
    state: &'d IrqState,
}
pub struct GpioIrq<'d> {
    state: &'d IrqState,
    _local: PhantomData<*mut ()>,
}
pub struct AsyncInput<'a, 'd> {
    gpio: &'a mut AsyncGpio<'d>,
    index: u8,
}
impl Gpio {
    /// Split task ownership from an ISR handle; does not enable a controller IRQ.
    ///
    /// # Safety
    /// GPIO's mapping/ownership requirements still apply. Board must dispatch
    /// its dedicated RCPU GPIO interrupt to the returned handle on this hart,
    /// using the same critical-section implementation. No other edge sources
    /// may remain enabled on these owned banks. Pinmux wake detection is separate.
    /// Edges before the first poll finishes clearing/arming are not captured.
    pub unsafe fn into_async(self, state: &mut IrqState) -> (AsyncGpio<'_>, GpioIrq<'_>) {
        (
            AsyncGpio { gpio: self, state },
            GpioIrq {
                state,
                _local: PhantomData,
            },
        )
    }
}
impl<'d> AsyncGpio<'d> {
    pub fn input(&mut self, index: u8) -> Result<AsyncInput<'_, 'd>, Error> {
        self.gpio.input(index)?;
        Ok(AsyncInput { gpio: self, index })
    }
}
impl Drop for AsyncGpio<'_> {
    fn drop(&mut self) {
        drop(critical_section::with(|cs| {
            self.state.inner.borrow(cs).borrow_mut().cancel()
        }));
    }
}
impl GpioIrq<'_> {
    /// Dispatch before interrupt-controller completion. Reads only the active
    /// pin's pending latch, never drains unrelated banks or invokes task code.
    pub fn on_interrupt(&self) {
        let waker =
            critical_section::with(|cs| self.state.inner.borrow(cs).borrow_mut().interrupt());
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}
#[derive(Clone, Copy)]
enum Condition {
    High,
    Low,
    Rising,
    Falling,
    Any,
}
impl Condition {
    fn level(self) -> Option<bool> {
        match self {
            Self::High => Some(true),
            Self::Low => Some(false),
            _ => None,
        }
    }
    fn edges(self) -> Edges {
        match self {
            Self::High | Self::Rising => Edges::Rising,
            Self::Low | Self::Falling => Edges::Falling,
            Self::Any => Edges::Both,
        }
    }
}
struct Wait<'a, H: EdgeIo> {
    state: &'a Mutex<RefCell<State<H>>>,
    hw: H,
    condition: Condition,
    started: bool,
}
impl<H: EdgeIo> Future for Wait<'_, H> {
    type Output = ();
    fn poll(mut self: FuturePin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let mut incoming = Some(cx.waker().clone());
        let mut displaced = None;
        let mut completed = None;
        let result = critical_section::with(|cs| {
            let mut state = self.state.borrow(cs).borrow_mut();
            if !self.started && self.condition.level() == Some(self.hw.high()) {
                return Poll::Ready(());
            }
            displaced = state.waker.replace(incoming.take().unwrap());
            if !self.started {
                self.started = true;
                state.fired = false;
                state.hw = Some(self.hw);
                self.hw.arm(self.condition.edges());
            }
            if state.fired || self.condition.level() == Some(self.hw.high()) {
                completed = state.cancel();
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        });
        drop((incoming, displaced, completed)); // Waker callbacks may reenter the IRQ.
        result
    }
}
impl<H: EdgeIo> Drop for Wait<'_, H> {
    fn drop(&mut self) {
        if self.started {
            drop(critical_section::with(|cs| {
                self.state.borrow(cs).borrow_mut().cancel()
            }));
        }
    }
}
impl AsyncInput<'_, '_> {
    async fn wait(&mut self, condition: Condition) -> Result<(), Error> {
        let (bank, mask) = self.gpio.gpio.locate(self.index)?;
        Wait {
            state: &self.gpio.state.inner,
            hw: Hardware { bank, mask },
            condition,
            started: false,
        }
        .await;
        Ok(())
    }
}
impl ErrorType for AsyncInput<'_, '_> {
    type Error = Error;
}
impl InputPin for AsyncInput<'_, '_> {
    fn is_high(&mut self) -> Result<bool, Error> {
        let (bank, mask) = self.gpio.gpio.locate(self.index)?;
        Ok(Hardware { bank, mask }.high())
    }
    fn is_low(&mut self) -> Result<bool, Error> {
        self.is_high().map(|v| !v)
    }
}
impl embedded_hal_async::digital::Wait for AsyncInput<'_, '_> {
    async fn wait_for_high(&mut self) -> Result<(), Error> {
        self.wait(Condition::High).await
    }
    async fn wait_for_low(&mut self) -> Result<(), Error> {
        self.wait(Condition::Low).await
    }
    async fn wait_for_rising_edge(&mut self) -> Result<(), Error> {
        self.wait(Condition::Rising).await
    }
    async fn wait_for_falling_edge(&mut self) -> Result<(), Error> {
        self.wait(Condition::Falling).await
    }
    async fn wait_for_any_edge(&mut self) -> Result<(), Error> {
        self.wait(Condition::Any).await
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;
    struct Model {
        high: Cell<bool>,
        pending: Cell<bool>,
        enabled: Cell<bool>,
        edge: Cell<Edges>,
        on_arm: bool,
    }
    #[derive(Clone, Copy)]
    struct Io<'a>(&'a Model);
    impl EdgeIo for Io<'_> {
        fn high(self) -> bool {
            self.0.high.get()
        }
        fn arm(self, edge: Edges) {
            self.0.pending.set(self.0.on_arm);
            self.0.enabled.set(true);
            self.0.edge.set(edge);
        }
        fn pending(self) -> bool {
            self.0.pending.get()
        }
        fn disarm(self) {
            self.0.enabled.set(false);
            self.0.pending.set(false);
        }
    }
    #[test]
    fn public_wait_trait_cancel_preserves_other_pin_masks() {
        use embedded_hal_async::digital::Wait as _;
        let mut words = [0u32; 128];
        let regs = unsafe { Registers::from_ptr(words.as_mut_ptr().cast()) };
        let gpio = unsafe { Gpio::new(regs) };
        let bank = gpio.banks[0];
        bank.gcpmask().write(|v| v.0 = 1 << 30);
        reg!(bank, gpio_rer, grer).write(|v| v.0 = 1 << 30);
        let mut state = IrqState::new();
        let (mut gpio, irq) = unsafe { gpio.into_async(&mut state) };
        let mut input = gpio.input(31).unwrap();
        let mut wait = std::boxed::Box::pin(input.wait_for_high());
        assert!(
            wait.as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending()
        );
        assert_eq!(bank.gcpmask().read().0, 3 << 30);
        drop(wait);
        assert_eq!(bank.gcpmask().read().0, 1 << 30);
        assert_eq!(reg!(bank, gpio_rer, grer).read().0, 1 << 30);
        // RAM probe only: these writes do not emulate a W1C latch.
        irq.on_interrupt();
    }
    fn model(high: bool, on_arm: bool) -> Model {
        Model {
            high: Cell::new(high),
            pending: Cell::new(false),
            enabled: Cell::new(false),
            edge: Cell::new(Edges::Disabled),
            on_arm,
        }
    }
    #[test]
    fn edge_latched_during_arm_and_pulse_back_before_task_runs() {
        let model = model(false, true);
        let state = Mutex::new(RefCell::new(State::new()));
        let mut wait = Wait {
            state: &state,
            hw: Io(&model),
            condition: Condition::High,
            started: false,
        };
        let (waker, count) = crate::async_test::waker();
        let mut cx = Context::from_waker(&waker);
        assert!(FuturePin::new(&mut wait).poll(&mut cx).is_pending());
        let wake = critical_section::with(|cs| state.borrow(cs).borrow_mut().interrupt()).unwrap();
        wake.wake();
        assert_eq!(count.get(), 1);
        assert!(!model.enabled.get());
        assert!(FuturePin::new(&mut wait).poll(&mut cx).is_ready());
    }
    #[test]
    fn immediate_level_but_edge_requires_a_new_transition_and_cancel_disarms() {
        let model = model(true, false);
        let state = Mutex::new(RefCell::new(State::new()));
        let mut wait = Wait {
            state: &state,
            hw: Io(&model),
            condition: Condition::High,
            started: false,
        };
        let mut cx = Context::from_waker(Waker::noop());
        assert!(FuturePin::new(&mut wait).poll(&mut cx).is_ready());
        assert!(!model.enabled.get());
        drop(wait);
        let mut wait = Wait {
            state: &state,
            hw: Io(&model),
            condition: Condition::Rising,
            started: false,
        };
        assert!(FuturePin::new(&mut wait).poll(&mut cx).is_pending());
        assert_eq!(model.edge.get(), Edges::Rising);
        drop(wait);
        assert!(!model.enabled.get());
        assert!(critical_section::with(|cs| state.borrow(cs).borrow_mut().interrupt()).is_none());
    }
    #[test]
    fn repoll_replaces_waker_and_spurious_irq_does_not_complete() {
        let model = model(false, false);
        let state = Mutex::new(RefCell::new(State::new()));
        let mut wait = Wait {
            state: &state,
            hw: Io(&model),
            condition: Condition::Any,
            started: false,
        };
        let (first, old) = crate::async_test::waker();
        let (second, new) = crate::async_test::waker();
        assert!(
            FuturePin::new(&mut wait)
                .poll(&mut Context::from_waker(&first))
                .is_pending()
        );
        assert!(critical_section::with(|cs| state.borrow(cs).borrow_mut().interrupt()).is_none());
        assert!(
            FuturePin::new(&mut wait)
                .poll(&mut Context::from_waker(&second))
                .is_pending()
        );
        model.pending.set(true);
        critical_section::with(|cs| state.borrow(cs).borrow_mut().interrupt())
            .unwrap()
            .wake();
        assert_eq!((old.get(), new.get()), (0, 1));
        assert!(
            FuturePin::new(&mut wait)
                .poll(&mut Context::from_waker(&second))
                .is_ready()
        );
    }
    #[test]
    fn reentrant_waker_drop_on_replace_ready_cancel_and_teardown() {
        use std::{boxed::Box, rc::Rc};
        for outcome in 0..3 {
            let model = Box::leak(Box::new(model(false, false)));
            let state = Rc::new(Mutex::new(RefCell::new(State::new())));
            let nested = state.clone();
            let (w, _guard) = crate::async_test::reentrant(move || {
                let wake = critical_section::with(|cs| nested.borrow(cs).borrow_mut().interrupt());
                if let Some(wake) = wake {
                    wake.wake();
                }
            });
            let mut wait = Wait {
                state: &state,
                hw: Io(model),
                condition: Condition::High,
                started: false,
            };
            assert!(
                FuturePin::new(&mut wait)
                    .poll(&mut Context::from_waker(&w))
                    .is_pending()
            );
            drop(w); // State now owns the final Arc: replacement really runs Drop.
            if outcome == 0 {
                assert!(
                    FuturePin::new(&mut wait)
                        .poll(&mut Context::from_waker(Waker::noop()))
                        .is_pending()
                );
            } else if outcome == 1 {
                model.high.set(true);
                assert!(
                    FuturePin::new(&mut wait)
                        .poll(&mut Context::from_waker(Waker::noop()))
                        .is_ready()
                );
            }
            drop(wait);
            assert!(critical_section::with(|cs| state
                .borrow(cs)
                .borrow()
                .waker
                .is_none()));
        }
        let words = Box::leak(Box::new([0u32; 128]));
        let regs = unsafe { Registers::from_ptr(words.as_mut_ptr().cast()) };
        let storage = Box::leak(Box::new(IrqState::new()));
        let (gpio, irq) = unsafe { Gpio::new(regs).into_async(storage) };
        let irq = Rc::new(irq);
        let nested = irq.clone();
        let (w, _guard) = crate::async_test::reentrant(move || nested.on_interrupt());
        critical_section::with(|cs| gpio.state.inner.borrow(cs).borrow_mut().waker = Some(w));
        drop(gpio);
        irq.on_interrupt(); // Hardware-bearing state is already gone.
    }
}
