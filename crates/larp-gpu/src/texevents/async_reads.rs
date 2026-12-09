//! Bounded asynchronous texture preparation. The GPU upload list remains
//! authoritative and ordered independently of CPU worker completion.
use super::{Late, read_late};
use std::sync::{Arc, Mutex, OnceLock, Weak, mpsc};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

const CAPACITY: usize = 128;
static STATS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

fn worker_count() -> usize {
    std::env::var("LARP_TEXTURE_WORKERS").ok()
        .and_then(|s| s.parse::<usize>().ok()).unwrap_or(1).min(4)
}

fn dispatch<T>(sender: &mpsc::SyncSender<Weak<T>>, job: &Arc<T>) -> bool {
    sender.try_send(Arc::downgrade(job)).is_ok()
}

fn sender() -> Option<&'static mpsc::SyncSender<Weak<Late>>> {
    static THREADS: OnceLock<Option<mpsc::SyncSender<Weak<Late>>>> = OnceLock::new();
    THREADS.get_or_init(|| {
        let requested = worker_count();
        if requested == 0 { return None; }
        let (send, receive) = mpsc::sync_channel::<Weak<Late>>(CAPACITY);
        let receive = Arc::new(Mutex::new(receive));
        let mut started = 0;
        for i in 0..requested {
            let receive = receive.clone();
            match std::thread::Builder::new().name(format!("larp-textures-{i}")).spawn(move || {
                crate::host::frame_thread();
                loop {
                    // Never hold the channel lock across a read/detile job.
                    let next = receive.lock().unwrap_or_else(|e| e.into_inner()).recv();
                    let Ok(next) = next else { break };
                    if let Some(late) = next.upgrade() {
                        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| read_late(&late, false, false))).is_err() {
                            tracing::error!("texture preparation panicked; drain will retry an unfinished read");
                        }
                    } else {
                        STATS[2].fetch_add(1, Relaxed);
                    }
                }
            }) {
                Ok(_) => started += 1,
                Err(error) => tracing::warn!(%error, worker=i, "texture worker unavailable"),
            }
        }
        tracing::info!(workers=started, requested, capacity=CAPACITY, "asynchronous texture preparation");
        (started > 0).then_some(send)
    }).as_ref()
}

pub(super) fn send(late: &Arc<Late>) {
    if sender().is_some_and(|send| dispatch(send, late)) {
        STATS[0].fetch_add(1, Relaxed);
    } else {
        // Never block a caller holding the texture registry lock.
        // The submission drain will still read every authoritative entry.
        STATS[1].fetch_add(1, Relaxed);
    }
}

#[cfg(feature = "diagnostics")]
pub(super) fn line() {
    let [queued, deferred, expired] = STATS.each_ref().map(|s| s.swap(0, Relaxed));
    if queued != 0 || deferred != 0 || expired != 0 {
        tracing::debug!(queued, deferred, expired, "async texture preparation");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_dispatch_defers_without_pinning_resources() {
        let (tx, rx) = mpsc::sync_channel(1);
        let a = Arc::new(1);
        let b = Arc::new(2);
        assert!(dispatch(&tx, &a));
        assert!(!dispatch(&tx, &b));
        assert_eq!(Arc::strong_count(&a), 1);
        drop(a);
        assert!(rx.recv().unwrap().upgrade().is_none());
        assert!(dispatch(&tx, &b));
        assert_eq!(*rx.recv().unwrap().upgrade().unwrap(), 2);
        drop(rx);
        assert!(!dispatch(&tx, &b));
    }
}
