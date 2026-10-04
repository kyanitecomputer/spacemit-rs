use core::sync::atomic::{AtomicUsize, Ordering};
use std::{
    sync::Arc,
    task::{Wake, Waker},
};
pub(crate) struct Counter(AtomicUsize);
impl Counter {
    pub(crate) fn get(&self) -> usize {
        self.0.load(Ordering::SeqCst)
    }
}
impl Wake for Counter {
    fn wake(self: Arc<Self>) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}
pub(crate) fn waker() -> (Waker, Arc<Counter>) {
    let counter = Arc::new(Counter(AtomicUsize::new(0)));
    (Waker::from(counter.clone()), counter)
}

// Safe Arc-backed Wake/Drop callbacks dispatch same-thread IRQs or reschedule
// alarms. Thread-local closures may hold local-only capabilities without Send.
std::thread_local! {
    static CALLBACK: std::cell::RefCell<Option<std::rc::Rc<dyn Fn()>>> = const { std::cell::RefCell::new(None) };
}
fn callback() {
    let action = CALLBACK.with(|slot| slot.borrow().clone());
    if let Some(action) = action {
        action();
    }
}
struct Reentrant;
impl Wake for Reentrant {
    fn wake(self: Arc<Self>) {
        callback();
    }
    fn wake_by_ref(self: &Arc<Self>) {
        callback();
    }
}
impl Drop for Reentrant {
    fn drop(&mut self) {
        callback();
    }
}
pub(crate) struct CallbackGuard;
impl Drop for CallbackGuard {
    fn drop(&mut self) {
        CALLBACK.with(|slot| *slot.borrow_mut() = None);
    }
}
pub(crate) fn reentrant(action: impl Fn() + 'static) -> (Waker, CallbackGuard) {
    CALLBACK.with(|slot| {
        assert!(slot.borrow().is_none());
        *slot.borrow_mut() = Some(std::rc::Rc::new(action));
    });
    (Waker::from(Arc::new(Reentrant)), CallbackGuard)
}
