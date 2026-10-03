//! Mailboxes carry kicks, not application messages. Shared-memory cache
//! maintenance is the transport's responsibility; a CPU fence is not a clean.

/// A hardware channel in the four-channel ESOS auxiliary mailbox view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Channel(u8);
impl Channel {
    pub const fn new(index: u8) -> Option<Self> {
        if index < 4 { Some(Self(index)) } else { None }
    }
    pub const fn index(self) -> usize {
        self.0 as usize
    }
    #[cfg(any(test, feature = "k1-rcpu", feature = "k3-rcpu0", feature = "k3-rcpu1"))]
    pub(crate) const fn bit(self) -> u32 {
        1 << self.0
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SendError {
    Busy,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IrqReport {
    pub received: u8,
    /// K1 ACK bits only. K3 FIFO space is not peer processing completion.
    pub acknowledged: u8,
    /// K3 RX interrupts masked after exhausting the drain budget. Service and
    /// explicitly rearm in thread context to avoid an interrupt storm.
    pub deferred: u8,
    pub tokens_drained: u8,
}

#[cfg(any(test, feature = "k1-rcpu"))]
pub(crate) trait BitMailbox {
    fn status(&self) -> u32;
    fn clear(&self, mask: u32);
    fn ring(&self, mask: u32);
}
#[cfg(any(test, feature = "k1-rcpu"))]
pub(crate) struct BitState {
    in_flight: u8,
}
#[cfg(any(test, feature = "k1-rcpu"))]
impl BitState {
    pub const fn new() -> Self {
        Self { in_flight: 0 }
    }
    pub fn send(&mut self, hw: &impl BitMailbox, ch: Channel) -> Result<(), SendError> {
        if u32::from(self.in_flight) & ch.bit() != 0 {
            return Err(SendError::Busy);
        }
        // Discard a stale completion from before this owned transaction.
        hw.clear(ch.bit() << 4);
        self.in_flight |= ch.bit() as u8;
        hw.ring(ch.bit());
        Ok(())
    }
    pub fn service(&mut self, hw: &impl BitMailbox, mut receive: impl FnMut(Channel)) -> IrqReport {
        let status = hw.status() & 0xff;
        let mut report = IrqReport::default();
        // ESOS processes TX acknowledgement before RX callbacks.
        for i in 0..4 {
            let bit = 1 << i;
            if status & (bit << 4) != 0 {
                hw.clear(bit << 4);
                if self.in_flight & bit as u8 != 0 {
                    report.acknowledged |= bit as u8;
                }
                self.in_flight &= !(bit as u8);
            }
        }
        for i in 0..4 {
            let ch = Channel(i);
            if status & ch.bit() != 0 {
                receive(ch);
                hw.clear(ch.bit());
                hw.ring(ch.bit() << 4);
                report.received |= ch.bit() as u8;
            }
        }
        report
    }
}

#[cfg(any(test, feature = "k3-rcpu0", feature = "k3-rcpu1"))]
pub(crate) trait FifoMailbox {
    fn status(&self) -> u32;
    fn count(&self, ch: Channel) -> u32;
    fn pop(&self, ch: Channel);
    fn clear(&self, mask: u32);
    fn disable(&self, mask: u32);
}
/// One global budget, even when all four FIFOs are continuously replenished.
pub const IRQ_DRAIN_BUDGET: u8 = 32;
#[cfg(any(test, feature = "k3-rcpu0", feature = "k3-rcpu1"))]
pub(crate) fn drain_fifo(hw: &impl FifoMailbox, mut receive: impl FnMut(Channel)) -> IrqReport {
    let status = hw.status() & 0xff;
    let mut report = IrqReport::default();
    for i in 0..4 {
        let ch = Channel(i);
        let rx = 1 << (i * 2);
        let space = rx << 1;
        if status & space != 0 {
            hw.disable(space);
            hw.clear(space);
            // Deliberately not reported as ACK: this proves only FIFO space.
        }
        if status & rx == 0 {
            continue;
        }
        while hw.count(ch) != 0 && report.tokens_drained < IRQ_DRAIN_BUDGET {
            hw.pop(ch); // Pop/read-to-clear, never read a FIFO for debugging.
            report.tokens_drained += 1;
        }
        receive(ch); // Coalesced kick: inspect the shared queue.
        report.received |= ch.bit() as u8;
        if hw.count(ch) == 0 {
            hw.clear(rx); // W1C mask write, no generic RMW.
        } else {
            hw.disable(rx);
            report.deferred |= ch.bit() as u8;
        }
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::{Cell, RefCell};
    use std::vec::Vec;
    struct Bits {
        pending: Cell<u32>,
        log: RefCell<Vec<(&'static str, u32)>>,
    }
    impl BitMailbox for Bits {
        fn status(&self) -> u32 {
            self.pending.get()
        }
        fn clear(&self, m: u32) {
            self.log.borrow_mut().push(("clear", m));
        }
        fn ring(&self, m: u32) {
            self.log.borrow_mut().push(("ring", m));
        }
    }
    #[test]
    fn k1_acknowledgement_serializes_send_and_preserves_rx_order() {
        let h = Bits {
            pending: Cell::new(0),
            log: RefCell::new(Vec::new()),
        };
        let mut s = BitState::new();
        let ch = Channel::new(2).unwrap();
        assert_eq!(s.send(&h, ch), Ok(()));
        assert_eq!(s.send(&h, ch), Err(SendError::Busy));
        h.pending.set(0x44);
        let r = s.service(&h, |c| h.log.borrow_mut().push(("receive", c.bit())));
        assert_eq!(r.acknowledged, 4);
        assert_eq!(r.received, 4);
        assert_eq!(
            *h.log.borrow(),
            [
                ("clear", 64),
                ("ring", 4),
                ("clear", 64),
                ("receive", 4),
                ("clear", 4),
                ("ring", 64)
            ]
        );
        assert_eq!(s.send(&h, ch), Ok(()));
    }
    struct Fifo {
        remaining: Cell<u32>,
        replenished: bool,
        popped: Cell<u32>,
        cleared: Cell<u32>,
        disabled: Cell<u32>,
    }
    impl FifoMailbox for Fifo {
        fn status(&self) -> u32 {
            3
        }
        fn count(&self, _: Channel) -> u32 {
            self.remaining.get()
        }
        fn pop(&self, _: Channel) {
            assert!(self.remaining.get() != 0);
            self.popped.set(self.popped.get() + 1);
            if !self.replenished {
                self.remaining.set(self.remaining.get() - 1);
            }
        }
        fn clear(&self, m: u32) {
            self.cleared.set(self.cleared.get() | m);
        }
        fn disable(&self, m: u32) {
            self.disabled.set(self.disabled.get() | m);
        }
    }
    fn fifo(n: u32, replenished: bool) -> Fifo {
        Fifo {
            remaining: Cell::new(n),
            replenished,
            popped: Cell::new(0),
            cleared: Cell::new(0),
            disabled: Cell::new(0),
        }
    }
    #[test]
    fn k3_coalesces_tokens_and_never_reads_empty_fifo() {
        let h = fifo(3, false);
        let mut calls = 0;
        let r = drain_fifo(&h, |_| calls += 1);
        assert_eq!(calls, 1);
        assert_eq!(r.tokens_drained, 3);
        assert_eq!(r.acknowledged, 0);
        assert_eq!(r.deferred, 0);
        assert_eq!(h.cleared.get(), 3);
        let h = fifo(0, false);
        let r = drain_fifo(&h, |_| {});
        assert_eq!(r.tokens_drained, 0);
    }
    #[test]
    fn replenished_fifo_is_bounded_and_masked_not_falsely_cleared() {
        let h = fifo(1, true);
        let r = drain_fifo(&h, |_| {});
        assert_eq!(r.tokens_drained, IRQ_DRAIN_BUDGET);
        assert_eq!(h.popped.get(), 32);
        assert_eq!(r.deferred, 1);
        assert_eq!(h.disabled.get(), 3);
        assert_eq!(h.cleared.get(), 2); // RX still pending, not falsely completed.
    }
    #[test]
    fn rejects_out_of_range_channels() {
        assert!(Channel::new(3).is_some());
        assert!(Channel::new(4).is_none());
        assert!(Channel::new(u8::MAX).is_none());
    }
}
