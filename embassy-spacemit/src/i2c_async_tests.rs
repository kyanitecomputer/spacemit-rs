use super::*;
use crate::async_test::waker;
use std::{boxed::Box, collections::VecDeque, vec::Vec};
#[derive(Default)]
struct Model {
    status: u32,
    control: u32,
    replies: VecDeque<u32>,
    rx: VecDeque<u8>,
    tx: Vec<u8>,
    commands: Vec<u32>,
    acks: Vec<u32>,
    receives: usize,
    on_arm: Option<u32>,
}
impl Io for Model {
    fn status(&mut self) -> u32 {
        self.status
    }
    fn acknowledge(&mut self, bits: u32) {
        self.acks.push(bits);
        self.status &= !bits;
    }
    fn command(&mut self, bits: u32) {
        self.control = bits;
        self.commands.push(bits);
        if bits & BYTE != 0 {
            self.status = self.replies.pop_front().unwrap_or(0);
            if self.status & EVENTS != 0 {
                self.control &= !BYTE;
            }
        } else if bits & IRQ_BITS != 0
            && let Some(status) = self.on_arm.take()
        {
            self.status = status;
        }
    }
    fn transmit(&mut self, byte: u8) {
        self.tx.push(byte);
    }
    fn receive(&mut self) -> u8 {
        self.receives += 1;
        self.rx.pop_front().unwrap()
    }
}
impl AsyncIo for Model {
    fn control(&mut self) -> u32 {
        self.control
    }
}
fn shared(replies: &[u32], rx: &[u8]) -> Shared<Model> {
    Mutex::new(RefCell::new(Some(State {
        io: Model {
            replies: replies.iter().copied().collect(),
            rx: rx.iter().copied().collect(),
            ..Model::default()
        },
        control: inherited_control(3 << 13).unwrap(),
        hold: 0,
        armed: 0,
        pending: 0,
        waker: None,
        dirty: false,
        poisoned: false,
    })))
}
fn inspect<R>(shared: &Shared<Model>, f: impl FnOnce(&mut State<Model>) -> R) -> R {
    critical_section::with(|cs| f(shared.borrow(cs).borrow_mut().as_mut().unwrap()))
}
fn irq(shared: &Shared<Model>, status: u32) {
    let wake = inspect(shared, |s| {
        s.io.status = status;
        s.io.control &= !BYTE;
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
fn merged_groups_repeated_start_final_nak_and_coalesced_stop() {
    let s = shared(
        &[
            TX_EMPTY,
            TX_EMPTY,
            TX_EMPTY,
            TX_EMPTY,
            RX_FULL,
            RX_FULL | STOPPED | ACK_NAK,
        ],
        &[3, 4],
    );
    let (mut a, mut b) = ([0], [0]);
    assert_eq!(
        complete(transfer(
            &s,
            0x48,
            &mut [
                Operation::Write(&[1]),
                Operation::Write(&[2]),
                Operation::Read(&mut a),
                Operation::Read(&mut b)
            ],
            None
        )),
        Ok(())
    );
    assert_eq!((a, b), ([3], [4]));
    inspect(&s, |s| {
        assert_eq!(s.io.tx, [0x90, 1, 2, 0x91]);
        let commands: Vec<_> =
            s.io.commands
                .iter()
                .filter(|v| *v & BYTE != 0)
                .map(|v| v & 0xf)
                .collect();
        assert_eq!(
            commands,
            [
                START | BYTE,
                BYTE,
                BYTE,
                START | BYTE,
                BYTE,
                BYTE | NAK | STOP
            ]
        );
        assert_eq!(s.io.receives, 2);
        assert!(s.io.acks.iter().all(|v| v & !EVENTS == 0));
        assert_eq!(s.io.control & IRQ_BITS, 0);
        assert!(!s.dirty && !s.poisoned);
    });
}
#[test]
fn read_group_nak_before_repeated_start_to_write() {
    let s = shared(
        &[
            TX_EMPTY,
            RX_FULL | ACK_NAK | TX_EMPTY,
            TX_EMPTY,
            TX_EMPTY | STOPPED,
        ],
        &[7],
    );
    let mut read = [0];
    assert_eq!(
        complete(transfer(
            &s,
            1,
            &mut [Operation::Read(&mut read), Operation::Write(&[8])],
            None
        )),
        Ok(())
    );
    inspect(&s, |s| {
        let commands: Vec<_> =
            s.io.commands
                .iter()
                .filter(|v| *v & BYTE != 0)
                .map(|v| v & 0xf)
                .collect();
        assert_eq!(
            commands,
            [START | BYTE, BYTE | NAK, START | BYTE, BYTE | STOP]
        );
        assert_eq!(s.io.tx, [3, 2, 8]);
    });
    assert_eq!(read, [7]);
}
#[test]
fn irq_latches_ack_status_replaces_wakers_and_never_reads_data() {
    let s = shared(&[], &[]);
    let mut ops = [Operation::Write(&[9])];
    let (a, ac) = waker();
    let (b, bc) = waker();
    let mut future = Box::pin(transfer(&s, 1, &mut ops, None));
    assert_eq!(
        future.as_mut().poll(&mut Context::from_waker(&a)),
        Poll::Pending
    );
    irq(&s, 0); // Not our event: no data access, command or spurious wake.
    assert_eq!(ac.get(), 0);
    assert_eq!(
        future.as_mut().poll(&mut Context::from_waker(&b)),
        Poll::Pending
    );
    irq(&s, TX_EMPTY | ACK_NAK | BUS_ERROR);
    inspect(&s, |s| {
        s.io.status = 0;
        assert_eq!(s.io.receives, 0);
        assert_eq!(s.io.control & IRQ_BITS, 0);
    });
    assert_eq!((ac.get(), bc.get()), (0, 1));
    assert_eq!(
        future.as_mut().poll(&mut Context::from_waker(&b)),
        Poll::Ready(Err(Error::NoAcknowledge))
    );
    inspect(&s, |s| {
        assert!(s.poisoned);
        assert_eq!(s.io.tx, [2]);
    });
    irq(&s, TX_EMPTY); // Late IRQ is inert after disarm.
    assert_eq!(bc.get(), 1);
}
#[test]
fn arm_recheck_catches_an_event_without_relying_on_irq_delivery() {
    let s = shared(&[], &[]);
    inspect(&s, |s| {
        s.io.on_arm = Some(TX_EMPTY);
    });
    let (w, count) = waker();
    let mut wait = Wait {
        shared: &s,
        ready: TX_EMPTY,
        transmitting: true,
        deadline: None,
    };
    assert_eq!(
        Pin::new(&mut wait).poll(&mut Context::from_waker(&w)),
        Poll::Pending
    );
    assert_eq!(count.get(), 1);
    assert_eq!(
        Pin::new(&mut wait).poll(&mut Context::from_waker(&w)),
        Poll::Ready(Ok(()))
    );
}
#[test]
fn cancellation_at_address_payload_and_completed_stop_requires_recovery() {
    for replies in [
        &[][..],
        &[TX_EMPTY][..],
        &[TX_EMPTY, TX_EMPTY | STOPPED][..],
    ] {
        let s = shared(replies, &[]);
        let mut ops = [Operation::Write(&[9])];
        let (w, _) = waker();
        let mut future = Box::pin(transfer(&s, 1, &mut ops, None));
        assert_eq!(
            future.as_mut().poll(&mut Context::from_waker(&w)),
            Poll::Pending
        );
        drop(future);
        inspect(&s, |s| {
            assert!(s.poisoned);
            assert!(s.waker.is_none());
            assert_eq!(s.io.commands.last().unwrap() & (IRQ_BITS | 0x1fff), 0);
        });
        assert_eq!(
            complete(transfer(&s, 1, &mut ops, None)),
            Err(Error::RecoveryRequired)
        );
    }
    let s = shared(&[], &[]);
    let mut ops = [Operation::Write(&[1])];
    drop(Box::pin(transfer(&s, 1, &mut ops, None))); // Never-polled future is inert.
    inspect(&s, |s| {
        assert!(!s.poisoned);
        assert!(s.io.commands.is_empty());
    });
}
#[test]
fn error_during_masked_inter_byte_yield_prevents_the_next_command() {
    let s = shared(&[TX_EMPTY, TX_EMPTY], &[]);
    let mut ops = [Operation::Write(&[1, 2])];
    let (w, _) = waker();
    let mut future = Box::pin(transfer(&s, 1, &mut ops, None));
    assert!(
        future
            .as_mut()
            .poll(&mut Context::from_waker(&w))
            .is_pending()
    );
    inspect(&s, |s| {
        assert_eq!(s.armed, 0);
        s.io.status = ARBITRATION;
    });
    assert_eq!(
        future.as_mut().poll(&mut Context::from_waker(&w)),
        Poll::Ready(Err(Error::Arbitration))
    );
    inspect(&s, |s| {
        assert_eq!(s.io.tx, [2, 1]);
        assert!(s.poisoned);
    });
}
#[test]
fn errors_poison_without_abort_stop_reset_or_replay() {
    for (status, error) in [
        (ARBITRATION, Error::Arbitration),
        (BUS_ERROR, Error::Bus),
        (OVERRUN, Error::Overrun),
        (TX_EMPTY | STOPPED, Error::Bus),
    ] {
        let s = shared(&[status], &[]);
        assert_eq!(
            complete(transfer(&s, 1, &mut [Operation::Write(&[1])], None)),
            Err(error)
        );
        inspect(&s, |s| {
            assert!(s.poisoned);
            assert!(s.io.commands.iter().all(|v| v & (STOP | (7 << 10)) == 0));
        });
    }
}
#[test]
fn expired_deadline_never_issues_a_new_byte() {
    let s = shared(&[], &[]);
    assert_eq!(
        complete(transfer(
            &s,
            1,
            &mut [Operation::Write(&[1])],
            Some(Instant::from_ticks(0))
        )),
        Err(Error::Timeout)
    );
    inspect(&s, |s| {
        assert!(!s.poisoned);
        assert!(s.io.commands.is_empty());
    });
}
#[cfg(feature = "time-driver")]
#[test]
fn observed_stop_still_waits_for_bus_release_without_an_irq_storm() {
    crate::timer::with_test_clock(|advance| {
        for release in [true, false] {
            advance(0);
            let s = shared(&[TX_EMPTY, TX_EMPTY | STOPPED | BUSY], &[]);
            let mut ops = [Operation::Write(&[1])];
            let deadline = Instant::now() + Duration::from_millis(1);
            let (w, _) = waker();
            let mut cx = Context::from_waker(&w);
            let mut future = Box::pin(run_with_deadline(
                &s,
                deadline,
                transfer(&s, 1, &mut ops, Some(deadline)),
            ));
            assert!(future.as_mut().poll(&mut cx).is_pending()); // Cooperative yield.
            assert!(future.as_mut().poll(&mut cx).is_pending()); // Bus release timer.
            inspect(&s, |s| {
                assert_eq!(s.armed, 0);
                assert!(s.dirty);
                if release {
                    s.io.status = 0;
                }
            });
            advance(if release {
                Duration::from_micros(50).as_ticks()
            } else {
                deadline.as_ticks()
            });
            assert_eq!(
                future.as_mut().poll(&mut cx),
                Poll::Ready(if release { Ok(()) } else { Err(Error::Timeout) })
            );
            inspect(&s, |s| {
                assert_eq!(s.poisoned, !release);
                assert_eq!(s.io.tx, [2, 1]);
                assert_eq!(s.armed, 0);
            });
        }
    });
}
#[cfg(feature = "time-driver")]
#[test]
fn real_embassy_deadline_wakes_and_cancels_active_transaction() {
    crate::timer::with_test_clock(|advance| {
        let s = shared(&[], &[]);
        let mut ops = [Operation::Write(&[1])];
        let deadline = Instant::now() + Duration::from_ticks(10);
        let (w, count) = waker();
        let mut cx = Context::from_waker(&w);
        let mut future = Box::pin(run_with_deadline(
            &s,
            deadline,
            transfer(&s, 1, &mut ops, Some(deadline)),
        ));
        assert!(future.as_mut().poll(&mut cx).is_pending());
        advance(9);
        assert_eq!(count.get(), 0);
        advance(10);
        assert_eq!(count.get(), 1);
        assert_eq!(
            future.as_mut().poll(&mut cx),
            Poll::Ready(Err(Error::Timeout))
        );
        inspect(&s, |s| {
            assert!(s.poisoned);
            assert_eq!(s.io.tx, [2]);
            assert_eq!(s.armed, 0);
            assert!(s.waker.is_none());
        });
    });
}
#[test]
fn adoption_rejects_busy_irqs_zero_deadline_and_preserves_policy() {
    let mut words = [0u32; 0x100 / 4];
    words[0] = (3 << 13) | (1 << 8) | (1 << 16) | (1 << 21);
    words[0] |= 1 << 17;
    let regs = unsafe { Registers::from_ptr(words.as_mut_ptr().cast()) };
    let mut state = IrqState::new();
    let adopt = |state: &mut IrqState, timeout| unsafe {
        I2c::inherited(regs, 1)
            .unwrap()
            .into_async(state, timeout)
            .map(drop)
    };
    assert_eq!(
        adopt(&mut state, Duration::from_ticks(0)),
        Err(Error::InvalidTimeout)
    );
    words[0] |= TX_EMPTY;
    assert_eq!(
        adopt(&mut state, Duration::from_ticks(1)),
        Err(Error::UnsupportedMode)
    );
    words[0] &= !TX_EMPTY;
    words[1] = BUSY;
    assert_eq!(adopt(&mut state, Duration::from_ticks(1)), Err(Error::Busy));
    words[1] = 0;
    assert_eq!(adopt(&mut state, Duration::from_ticks(1)), Ok(()));
    assert_eq!(
        words[0] & (1 << 8 | 1 << 16 | 1 << 21),
        1 << 8 | 1 << 16 | 1 << 21
    );
    assert_ne!(words[0] & (1 << 17), 0);
    use embedded_hal_async::i2c::I2c as _;
    let (mut bus, _irq) = unsafe {
        I2c::inherited(regs, 1)
            .unwrap()
            .into_async(&mut state, Duration::from_secs(1))
            .unwrap()
    };
    let (w, _) = waker();
    let mut read = [55];
    let before = words;
    let mut future = Box::pin(bus.write_read(128, &[1], &mut read));
    assert_eq!(
        future.as_mut().poll(&mut Context::from_waker(&w)),
        Poll::Ready(Err(Error::InvalidAddress))
    );
    drop(future);
    assert_eq!(read, [55]);
    assert_eq!(words, before);
    assert!(!bus.recovery_required());
}

#[test]
fn reentrant_waker_drop_on_replace_ready_error_and_cancel() {
    use std::rc::Rc;
    for outcome in 0..4 {
        let s = Rc::new(shared(&[], &[]));
        inspect(&s, |s| {
            s.io.status = 0;
        });
        let transaction = Transaction::begin(&s, None).unwrap();
        let nested = s.clone();
        let (w, _guard) = crate::async_test::reentrant(move || {
            let wake = inspect(&nested, State::interrupt);
            if let Some(wake) = wake {
                wake.wake();
            }
        });
        let mut wait = Wait {
            shared: &s,
            ready: TX_EMPTY,
            transmitting: true,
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
                1 => TX_EMPTY,
                2 => BUS_ERROR,
                _ => 0,
            };
            inspect(&s, |s| {
                s.pending = status;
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
    words[0] = 3 << 13;
    let regs = unsafe { Registers::from_ptr(words.as_mut_ptr().cast()) };
    let storage = Box::leak(Box::new(IrqState::new()));
    let (bus, irq) = unsafe {
        I2c::inherited(regs, 8)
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

#[test]
fn bypass_and_general_call_policy_preserved_in_async_commands_and_cleanup() {
    let s = shared(&[TX_EMPTY, TX_EMPTY | STOPPED], &[]);
    inspect(&s, |s| {
        s.control = inherited_control((3 << 13) | (1 << 17) | (1 << 21)).unwrap()
    });
    assert_eq!(
        complete(transfer(&s, 0, &mut [Operation::Write(&[7])], None)),
        Ok(())
    );
    inspect(&s, |s| {
        assert!(
            s.io.commands
                .iter()
                .all(|v| v & ((1 << 17) | (1 << 21)) == (1 << 17) | (1 << 21))
        )
    });
    let s = shared(&[], &[]);
    inspect(&s, |s| s.io.status = BUSY);
    assert_eq!(complete(transfer(&s, 0, &mut [], None)), Ok(()));
    assert_eq!(
        complete(transfer(&s, 0, &mut [Operation::Write(&[7])], None)),
        Err(Error::UnsupportedMode)
    );
    inspect(&s, |s| {
        assert!(!s.poisoned);
        assert!(s.io.commands.is_empty() && s.io.tx.is_empty() && s.io.acks.is_empty());
    });
}
