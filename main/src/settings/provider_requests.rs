use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering},
};

#[derive(Clone, Default)]
pub(super) struct ProviderRequests {
    state: Arc<State>,
}

#[derive(Default)]
struct State {
    revision: AtomicU64,
    writing: AtomicBool,
}

pub(super) struct WritePermit(ProviderRequests);

impl ProviderRequests {
    pub fn start_load(&self) -> u64 {
        self.state
            .revision
            .fetch_add(1, Ordering::SeqCst)
            .wrapping_add(1)
    }
    pub fn accepts(&self, revision: u64) -> bool {
        !self.busy() && self.state.revision.load(Ordering::SeqCst) == revision
    }
    pub fn busy(&self) -> bool {
        self.state.writing.load(Ordering::SeqCst)
    }
    pub fn start_write(&self) -> Option<WritePermit> {
        self.state
            .writing
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .ok()?;
        self.state.revision.fetch_add(1, Ordering::SeqCst);
        Some(WritePermit(self.clone()))
    }
}

impl Drop for WritePermit {
    fn drop(&mut self) {
        self.0.state.revision.fetch_add(1, Ordering::SeqCst);
        self.0.state.writing.store(false, Ordering::SeqCst);
    }
}

pub(super) async fn provider_io<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    smol::unblock(work).await
}

#[cfg(test)]
#[path = "provider_requests_tests.rs"]
mod tests;
