//! Absolute-deadline time queue using the selected core's native frequency.
//! No periodic tick and no allocator. The queue supports eight distinct wakers;
//! on overflow the driver wakes an evicted waiter to retry, never silently drops it.
#[cfg(any(test, feature = "time-driver"))]
use core::task::Waker;

/// 131072 Hz on N308, 24 MHz on RT24; no-chip builds use Embassy's default.
pub const TICK_HZ: u64 = embassy_time_driver::TICK_HZ;
#[cfg(any(feature = "k1-rcpu", feature = "k3-rcpu0", feature = "k3-rcpu1"))]
const _: () = assert!(TICK_HZ == spacemit_pac::chip::TIMER_HZ);
/// RT24 banks are independent controllers, not ordinary CLINT hart slots.
pub const HART_BANK_STRIDE: usize = 0x0800_0000;

#[cfg(any(test, feature = "time-driver"))]
pub(crate) trait AlarmClock {
    fn now(&self) -> u64;
    fn set_compare(&self, deadline: u64);
}

// Queue operations move owned wakers only. The caller must dispatch returned
// callbacks after releasing its RefCell borrow, including duplicate drops.
#[cfg(any(test, feature = "time-driver"))]
struct Alarm {
    at: u64,
    waker: Waker,
}
#[cfg(any(test, feature = "time-driver"))]
pub(crate) struct Dispatch {
    wake: [Option<Waker>; 9], // At most one eviction plus eight expirations.
    unused: Option<Waker>,
}
#[cfg(any(test, feature = "time-driver"))]
impl Dispatch {
    fn new() -> Self {
        Self {
            wake: [const { None }; 9],
            unused: None,
        }
    }
    fn push(&mut self, waker: Waker) {
        *self
            .wake
            .iter_mut()
            .find(|slot| slot.is_none())
            .expect("bounded dispatch") = Some(waker);
    }
    pub fn dispatch(self) {
        for waker in self.wake.into_iter().flatten() {
            waker.wake();
        }
        drop(self.unused);
    }
}
#[cfg(any(test, feature = "time-driver"))]
pub(crate) struct AlarmQueue {
    queue: [Option<Alarm>; 8],
}
#[cfg(any(test, feature = "time-driver"))]
impl AlarmQueue {
    pub const fn new() -> Self {
        Self {
            queue: [const { None }; 8],
        }
    }
    fn insert(&mut self, at: u64, waker: Waker) -> Dispatch {
        let mut dispatch = Dispatch::new();
        if let Some(alarm) = self
            .queue
            .iter_mut()
            .flatten()
            .find(|a| a.waker.will_wake(&waker))
        {
            alarm.at = alarm.at.min(at);
            dispatch.unused = Some(waker);
        } else {
            // Match the former queue's last-slot eviction policy on overflow.
            let slot = self.queue.iter().position(Option::is_none).unwrap_or(7);
            if let Some(evicted) = self.queue[slot].take() {
                dispatch.push(evicted.waker);
            }
            self.queue[slot] = Some(Alarm { at, waker });
        }
        dispatch
    }
    pub fn schedule(&mut self, clock: &impl AlarmClock, at: u64, waker: Waker) -> Dispatch {
        let mut dispatch = self.insert(at, waker);
        self.service_into(clock, &mut dispatch);
        dispatch
    }
    pub fn service(&mut self, clock: &impl AlarmClock) -> Dispatch {
        let mut dispatch = Dispatch::new();
        self.service_into(clock, &mut dispatch);
        dispatch
    }
    fn service_into(&mut self, clock: &impl AlarmClock, dispatch: &mut Dispatch) {
        loop {
            let now = clock.now();
            let mut next = u64::MAX;
            for slot in &mut self.queue {
                if let Some(alarm) = slot.as_ref() {
                    if alarm.at <= now {
                        dispatch.push(slot.take().unwrap().waker);
                    } else {
                        next = next.min(alarm.at);
                    }
                }
            }
            clock.set_compare(next);
            // Recheck after the write: expire alarms that raced compare setup.
            if next == u64::MAX || next > clock.now() {
                return;
            }
        }
    }
}

/// RV32 consistent counter read: high/low/high, retry on rollover.
#[cfg(any(test, all(feature = "time-driver", feature = "k1-rcpu")))]
pub(crate) fn read_split(mut high: impl FnMut() -> u32, mut low: impl FnMut() -> u32) -> u64 {
    loop {
        let hi = high();
        let lo = low();
        if hi == high() {
            return (u64::from(hi) << 32) | u64::from(lo);
        }
    }
}

/// RV32 compare update (NMSIS sequence): low=max, high, final low.
/// All writes are full-width, never read-modify-write.
#[cfg(any(test, all(feature = "time-driver", feature = "k1-rcpu")))]
pub(crate) fn write_split(value: u64, mut low: impl FnMut(u32), mut high: impl FnMut(u32)) {
    low(u32::MAX);
    high((value >> 32) as u32);
    low(value as u32);
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;
    use std::{
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
        task::Wake,
        vec::Vec,
    };
    struct Counter(AtomicUsize);
    impl Wake for Counter {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
        fn wake_by_ref(self: &Arc<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
    fn waiter() -> (Arc<Counter>, Waker) {
        let c = Arc::new(Counter(AtomicUsize::new(0)));
        (c.clone(), Waker::from(c))
    }
    struct Clock {
        time: Cell<u64>,
        compare: Cell<u64>,
        advance_on_write: Cell<bool>,
    }
    impl Clock {
        fn new(time: u64) -> Self {
            Self {
                time: Cell::new(time),
                compare: Cell::new(0),
                advance_on_write: Cell::new(false),
            }
        }
    }
    impl AlarmClock for Clock {
        fn now(&self) -> u64 {
            self.time.get()
        }
        fn set_compare(&self, deadline: u64) {
            self.compare.set(deadline);
            if self.advance_on_write.replace(false) {
                self.time.set(deadline);
            }
        }
    }
    #[test]
    fn wakes_at_deadline_and_rearms_earliest() {
        let clock = Clock::new(100);
        let mut q = AlarmQueue::new();
        let (a, wa) = waiter();
        let (b, wb) = waiter();
        q.schedule(&clock, 300, wa.clone()).dispatch();
        q.schedule(&clock, 200, wb.clone()).dispatch();
        assert_eq!(clock.compare.get(), 200);
        clock.time.set(199);
        q.service(&clock).dispatch();
        assert_eq!(b.0.load(Ordering::SeqCst), 0);
        clock.time.set(200);
        q.service(&clock).dispatch();
        assert_eq!(b.0.load(Ordering::SeqCst), 1);
        assert_eq!(a.0.load(Ordering::SeqCst), 0);
        assert_eq!(clock.compare.get(), 300);
        clock.time.set(300);
        q.service(&clock).dispatch();
        assert_eq!(a.0.load(Ordering::SeqCst), 1);
        assert_eq!(clock.compare.get(), u64::MAX);
    }
    #[test]
    fn compare_write_race_wakes_instead_of_losing_alarm() {
        let clock = Clock::new(0);
        clock.advance_on_write.set(true);
        let mut q = AlarmQueue::new();
        let (count, w) = waiter();
        q.schedule(&clock, 10, w.clone()).dispatch();
        assert_eq!(count.0.load(Ordering::SeqCst), 1);
        assert_eq!(clock.compare.get(), u64::MAX);
    }
    #[test]
    fn duplicate_waker_keeps_earliest_and_past_wakes_now() {
        let clock = Clock::new(10);
        let mut q = AlarmQueue::new();
        let (c, w) = waiter();
        q.schedule(&clock, 40, w.clone()).dispatch();
        q.schedule(&clock, 50, w.clone()).dispatch();
        assert_eq!(clock.compare.get(), 40);
        q.schedule(&clock, 30, w.clone()).dispatch();
        assert_eq!(clock.compare.get(), 30);
        q.schedule(&clock, 9, w.clone()).dispatch();
        assert_eq!(c.0.load(Ordering::SeqCst), 1);
    }
    #[test]
    fn queue_exhaustion_wakes_evicted_waiter() {
        let clock = Clock::new(0);
        let mut q = AlarmQueue::new();
        let waiters: Vec<_> = (0..9).map(|_| waiter()).collect();
        for (_, w) in &waiters {
            q.schedule(&clock, 100, w.clone()).dispatch();
        }
        assert_eq!(
            waiters
                .iter()
                .map(|(c, _)| c.0.load(Ordering::SeqCst))
                .sum::<usize>(),
            1
        );
        clock.time.set(100);
        q.service(&clock).dispatch();
        assert_eq!(
            waiters
                .iter()
                .map(|(c, _)| c.0.load(Ordering::SeqCst))
                .sum::<usize>(),
            9
        );
    }
    #[test]
    fn compare_race_and_preinit_service_dispatch_reentrant_callbacks_after_borrow() {
        use std::rc::Rc;
        for preinit in [false, true] {
            let clock = Rc::new(Clock::new(if preinit { 10 } else { 0 }));
            let queue = Rc::new(core::cell::RefCell::new(AlarmQueue::new()));
            let nested_clock = clock.clone();
            let nested_queue = queue.clone();
            let (nested, count) = crate::async_test::waker();
            let (w, _guard) = crate::async_test::reentrant(move || {
                let now = nested_clock.now();
                let dispatch =
                    nested_queue
                        .borrow_mut()
                        .schedule(&*nested_clock, now + 10, nested.clone());
                dispatch.dispatch();
            });
            if preinit {
                let dispatch = queue.borrow_mut().insert(1, w);
                dispatch.dispatch();
                let dispatch = queue.borrow_mut().service(&*clock);
                dispatch.dispatch();
            } else {
                clock.advance_on_write.set(true);
                let dispatch = queue.borrow_mut().schedule(&*clock, 1, w);
                dispatch.dispatch();
            }
            assert_eq!(count.get(), 0);
            let expected = clock.now() + 10;
            assert_eq!(
                clock.compare.get(),
                expected,
                "nested compare must not be overwritten"
            );
            clock.time.set(expected);
            let dispatch = queue.borrow_mut().service(&*clock);
            dispatch.dispatch();
            assert_eq!(count.get(), 1);
        }
    }
    #[test]
    fn rv32_rollover_retries_and_compare_write_order_is_safe() {
        let mut highs = [3, 4, 4, 4].into_iter();
        let mut lows = [u32::MAX, 7].into_iter();
        assert_eq!(
            read_split(|| highs.next().unwrap(), || lows.next().unwrap()),
            (4u64 << 32) | 7
        );
        let writes = core::cell::RefCell::new(Vec::new());
        write_split(
            0x1234_5678_9abc_def0,
            |v| writes.borrow_mut().push(("low", v)),
            |v| writes.borrow_mut().push(("high", v)),
        );
        assert_eq!(
            *writes.borrow(),
            [
                ("low", u32::MAX),
                ("high", 0x1234_5678),
                ("low", 0x9abc_def0)
            ]
        );
    }
}

#[cfg(all(
    feature = "time-driver",
    any(feature = "k1-rcpu", feature = "k3-rcpu0", feature = "k3-rcpu1")
))]
mod hardware {
    use super::*;
    use crate::{
        TimerToken,
        controllers::{ControllerError, check_hart},
    };
    use core::cell::RefCell;
    use critical_section::Mutex;
    use embassy_time_driver::Driver;
    use spacemit_pac as pac;

    #[cfg(feature = "k1-rcpu")]
    type Registers = pac::n308_timer::Timer;
    #[cfg(not(feature = "k1-rcpu"))]
    type Registers = pac::rt24_clint::Clint;
    struct Clock(Registers);
    impl AlarmClock for Clock {
        fn now(&self) -> u64 {
            #[cfg(feature = "k1-rcpu")]
            {
                read_split(|| self.0.mtime_hi().read(), || self.0.mtime_lo().read())
            }
            #[cfg(not(feature = "k1-rcpu"))]
            {
                self.0.mtime().read()
            }
        }
        fn set_compare(&self, deadline: u64) {
            #[cfg(feature = "k1-rcpu")]
            write_split(
                deadline,
                |v| self.0.mtimecmp_lo().write_value(v),
                |v| self.0.mtimecmp_hi().write_value(v),
            );
            #[cfg(not(feature = "k1-rcpu"))]
            self.0.mtimecmp().write_value(deadline);
            #[cfg(any(target_arch = "riscv32", target_arch = "riscv64"))]
            unsafe {
                core::arch::asm!("fence iorw, iorw", options(nostack))
            };
        }
    }
    struct State {
        clock: Option<Clock>,
        queue: AlarmQueue,
    }
    struct TimeDriver {
        state: Mutex<RefCell<State>>,
    }
    embassy_time_driver::time_driver_impl!(static DRIVER: TimeDriver = TimeDriver {
        state: Mutex::new(RefCell::new(State { clock: None, queue: AlarmQueue::new() }))
    });
    impl Driver for TimeDriver {
        fn now(&self) -> u64 {
            critical_section::with(|cs| {
                self.state
                    .borrow(cs)
                    .borrow()
                    .clock
                    .as_ref()
                    .map_or(0, AlarmClock::now)
            })
        }
        fn schedule_wake(&self, at: u64, waker: &Waker) {
            let incoming = waker.clone(); // RawWaker clone can reenter the driver.
            let dispatch = critical_section::with(|cs| {
                let mut state = self.state.borrow(cs).borrow_mut();
                let State { clock, queue } = &mut *state;
                if let Some(clock) = clock {
                    queue.schedule(clock, at, incoming)
                } else {
                    // Preserve pre-init scheduling without touching unmapped MMIO.
                    queue.insert(at, incoming)
                }
            });
            dispatch.dispatch();
        }
    }
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum TimerInitError {
        Controller(ControllerError),
        InvalidInheritedMode,
        AlreadyInitialized,
    }
    /// Install native-frequency time. No clock/source or counter reset occurs.
    /// On N308 reject stopped/auto-clear timers instead of silently changing
    /// inherited clock ownership. Board must confirm its 131072 Hz clock;
    /// RT24 must be 24 MHz. Call before enabling timer IRQ/global MIE.
    pub fn init(_token: TimerToken) -> Result<(), TimerInitError> {
        check_hart().map_err(TimerInitError::Controller)?;
        #[cfg(feature = "k1-rcpu")]
        let regs = {
            let (_, base) =
                crate::controllers::n308_regions().map_err(TimerInitError::Controller)?;
            let regs = unsafe { Registers::from_ptr(base as *mut ()) };
            let mode = regs.mtimectl().read();
            if mode.timestop() || mode.cmpclren() {
                return Err(TimerInitError::InvalidInheritedMode);
            }
            regs
        };
        #[cfg(not(feature = "k1-rcpu"))]
        let regs = unsafe { Registers::from_ptr(pac::chip::CLINT_BASE as *mut ()) };
        let dispatch = critical_section::with(|cs| {
            let mut state = DRIVER.state.borrow(cs).borrow_mut();
            if state.clock.is_some() {
                return Err(TimerInitError::AlreadyInitialized);
            }
            state.clock = Some(Clock(regs)); // Publish clock before reentrant callbacks.
            let State { clock, queue } = &mut *state;
            let clock = clock.as_ref().unwrap();
            clock.set_compare(u64::MAX);
            Ok(queue.service(clock))
        })?;
        dispatch.dispatch();
        Ok(())
    }
    // Exercise real Embassy deadlines with the native PAC clock backed by RAM.
    // Tests alone may substitute this clock; production still requires init().
    #[cfg(test)]
    pub(crate) fn with_test_clock(test: impl FnOnce(&dyn Fn(u64))) {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _lock = LOCK.lock().unwrap();
        let words = std::vec![core::cell::Cell::new(0u64); 0xc000 / 8].into_boxed_slice();
        let regs = unsafe { Registers::from_ptr(words.as_ptr().cast_mut().cast()) };
        #[cfg(feature = "k1-rcpu")]
        let time_address = regs.mtime_lo().as_ptr() as usize;
        #[cfg(not(feature = "k1-rcpu"))]
        let time_address = regs.mtime().as_ptr() as usize;
        let offset = time_address - words.as_ptr() as usize;
        assert_eq!(offset % 8, 0);
        #[cfg(feature = "k1-rcpu")]
        assert_eq!(regs.mtime_hi().as_ptr() as usize, time_address + 4);
        let counter = &words[offset / 8];
        let saved = critical_section::with(|cs| {
            core::mem::replace(
                &mut *DRIVER.state.borrow(cs).borrow_mut(),
                State {
                    clock: Some(Clock(regs)),
                    queue: AlarmQueue::new(),
                },
            )
        });
        struct Restore(Option<State>);
        impl Drop for Restore {
            fn drop(&mut self) {
                drop(critical_section::with(|cs| {
                    core::mem::replace(
                        &mut *DRIVER.state.borrow(cs).borrow_mut(),
                        self.0.take().unwrap(),
                    )
                }));
            }
        }
        let _restore = Restore(Some(saved)); // Also restore before RAM is freed on panic.
        test(&|ticks| {
            // Mutate simulation RAM, not a writable alias of hardware mtime.
            // In particular, the generated RT24 mtime accessor remains RO.
            critical_section::with(|_| counter.set(ticks));
            on_interrupt();
        });
    }

    #[cfg(test)]
    #[test]
    fn real_wake_and_drop_reenter_now_and_schedule_without_losing_nested_alarm() {
        with_test_clock(|advance| {
            let (nested, count) = crate::async_test::waker();
            let (w, _guard) = crate::async_test::reentrant(move || {
                let now = embassy_time::Instant::now().as_ticks();
                embassy_time_driver::schedule_wake(now + 10, &nested);
            });
            embassy_time_driver::schedule_wake(1, &w);
            drop(w);
            advance(1);
            advance(10);
            assert_eq!(count.get(), 0);
            advance(11);
            assert_eq!(count.get(), 1);
        });
    }
    #[cfg(test)]
    #[test]
    fn overflow_and_preinit_callbacks_reenter_local_driver() {
        use std::{rc::Rc, vec::Vec};
        for initialized in [false, true] {
            // No MMIO for pre-init. For initialized overflow use real RAM clock.
            let words = std::vec![0u64; 0xc000 / 8].into_boxed_slice();
            let regs = unsafe { Registers::from_ptr(words.as_ptr().cast_mut().cast()) };
            let driver = Rc::new(TimeDriver {
                state: Mutex::new(RefCell::new(State {
                    clock: initialized.then_some(Clock(regs)),
                    queue: AlarmQueue::new(),
                })),
            });
            let nested_driver = driver.clone();
            let (nested, count) = crate::async_test::waker();
            let (w, _guard) = crate::async_test::reentrant(move || {
                let now = nested_driver.now();
                nested_driver.schedule_wake(now + 10, &nested);
            });
            let waiters: Vec<_> = (0..8).map(|_| crate::async_test::waker()).collect();
            for (w, _) in &waiters[..7] {
                driver.schedule_wake(100, w);
            }
            driver.schedule_wake(1, &w);
            drop(w);
            driver.schedule_wake(100, &waiters[7].0);
            assert_eq!(count.get(), 0);
            assert!(critical_section::with(|cs| driver
                .state
                .borrow(cs)
                .borrow()
                .queue
                .queue
                .iter()
                .flatten()
                .any(|alarm| alarm.at == 10)));
        }
    }
    #[cfg(test)]
    #[test]
    fn preinit_expiry_publishes_clock_before_reentrant_schedule() {
        use std::rc::Rc;
        let words = std::vec![core::cell::Cell::new(0u64); 0xc000 / 8].into_boxed_slice();
        let regs = unsafe { Registers::from_ptr(words.as_ptr().cast_mut().cast()) };
        let driver = Rc::new(TimeDriver {
            state: Mutex::new(RefCell::new(State {
                clock: None,
                queue: AlarmQueue::new(),
            })),
        });
        let nested_driver = driver.clone();
        let (nested, count) = crate::async_test::waker();
        let (w, _guard) = crate::async_test::reentrant(move || {
            nested_driver.schedule_wake(nested_driver.now() + 10, &nested);
        });
        driver.schedule_wake(0, &w);
        drop(w);
        let dispatch = critical_section::with(|cs| {
            let mut state = driver.state.borrow(cs).borrow_mut();
            state.clock = Some(Clock(regs));
            let State { clock, queue } = &mut *state;
            queue.service(clock.as_ref().unwrap())
        });
        dispatch.dispatch();
        assert_eq!(count.get(), 0);
        assert!(critical_section::with(|cs| driver
            .state
            .borrow(cs)
            .borrow()
            .queue
            .queue
            .iter()
            .flatten()
            .any(|alarm| alarm.at == 10)));
    }
    /// RT24 MachineTimer / N308 ECLIC IRQ7 trap hook. Timer deassertion is an
    /// absolute compare write; do not clear ECLIC IP for this level IRQ.
    pub fn on_interrupt() {
        let dispatch = critical_section::with(|cs| {
            let mut state = DRIVER.state.borrow(cs).borrow_mut();
            let State { clock, queue } = &mut *state;
            clock.as_ref().map(|clock| queue.service(clock))
        });
        if let Some(dispatch) = dispatch {
            dispatch.dispatch();
        }
    }
}
#[cfg(all(
    feature = "time-driver",
    any(feature = "k1-rcpu", feature = "k3-rcpu0", feature = "k3-rcpu1")
))]
pub use hardware::{TimerInitError, init, on_interrupt};

#[cfg(all(
    test,
    feature = "time-driver",
    any(feature = "k1-rcpu", feature = "k3-rcpu0", feature = "k3-rcpu1")
))]
pub(crate) use hardware::with_test_clock;

// Tests the real embassy_time::Timer future through the same deadline engine,
// not a hand-rolled Future. Only the MMIO clock is replaced by deterministic time.
#[cfg(all(
    test,
    not(any(feature = "k1-rcpu", feature = "k3-rcpu0", feature = "k3-rcpu1"))
))]
mod embassy_future_tests {
    use super::*;
    use core::{
        cell::RefCell,
        future::Future,
        pin::Pin,
        sync::atomic::{AtomicU64, AtomicUsize, Ordering},
        task::{Context, Poll},
    };
    use critical_section::Mutex;
    use embassy_time_driver::Driver;
    use std::{sync::Arc, task::Wake};
    static NOW: AtomicU64 = AtomicU64::new(0);
    static COMPARE: AtomicU64 = AtomicU64::new(u64::MAX);
    struct TestClock;
    impl AlarmClock for TestClock {
        fn now(&self) -> u64 {
            NOW.load(Ordering::SeqCst)
        }
        fn set_compare(&self, deadline: u64) {
            COMPARE.store(deadline, Ordering::SeqCst);
        }
    }
    struct TestDriver {
        queue: Mutex<RefCell<AlarmQueue>>,
    }
    embassy_time_driver::time_driver_impl!(static TEST_DRIVER: TestDriver = TestDriver {
        queue: Mutex::new(RefCell::new(AlarmQueue::new()))
    });
    impl Driver for TestDriver {
        fn now(&self) -> u64 {
            TestClock.now()
        }
        fn schedule_wake(&self, at: u64, waker: &Waker) {
            let incoming = waker.clone();
            critical_section::with(|cs| {
                self.queue
                    .borrow(cs)
                    .borrow_mut()
                    .schedule(&TestClock, at, incoming)
            })
            .dispatch();
        }
    }
    struct Count(AtomicUsize);
    impl Wake for Count {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
    #[test]
    fn real_embassy_timer_sleeps_until_irq_wakes_then_completes() {
        let c = Arc::new(Count(AtomicUsize::new(0)));
        let w = Waker::from(c.clone());
        let mut cx = Context::from_waker(&w);
        let mut future = embassy_time::Timer::at(embassy_time::Instant::from_ticks(50));
        assert_eq!(Pin::new(&mut future).poll(&mut cx), Poll::Pending);
        assert_eq!(COMPARE.load(Ordering::SeqCst), 50);
        NOW.store(49, Ordering::SeqCst);
        critical_section::with(|cs| {
            TEST_DRIVER
                .queue
                .borrow(cs)
                .borrow_mut()
                .service(&TestClock)
        })
        .dispatch();
        assert_eq!(c.0.load(Ordering::SeqCst), 0);
        NOW.store(50, Ordering::SeqCst);
        critical_section::with(|cs| {
            TEST_DRIVER
                .queue
                .borrow(cs)
                .borrow_mut()
                .service(&TestClock)
        })
        .dispatch();
        assert_eq!(c.0.load(Ordering::SeqCst), 1);
        assert_eq!(Pin::new(&mut future).poll(&mut cx), Poll::Ready(()));
        assert_eq!(COMPARE.load(Ordering::SeqCst), u64::MAX);
    }
}
