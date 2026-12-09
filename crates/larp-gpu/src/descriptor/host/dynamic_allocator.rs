//! Generation-tagged dynamic descriptor leases and contiguous slot allocation.
use super::*;

// Next-fit over physical contiguous slots. A run may cross the search
// cursor, but must never cross the physical end of the heap.
// Caller holds allocator lock. Detach old resources before publishing free.
#[derive(Clone, Copy, Debug)]
pub(crate) struct DynamicLease {
    first: u32,
    count: u32,
    generation: u64,
}
impl DynamicLease {
    pub(crate) fn first(self) -> u32 { self.first }
    pub(crate) fn count(self) -> u32 { self.count }
}
static NEXT_LEASE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn lease_matches(generations: &[u64], taken: &[bool], start: usize, end: usize, generation: u64) -> bool {
    generation != 0 && start < end
        && generations.get(start..end).is_some_and(|s| s.iter().all(|&g| g == generation))
        && taken.get(start..end).is_some_and(|s| s.iter().all(|&t| t))
}

fn release_owned(taken: &mut [bool], mut detach: impl FnMut(usize)) -> u32 {
    let mut given = 0;
    for (i, used) in taken.iter_mut().enumerate() {
        if *used {
            detach(i);
            *used = false;
            given += 1;
        }
    }
    given
}

fn find_free_run(taken: &[bool], next: usize, n: usize) -> Option<usize> {
    if n == 0 || n > taken.len() { return None; }
    let next = next.min(taken.len());
    fn scan(taken: &[bool], n: usize) -> Option<usize> {
        let mut run = 0;
        for (i, &used) in taken.iter().enumerate() {
            run = if used { 0 } else { run + 1 };
            if run == n { return Some(i + 1 - n); }
        }
        None
    }
    scan(&taken[next..], n).map(|at| next + at).or_else(|| {
        // Include up to n-1 slots beyond the cursor, so a candidate that
        // begins before it can finish after it without wrapping.
        scan(&taken[..next.saturating_add(n - 1).min(taken.len())], n)
    })
}

#[cfg(test)]
mod free_run_tests {
    use super::*;
    #[test]
    fn stale_lease_cannot_release_reallocated_or_fixed_slots() {
        let taken=[true,true,true,false];
        let generations=[0,7,7,0];
        assert!(lease_matches(&generations,&taken,1,3,7));
        assert!(!lease_matches(&generations,&taken,1,3,6));
        assert!(!lease_matches(&generations,&taken,0,1,0));
        assert!(!lease_matches(&generations,&taken,1,4,7));
        assert!(!lease_matches(&generations,&taken,3,5,7));
    }

    #[test]
    fn release_detaches_only_owned_slots_before_reuse() {
        let mut taken = [true,false,true,false];
        let mut kept = [Some(1),Some(99),Some(3),None];
        assert_eq!(release_owned(&mut taken, |i| { kept[i].take(); }), 2);
        assert_eq!(taken,[false;4]);
        assert_eq!(kept,[None,Some(99),None,None]);
        assert_eq!(release_owned(&mut taken, |_| panic!("unowned")),0);
        assert_eq!(find_free_run(&taken,0,4),Some(0));
    }

    #[test]
    fn free_run_search_matches_exhaustive_next_fit() {
        for len in 1..=10 {
            for bits in 0..(1usize << len) {
                let taken: Vec<_> = (0..len).map(|i| bits & (1 << i) != 0).collect();
                for next in 0..len {
                    for n in 1..=len {
                        let expected = (next..len).chain(0..next)
                            .find(|&at| at+n <= len && taken[at..at+n].iter().all(|&used| !used));
                        assert_eq!(find_free_run(&taken,next,n),expected);
                    }
                }
            }
        }
        assert_eq!(find_free_run(&[false,true,false],2,2),None);
        assert_eq!(find_free_run(&[true,false,false,false,true],2,3),Some(1));
    }
}

impl HostHeap {
    /// `n` consecutive free dynamic slots (view heaps only), taken until
    /// [`HostHeap::release`]: the first's index.
    pub(crate) fn dynamic(&self, n: u32) -> Option<DynamicLease> {
        let _zone = larp_tracy::zone_fine!("tables: take dynamic slots");
        if self.sampler || n == 0 || n > self.dynamic {
            return None;
        }
        #[cfg(feature = "diagnostics")]
        let started = std::time::Instant::now();
        #[cfg(feature = "diagnostics")]
        crate::copystat::add(crate::copystat::C::DynamicAsked, 1);
        let mut guard = self.next.lock().unwrap_or_else(|e| e.into_inner());
        let (next, taken, generations) = &mut *guard;
        let enough = self.free.load(std::sync::atomic::Ordering::Relaxed) >= n
            && n < self.too_long.load(std::sync::atomic::Ordering::Relaxed);
        let n = n as usize;
        let found = enough.then(|| find_free_run(taken, *next as usize, n)).flatten();
        let Some(first) = found else {
            use std::sync::atomic::Ordering::Relaxed;
            let fragmented = self.free.load(Relaxed) >= n as u32;
            if capacity_enabled() {
                CAPACITY_COUNTS[if fragmented { 4 } else { 3 }].fetch_add(1, Relaxed);
            }
            if enough {
                self.too_long.fetch_min(n as u32, std::sync::atomic::Ordering::Relaxed);
            }
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| tracing::warn!(n, "dynamic descriptor slots: no free run, what asked for it is not made"));
            #[cfg(feature = "diagnostics")]
            {
                use crate::copystat::{C, add};
                add(C::DynamicRefused, 1);
                add(C::DynamicNs, started.elapsed().as_nanos() as u64);
            }
            return None;
        };
        #[cfg(feature = "diagnostics")]
        crate::copystat::add(crate::copystat::C::DynamicNs, started.elapsed().as_nanos() as u64);
        let generation = NEXT_LEASE.fetch_update(std::sync::atomic::Ordering::Relaxed, std::sync::atomic::Ordering::Relaxed, |v| v.checked_add(1)).ok()?;
        taken[first..first + n].fill(true);
        generations[first..first + n].fill(generation);
        let before = self.free.fetch_sub(n as u32, std::sync::atomic::Ordering::Relaxed);
        if capacity_enabled() {
            use std::sync::atomic::Ordering::Relaxed;
            CAPACITY_COUNTS[5].fetch_add(1, Relaxed);
            CAPACITY_COUNTS[6].fetch_add(n as u64, Relaxed);
            FREE_LOW.fetch_min(before - n as u32, Relaxed);
        }
        #[cfg(feature = "diagnostics")]
        drawstat::free_left(self.free.load(std::sync::atomic::Ordering::Relaxed));
        *next = ((first + n) % self.dynamic as usize) as u32;
        Some(DynamicLease { first: self.dynamic_base + first as u32, count: n as u32, generation })
    }

    /// Verify a cached range belongs to this live heap, including pointer reuse.
    pub(crate) fn owns_dynamic(&self, lease: DynamicLease) -> bool {
        let Some(start) = lease.first.checked_sub(self.dynamic_base) else { return false; };
        let Some(end) = start.checked_add(lease.count).filter(|&end| end <= self.dynamic) else { return false; };
        let guard = self.next.lock().unwrap_or_else(|e| e.into_inner());
        // A lease cannot be forged or shortened outside this module. All
        // allocations and releases update the complete range under this lock.
        // Global generations are unique, so checking both endpoints suffices.
        start < end && lease.generation != 0
            && guard.2.get(start as usize) == Some(&lease.generation)
            && guard.2.get(end as usize - 1) == Some(&lease.generation)
    }

    pub(crate) fn release(&self, lease: DynamicLease) {
        let DynamicLease { first, count: n, generation } = lease;
        let Some(at) = first.checked_sub(self.dynamic_base) else { return; };
        let Some(end) = at.checked_add(n).filter(|&end| end <= self.dynamic) else { return; };
        let end = end as usize;
        let mut retired = Vec::new();
        {
            let mut guard = self.next.lock().unwrap_or_else(|e| e.into_inner());
            let (_, taken, generations) = &mut *guard;
            if !lease_matches(generations, taken, at as usize, end, generation) { return; }
            if let Some(slots) = taken.get_mut(at as usize..end) {
                let from = self.dynamic_base as usize + at as usize;
                let given = release_owned(slots, |offset| {
                    if let Some(slot) = self.kept.get(from + offset) {
                        if let Some(old) = slot.lock().unwrap_or_else(|e| e.into_inner()).take() {
                            retired.push(old);
                        }
                    }
                });
                generations[at as usize..end].fill(0);
                self.free.fetch_add(given, std::sync::atomic::Ordering::Relaxed);
                if given != 0 {
                    self.too_long.store(u32::MAX, std::sync::atomic::Ordering::Relaxed);
                }
            }
        }
        for old in retired { crate::host::retire(old); }
    }

}
