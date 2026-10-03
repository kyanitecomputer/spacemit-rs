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
