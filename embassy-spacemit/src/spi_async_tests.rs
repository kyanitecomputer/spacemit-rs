use super::*;
use crate::async_test::waker;
use std::{boxed::Box, collections::VecDeque, vec::Vec};
struct Model {
    status: u32,
    auto: bool,
    busy_after_rx: bool,
    rx: VecDeque<u8>,
    tx: Vec<u8>,
    enables: Vec<u32>,
    acks: Vec<u32>,
    receives: usize,
    on_enable: Option<u32>,
}
impl Io for Model {
    fn status(&mut self) -> u32 {
        self.status
    }
    fn transmit(&mut self, byte: u8) {
        self.tx.push(byte);
        self.status = TX_SPACE | BUSY | if self.auto { RX_DATA } else { 0 };
    }
    fn receive(&mut self) -> u8 {
        self.receives += 1;
        self.status = TX_SPACE | if self.busy_after_rx { BUSY } else { 0 };
        self.rx.pop_front().unwrap()
    }
}
impl AsyncIo for Model {
    fn interrupts(&mut self, bits: u32) {
        self.enables.push(bits);
        if bits != MASKED
            && let Some(status) = self.on_enable.take()
        {
            self.status = status;
        }
    }
    fn acknowledge(&mut self, bits: u32) {
        self.acks.push(bits);
        self.status &= !bits;
    }
}
fn shared(auto: bool, rx: &[u8]) -> Shared<Model> {
    Mutex::new(RefCell::new(Some(State {
        io: Model {
            status: TX_SPACE,
            auto,
            busy_after_rx: false,
            rx: rx.iter().copied().collect(),
            tx: Vec::new(),
            enables: Vec::new(),
            acks: Vec::new(),
            receives: 0,
            on_enable: None,
        },
        errors: 0,
        waker: None,
        dirty: false,
        poisoned: false,
    })))
}
fn inspect<R>(s: &Shared<Model>, f: impl FnOnce(&mut State<Model>) -> R) -> R {
    critical_section::with(|cs| f(s.borrow(cs).borrow_mut().as_mut().unwrap()))
}
fn irq(s: &Shared<Model>, status: u32) {
    let wake = inspect(s, |s| {
        s.io.status = status;
        s.interrupt()
    });
    if let Some(wake) = wake {
        wake.wake();
    }
}
fn complete(future: impl Future<Output = Result<(), Error>>) -> Result<(), Error> {
    let (w, _) = waker();
    let mut cx = Context::from_waker(&w);
    let mut future = Box::pin(future);
    for _ in 0..32 {
        if let Poll::Ready(result) = future.as_mut().poll(&mut cx) {
            return result;
        }
    }
    panic!("scripted engine did not complete");
}
#[test]
fn unequal_transfers_zero_pad_discard_and_drain_once_per_word() {
    let s = shared(true, &[7, 8, 9]);
    let mut read = [0; 3];
    assert_eq!(
        complete(transfer(&s, Buffers::Separate(&mut read, &[1]), None)),
        Ok(())
    );
    assert_eq!(read, [7, 8, 9]);
    inspect(&s, |s| {
        assert_eq!(s.io.tx, [1, 0, 0]);
        assert_eq!(s.io.receives, 3);
        assert!(!s.dirty && !s.poisoned);
    });
    let s = shared(true, &[7, 8, 9]);
    let mut read = [0; 1];
    assert_eq!(
        complete(transfer(&s, Buffers::Separate(&mut read, &[1, 2, 3]), None)),
        Ok(())
    );
    assert_eq!(read, [7]);
    inspect(&s, |s| {
        assert_eq!(s.io.tx, [1, 2, 3]);
        assert_eq!(s.io.receives, 3);
    });
}
#[test]
fn read_write_and_in_place_share_the_same_byte_engine() {
    let s = shared(true, &[4, 5]);
    let mut read = [0; 2];
    assert_eq!(
        complete(transfer(&s, Buffers::Read(&mut read), None)),
        Ok(())
    );
    inspect(&s, |s| assert_eq!(s.io.tx, [0, 0]));
    assert_eq!(read, [4, 5]);
    let s = shared(true, &[4, 5]);
    let mut read = [1, 2];
    assert_eq!(
        complete(transfer(&s, Buffers::InPlace(&mut read), None)),
        Ok(())
    );
    inspect(&s, |s| assert_eq!(s.io.tx, [1, 2]));
    assert_eq!(read, [4, 5]);
    let s = shared(true, &[4, 5]);
    assert_eq!(
        complete(transfer(&s, Buffers::Write(&[1, 2]), None)),
        Ok(())
    );
    inspect(&s, |s| {
        assert_eq!(s.io.tx, [1, 2]);
        assert_eq!(s.io.receives, 2);
    });
}
#[test]
fn short_tail_irq_is_one_shot_preserves_errors_and_replaces_waker() {
    let s = shared(false, &[7]);
    let mut read = [0];
    let (a, ac) = waker();
    let (b, bc) = waker();
    let mut future = Box::pin(transfer(&s, Buffers::Read(&mut read), None));
    assert_eq!(
        future.as_mut().poll(&mut Context::from_waker(&a)),
        Poll::Pending
    );
    assert_eq!(
        future.as_mut().poll(&mut Context::from_waker(&b)),
        Poll::Pending
    );
    inspect(&s, |s| {
        assert_eq!(
            *s.io.enables.last().unwrap(),
            UNDERRUN_MASK | COUNT_IRQ | RX_IRQ
        );
        assert_eq!(s.io.receives, 0);
    });
    irq(&s, TX_SPACE); // Spurious service merely wakes/rearms, never adds a byte.
    assert_eq!((ac.get(), bc.get()), (0, 1));
    assert_eq!(
        future.as_mut().poll(&mut Context::from_waker(&b)),
        Poll::Pending
    );
    irq(&s, RX_DATA | TX_SPACE | (1 << 20)); // W1C error must survive the ISR.
    inspect(&s, |s| {
        assert_eq!(s.io.receives, 0);
        assert_eq!(s.io.status & ERRORS, 0);
        assert_eq!(*s.io.enables.last().unwrap(), MASKED);
    });
    assert_eq!(
        future.as_mut().poll(&mut Context::from_waker(&b)),
        Poll::Ready(Err(Error::Overrun))
    );
    inspect(&s, |s| {
        assert!(s.poisoned);
        assert_eq!(s.io.tx, [0]);
        assert_eq!(s.io.receives, 0);
    });
    drop(future);
    assert_eq!(read, [0]);
    irq(&s, TX_SPACE);
    assert_eq!(bc.get(), 2); // Late IRQ has no waker to use.
}
#[test]
fn enable_recheck_handles_ready_condition_before_isr() {
    let s = shared(false, &[7]);
    inspect(&s, |s| {
        s.io.status = 0;
        s.io.on_enable = Some(RX_DATA);
    });
    let (w, _) = waker();
    let mut wait = Wait {
        shared: &s,
        bit: RX_DATA,
        deadline: None,
    };
    assert_eq!(
        Pin::new(&mut wait).poll(&mut Context::from_waker(&w)),
        Poll::Ready(Ok(()))
    );
    inspect(&s, |s| {
        assert!(s.waker.is_none());
        assert_eq!(s.io.receives, 0);
        assert_eq!(*s.io.enables.last().unwrap(), MASKED);
    });
}
#[test]
fn pending_and_between_byte_cancellation_preserve_partial_progress() {
    for auto in [false, true] {
        let s = shared(auto, &[7, 8]);
        let mut words = [1, 2];
        let (w, _) = waker();
        let mut future = Box::pin(transfer(&s, Buffers::InPlace(&mut words), None));
        assert_eq!(
            future.as_mut().poll(&mut Context::from_waker(&w)),
            Poll::Pending
        );
        drop(future);
        assert_eq!(words, if auto { [7, 2] } else { [1, 2] });
        inspect(&s, |s| {
            assert!(s.poisoned);
            assert!(s.waker.is_none());
            assert_eq!(s.io.tx, [1]);
            assert_eq!(*s.io.enables.last().unwrap(), MASKED);
        });
        assert_eq!(
            complete(transfer(&s, Buffers::Write(&[9]), None)),
            Err(Error::RecoveryRequired)
        );
    }
    let s = shared(false, &[]);
    drop(Box::pin(transfer(&s, Buffers::Write(&[1]), None)));
    inspect(&s, |s| {
        assert!(!s.poisoned);
        assert!(s.io.tx.is_empty());
    });
}
#[test]
fn stale_fifo_and_collision_are_not_success_or_silent_recovery() {
    let s = shared(false, &[]);
    inspect(&s, |s| s.io.status |= RX_DATA);
    assert_eq!(
        complete(transfer(&s, Buffers::Write(&[1]), None)),
        Err(Error::Busy)
    );
    inspect(&s, |s| assert!(s.io.tx.is_empty()));
    let s = shared(false, &[]);
    let (w, _) = waker();
    let mut future = Box::pin(transfer(&s, Buffers::Write(&[1]), None));
    assert!(
        future
            .as_mut()
            .poll(&mut Context::from_waker(&w))
            .is_pending()
    );
    irq(&s, (1 << 21) | RX_DATA);
    assert_eq!(
        future.as_mut().poll(&mut Context::from_waker(&w)),
        Poll::Ready(Err(Error::Collision))
    );
    inspect(&s, |s| assert!(s.poisoned));
}
#[cfg(feature = "time-driver")]
#[test]
fn real_deadline_wakes_pending_rx_and_busy_tail_and_prevents_extra_bytes() {
    crate::timer::with_test_clock(|advance| {
        for busy_tail in [false, true] {
            advance(0);
            let s = shared(busy_tail, &[7]);
            inspect(&s, |s| s.io.busy_after_rx = busy_tail);
            let deadline = Instant::now() + Duration::from_ticks(1); // Before 50us on either chip.
            let (w, count) = waker();
            let mut cx = Context::from_waker(&w);
            let mut future = Box::pin(run_with_deadline(
                &s,
                deadline,
                transfer(&s, Buffers::Write(&[1]), Some(deadline)),
            ));
            assert!(future.as_mut().poll(&mut cx).is_pending());
            if busy_tail {
                assert!(future.as_mut().poll(&mut cx).is_pending());
            }
            let before = count.get();
            advance(deadline.as_ticks() - 1);
            assert_eq!(count.get(), before);
            advance(deadline.as_ticks());
            assert_eq!(count.get(), before + 1);
            assert_eq!(
                future.as_mut().poll(&mut cx),
                Poll::Ready(Err(Error::Timeout))
            );
            inspect(&s, |s| {
                assert!(s.poisoned);
                assert_eq!(s.io.tx, [1]);
                assert_eq!(*s.io.enables.last().unwrap(), MASKED);
                assert!(s.waker.is_none());
            });
        }
    });
}
#[test]
fn expired_deadline_before_start_is_inert() {
    let s = shared(false, &[]);
    assert_eq!(
        complete(transfer(
            &s,
            Buffers::Write(&[1]),
            Some(Instant::from_ticks(0))
        )),
        Err(Error::Timeout)
    );
    inspect(&s, |s| {
        assert!(!s.poisoned);
        assert!(s.io.tx.is_empty());
    });
}
#[test]
fn public_bus_trait_and_irq_pair_use_native_fifo_and_local_lifetime() {
    use embedded_hal_async::spi::SpiBus;
    let mut words = [0u32; 0x100 / 4];
    words[0] = 1 | (7 << 5) | (1 << 10) | (1 << 11);
    words[1] = 0x8000_03ff;
    words[2] = MASKED;
    words[5] = TX_SPACE;
    let regs = unsafe { Registers::from_ptr(words.as_mut_ptr().cast()) };
    let mut state = IrqState::new();
    let before = words;
    assert_eq!(
        unsafe {
            Spi::inherited(regs, 1)
                .unwrap()
                .into_async(&mut state, Duration::from_ticks(0))
        }
        .err(),
        Some(Error::InvalidTimeout)
    );
    assert_eq!(words, before);
    let (mut bus, irq) = unsafe {
        Spi::inherited(regs, 1)
            .unwrap()
            .into_async(&mut state, Duration::from_secs(1))
            .unwrap()
    };
    assert_eq!(words[1], 0x8000_0000);
    assert_eq!(words[0], 1 | (7 << 5) | (1 << 10) | (1 << 11));
    let (w, _) = waker();
    let mut read = [0];
    let mut cx = Context::from_waker(&w);
    let mut future = Box::pin(bus.transfer(&mut read, &[9]));
    assert!(future.as_mut().poll(&mut cx).is_pending());
    assert_eq!(words[4], 9);
    words[4] = 7;
    words[5] = TX_SPACE | RX_DATA;
    irq.on_interrupt();
    assert_eq!(words[2], MASKED);
    assert!(future.as_mut().poll(&mut cx).is_pending());
    words[5] = TX_SPACE; // Script native FIFO read's side effect; RAM alone is not hardware.
    assert_eq!(future.as_mut().poll(&mut cx), Poll::Ready(Ok(())));
    drop(future);
    assert_eq!(read, [7]);
    assert!(!bus.recovery_required());
    drop(bus);
    let before = words;
    irq.on_interrupt();
    assert_eq!(words, before);
}

#[test]
fn reentrant_waker_drop_on_replace_ready_error_and_cancel() {
    use std::rc::Rc;
    for outcome in 0..4 {
        let s = Rc::new(shared(false, &[]));
        inspect(&s, |s| {
            s.io.status = 0;
        });
        let transaction = Transfer::begin(&s, None).unwrap();
        let nested = s.clone();
        let (w, _guard) = crate::async_test::reentrant(move || {
            let wake = inspect(&nested, State::interrupt);
            if let Some(wake) = wake {
                wake.wake();
            }
        });
        let mut wait = Wait {
            shared: &s,
            bit: RX_DATA,
            deadline: None,
        };
        assert!(
            Pin::new(&mut wait)
                .poll(&mut Context::from_waker(&w))
                .is_pending()
        );
        drop(w);
        if outcome != 3 {
            let status = match outcome {
                1 => RX_DATA,
                2 => 1 << 20,
                _ => 0,
            };
            inspect(&s, |s| {
                s.io.status = status;
            });
            let result = Pin::new(&mut wait).poll(&mut Context::from_waker(Waker::noop()));
            assert_eq!(result.is_ready(), outcome != 0);
        }
        drop(transaction);
        inspect(&s, |s| assert!(s.waker.is_none()));
        irq(&s, 0);
    }
}
#[test]
fn reentrant_teardown_clears_hardware_before_late_irq() {
    use std::rc::Rc;
    let words = Box::leak(Box::new([0u32; 0x100 / 4]));
    words[0] = 1 | (7 << 5);
    let regs = unsafe { Registers::from_ptr(words.as_mut_ptr().cast()) };
    let storage = Box::leak(Box::new(IrqState::new()));
    let (bus, irq) = unsafe {
        Spi::inherited(regs, 8)
            .unwrap()
            .into_async(storage, Duration::from_secs(1))
    }
    .unwrap();
    let irq = Rc::new(irq);
    let nested = irq.clone();
    let (w, _guard) = crate::async_test::reentrant(move || nested.on_interrupt());
    critical_section::with(|cs| {
        bus.state
            .inner
            .borrow(cs)
            .borrow_mut()
            .as_mut()
            .unwrap()
            .waker = Some(w)
    });
    drop(bus);
    irq.on_interrupt();
}
