use crate::{
    MailboxToken,
    notification::{Channel, IrqReport, SendError},
};
use spacemit_pac as pac;

#[cfg(feature = "k1-rcpu")]
pub struct Mailbox {
    regs: pac::k1_mailbox::Mailbox,
    state: crate::notification::BitState,
    _token: MailboxToken,
}
#[cfg(feature = "k1-rcpu")]
impl crate::notification::BitMailbox for pac::k1_mailbox::Mailbox {
    fn status(&self) -> u32 {
        self.ipc_iir().write_value(0);
        self.ipc_iir().read()
    }
    fn clear(&self, mask: u32) {
        self.ipc_icr().write_value(mask);
    }
    fn ring(&self, mask: u32) {
        self.ipc_isrw().write_value(mask);
    }
}
#[cfg(feature = "k1-rcpu")]
impl Mailbox {
    /// Bit/ACK backend; doesn't clear pending notifications on initialization.
    pub fn new(token: MailboxToken) -> Self {
        Self {
            regs: unsafe { pac::k1_mailbox::Mailbox::from_ptr(token.base as *mut ()) },
            state: crate::notification::BitState::new(),
            _token: token,
        }
    }
    /// Transport must publish/clean shared data before calling this method.
    /// Returns Busy until the previous doorbell's real ACK is serviced.
    pub fn try_notify(&mut self, channel: Channel) -> Result<(), SendError> {
        mmio_fence();
        self.state.send(&self.regs, channel)
    }
    /// Call under the runtime's exclusive mailbox ownership (e.g. CS Mutex).
    /// Callback is IRQ-safe and bounded; acknowledge only after it runs.
    pub fn on_interrupt(&mut self, receive: impl FnMut(Channel)) -> IrqReport {
        self.state.service(&self.regs, receive)
    }
}

#[cfg(not(feature = "k1-rcpu"))]
pub struct Mailbox {
    regs: pac::k3_mailbox::Mailbox,
    local_user: usize,
    _token: MailboxToken,
}
#[cfg(not(feature = "k1-rcpu"))]
impl crate::notification::FifoMailbox for Mailbox {
    fn status(&self) -> u32 {
        let irq = self.regs.irq(self.local_user);
        irq.status().read() & irq.enable_status().read()
    }
    fn count(&self, ch: Channel) -> u32 {
        u32::from(self.regs.msg_status(ch.index()).read().num_msg())
    }
    fn pop(&self, ch: Channel) {
        let _token = self.regs.message(ch.index()).read();
    }
    fn clear(&self, mask: u32) {
        self.regs
            .irq(self.local_user)
            .status_clr()
            .write_value(mask);
    }
    fn disable(&self, mask: u32) {
        self.regs
            .irq(self.local_user)
            .enable_clr()
            .write_value(mask);
    }
}
#[cfg(not(feature = "k1-rcpu"))]
impl Mailbox {
    /// `rcpu_communicate` must match the vendor board DT: true => local user 0,
    /// peer user 1; false => local user 1, peer user 0. No threshold writes:
    /// ESOS's threshold struct ABI conflicts with the documented offset.
    pub fn new(token: MailboxToken, rcpu_communicate: bool) -> Self {
        Self {
            regs: unsafe { pac::k3_mailbox::Mailbox::from_ptr(token.base as *mut ()) },
            local_user: if rcpu_communicate { 0 } else { 1 },
            _token: token,
        }
    }
    /// Enable channel RX only, preserving inherited thresholds. Board must
    /// confirm the inherited new-message threshold permits a single token.
    pub fn enable_receive(&mut self, ch: Channel) {
        self.regs
            .irq(self.local_user)
            .enable_set()
            .write_value(1 << (ch.index() * 2));
    }
    /// Nonblocking vendor 'c' notification. FIFO fullness is not a peer ACK.
    /// Shared-memory transport performs cache clean/publication first.
    pub fn try_notify(&mut self, ch: Channel) -> Result<(), SendError> {
        if self.regs.fifo_status(ch.index()).read().is_full() {
            return Err(SendError::Busy);
        }
        mmio_fence();
        self.regs
            .irq(1 - self.local_user)
            .enable_set()
            .write_value(1 << (ch.index() * 2));
        self.regs.message(ch.index()).write_value(u32::from(b'c'));
        Ok(())
    }
    pub fn on_interrupt(&mut self, receive: impl FnMut(Channel)) -> IrqReport {
        crate::notification::drain_fifo(self, receive)
    }
    /// Thread-context retry after bounded IRQ drain. Processes selected channels
    /// even while their RX IRQs are masked. Each channel uses a finite budget.
    /// Call again when `false`; only `true` re-enables the RX source.
    pub fn service_deferred(&mut self, ch: Channel, mut receive: impl FnMut(Channel)) -> bool {
        use crate::notification::FifoMailbox;
        for _ in 0..crate::notification::IRQ_DRAIN_BUDGET {
            if self.count(ch) == 0 {
                break;
            }
            self.pop(ch);
        }
        receive(ch);
        if self.count(ch) != 0 {
            return false;
        }
        self.clear(1 << (ch.index() * 2));
        self.enable_receive(ch);
        true
    }
}

pub(crate) fn mmio_fence() {
    #[cfg(any(target_arch = "riscv32", target_arch = "riscv64"))]
    unsafe {
        core::arch::asm!("fence iorw, iorw", options(nostack))
    };
    #[cfg(not(any(target_arch = "riscv32", target_arch = "riscv64")))]
    core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
}
