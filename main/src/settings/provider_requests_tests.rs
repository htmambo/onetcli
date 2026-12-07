// Test setup and assertions should fail fast instead of masking regressions.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::{ProviderRequests, provider_io};

#[test]
fn repository_work_runs_off_callers_thread() {
    let caller = std::thread::current().id();
    let worker = smol::block_on(provider_io(|| std::thread::current().id()));
    assert_ne!(
        worker, caller,
        "repository checkout must not block the UI thread"
    );
}

#[test]
fn latest_load_wins_and_writes_invalidate_in_flight_reads() {
    let requests = ProviderRequests::default();
    let first = requests.start_load();
    let latest = requests.start_load();
    assert!(!requests.accepts(first));
    assert!(requests.accepts(latest));
    let write = requests.start_write().unwrap();
    assert!(!requests.accepts(latest));
    let during_write = requests.start_load();
    assert!(!requests.accepts(during_write));
    drop(write);
    assert!(!requests.accepts(during_write));
    assert!(requests.accepts(requests.start_load()));
}

#[test]
fn editors_sharing_a_page_cannot_overlap_writes() {
    let page = ProviderRequests::default();
    let editor = page.clone();
    let write = editor.start_write().unwrap();
    assert!(page.busy());
    assert!(page.start_write().is_none());
    drop(write);
    assert!(!page.busy());
    assert!(page.start_write().is_some());
}

#[test]
fn cancelling_a_waiter_does_not_release_a_running_write() {
    use std::future::Future;
    use std::task::{Context, Poll, Waker};
    let requests = ProviderRequests::default();
    let permit = requests.start_write().unwrap();
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let mut future = Box::pin(provider_io(move || {
        let permit = permit;
        started_tx.send(()).unwrap();
        release_rx.recv().unwrap();
        drop(permit);
        done_tx.send(()).unwrap();
    }));
    let mut context = Context::from_waker(Waker::noop());
    assert!(matches!(future.as_mut().poll(&mut context), Poll::Pending));
    started_rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .unwrap();
    drop(future);
    assert!(requests.busy());
    assert!(requests.start_write().is_none());
    release_tx.send(()).unwrap();
    done_rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .unwrap();
    assert!(!requests.busy());
}
