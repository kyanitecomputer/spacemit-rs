//! Single-hart thread executor for N308/RT24. Does not own startup or traps.
//! Runtime supplies a critical section that masks local interrupts and restores
//! their previous state. Never call `run` with interrupts globally disabled.
use core::{
    marker::PhantomData,
    sync::atomic::{AtomicBool, Ordering},
};
use embassy_executor::{Spawner, raw};

static WORK: AtomicBool = AtomicBool::new(false);
static TAKEN: AtomicBool = AtomicBool::new(false);

#[unsafe(export_name = "__pender")]
fn pender(_context: *mut ()) {
    WORK.store(true, Ordering::Release);
}

/// At most one thread executor per independent firmware image, not SMP.
pub struct Executor {
    inner: raw::Executor,
    _not_send: PhantomData<*mut ()>,
}
impl Executor {
    pub fn take() -> Option<Self> {
        TAKEN
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()?;
        Some(Self {
            inner: raw::Executor::new(core::ptr::null_mut()),
            _not_send: PhantomData,
        })
    }

    /// Run on the owning hart. WFI is only an idle hint, not suspend support.
    #[cfg(any(target_arch = "riscv32", target_arch = "riscv64"))]
    pub fn run(&'static mut self, init: impl FnOnce(Spawner)) -> ! {
        init(self.inner.spawner());
        loop {
            // Only this thread ever polls the executor, never the ISR/pender.
            unsafe { self.inner.poll() };
            critical_section::with(|_| {
                if !WORK.swap(false, Ordering::AcqRel) {
                    // Interrupts masked between the check and WFI. RISC-V WFI
                    // resumes for locally enabled pending IRQs even with MIE=0;
                    // service them when the critical section restores MIE.
                    // No producer on another hart is allowed for this executor.
                    unsafe { core::arch::asm!("wfi", options(nostack)) };
                }
            });
        }
    }

    /// Host/diagnostic manual polling. Must not race another poll.
    ///
    /// # Safety
    /// Only the owning thread may call this, with no recursive polling.
    pub unsafe fn poll(&'static self) {
        unsafe { self.inner.poll() };
    }
    pub fn spawner(&'static self) -> Spawner {
        self.inner.spawner()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::{
        future::Future,
        pin::Pin,
        sync::atomic::AtomicUsize,
        task::{Context, Poll, Waker},
    };
    use std::{boxed::Box, sync::Mutex};
    static POLLS: AtomicUsize = AtomicUsize::new(0);
    static WAKER: Mutex<Option<Waker>> = Mutex::new(None);
    struct Probe;
    impl Future for Probe {
        type Output = ();
        fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
            if POLLS.fetch_add(1, Ordering::SeqCst) == 0 {
                *WAKER.lock().unwrap() = Some(cx.waker().clone());
                Poll::Pending
            } else {
                Poll::Ready(())
            }
        }
    }
    static TASK: raw::TaskStorage<Probe> = raw::TaskStorage::new();
    #[test]
    fn real_executor_pender_reschedules_pending_task_without_recursive_poll() {
        let ex = Box::leak(Box::new(Executor::take().unwrap()));
        assert!(Executor::take().is_none());
        ex.spawner().spawn(TASK.spawn(|| Probe).unwrap());
        assert!(WORK.swap(false, Ordering::AcqRel));
        unsafe { ex.poll() };
        assert_eq!(POLLS.load(Ordering::SeqCst), 1);
        WAKER.lock().unwrap().as_ref().unwrap().wake_by_ref();
        assert!(WORK.swap(false, Ordering::AcqRel));
        // Pender only signaled; it did not poll recursively.
        assert_eq!(POLLS.load(Ordering::SeqCst), 1);
        unsafe { ex.poll() };
        assert_eq!(POLLS.load(Ordering::SeqCst), 2);
        assert!(!WORK.swap(false, Ordering::AcqRel));
    }
}
