//! Completion-only watermark for host-owned, monotonically signalled fences.
//! Never treat an enqueued wait as a completed value.
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Decision { Ordered, Cached, Completed, Wait, Removed }
pub(super) fn decide(floor:&AtomicU64, ordered:u64, target:u64, query:impl FnOnce()->u64)->Decision {
    if target <= ordered { return Decision::Ordered; }
    if target <= floor.load(Relaxed) { return Decision::Cached; }
    let done=query();
    if done==u64::MAX { return Decision::Removed; }
    floor.fetch_max(done,Relaxed);
    if done>=target { Decision::Completed } else { Decision::Wait }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fence_floor_reuses_completed_not_queued(){
        let floor=AtomicU64::new(0);
        assert_eq!(decide(&floor,0,8,||10),Decision::Completed);
        assert_eq!(decide(&floor,0,9,||panic!("redundant query")),Decision::Cached);
        assert_eq!(decide(&floor,12,12,||panic!("ordered")),Decision::Ordered);
        assert_eq!(floor.load(Relaxed),10);
        assert_eq!(decide(&floor,12,13,||11),Decision::Wait);
        assert_eq!(floor.load(Relaxed),11);
    }
    #[test]
    fn fence_floor_never_admits_removed_or_uncompleted(){
        let floor=AtomicU64::new(4);
        assert_eq!(decide(&floor,0,5,||u64::MAX),Decision::Removed);
        assert_eq!(floor.load(Relaxed),4);
        assert_eq!(decide(&floor,0,8,||6),Decision::Wait);
        assert_eq!(decide(&floor,0,8,||7),Decision::Wait);
        assert_eq!(decide(&floor,0,8,||8),Decision::Completed);
        assert_eq!(decide(&floor,0,8,||panic!("cached")),Decision::Cached);
    }
    #[test]
    fn fence_floor_producer_isolation(){
        let a=AtomicU64::new(0);let b=AtomicU64::new(0);
        assert_eq!(decide(&a,0,10,||20),Decision::Completed);
        assert_eq!(decide(&b,0,10,||1),Decision::Wait);
    }
}
