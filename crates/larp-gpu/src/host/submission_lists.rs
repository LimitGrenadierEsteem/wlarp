//! Fence-completed submission list reuse and allocator retirement.
use super::*;

/// Detach completed leases without dropping them while the caller holds
/// its pool lock. Select the first completed entry in the original order.
fn take_completed<T, L>(
    pool: &mut Vec<T>,
    finished: u64,
    mut parts: impl FnMut(&mut T) -> (u64, &mut Option<L>),
) -> (Option<T>, Vec<L>) {
    let mut leases = Vec::new();
    let mut first = None;
    for (i, entry) in pool.iter_mut().enumerate() {
        let (number, lease) = parts(entry);
        if number <= finished {
            if first.is_none() { first = Some(i); }
            if let Some(lease) = lease.take() { leases.push(lease); }
        }
    }
    (first.map(|i| pool.swap_remove(i)), leases)
}

impl Host {
    /// A list for the sends ahead of a submission ([`Host::small_send`]
    /// and the others), open on one of this thread's allocators: one whose
    /// submission has finished, or a new one. [`keep_small`] keeps it once
    /// it is closed and sent.
    pub(super) fn small_list(&self) -> Option<Small> {
        let finished = FINISHED.load(Ordering::Acquire);
        let (kept, dropped_leases) = {
            let mut pool = SMALL_LISTS.lock().unwrap_or_else(|e| e.into_inner());
            take_completed(&mut pool, finished, |entry| (entry.0, &mut entry.1))
        };
        drop(dropped_leases);
        // Release the selected list's retained resources outside the pool lock.
        let kept = kept.map(|(_, _, list, held)| {
            drop(held);
            list
        });
        let list = match kept {
            Some(list) => list,
            None => self.closed_list(crate::allocators::DIRECT)?,
        };
        match crate::submitzones::host(|| crate::allocators::open(crate::allocators::DIRECT, &list)) {
            Ok(lease) => Some((lease, list)),
            Err(e) => {
                tracing::warn!(error = %e, "submissions: a list sent ahead of one did not open");
                None
            }
        }
    }

    /// A list of ours with the title's wait for earlier work as
    /// `crate::barriers::sync_wait` records it, for a title list submitted
    /// again with no reset since ([`Repeat`]): one of the small lists, kept
    /// until submission `number` has finished, so that no list is sent
    /// again while it may be on the card. `None` where no list could be
    /// had, the wait not be recorded or the list not be closed.
    pub(super) fn sync_list(&self, number: u64) -> Option<ID3D12CommandList> {
        let (lease, list) = self.small_list()?;
        crate::cardzones::layer(&list, false, "layer: title's waits for earlier work, recorded again");
        let recorded = crate::barriers::sync_on(&list).is_ok();
        // (A list not sent is not closed for the card's times: they are
        // not read.)
        if recorded {
            crate::cardzones::layer_close(&list);
        }
        // SAFETY: an open list of ours; closed also where nothing was
        // recorded, as a list kept is.
        let closed = unsafe { list.Close() }.is_ok();
        let out = if recorded && closed { list.cast().ok() } else { None };
        keep_small(number, (lease, list), Vec::new());
        out
    }

    /// A list of the copy queue's for [`Host::copy_send`], open on one of
    /// this thread's copy allocators: one whose submission has finished, or
    /// a new one. [`keep_copy`] keeps it once it is closed and sent.
    pub(super) fn copy_list(&self) -> Option<Small> {
        let finished = FINISHED.load(Ordering::Acquire);
        let (kept, dropped_leases) = {
            let mut pool = COPY_LISTS.lock().unwrap_or_else(|e| e.into_inner());
            take_completed(&mut pool, finished, |entry| (entry.0, &mut entry.1))
        };
        drop(dropped_leases);
        let kept = kept.map(|(_, _, list)| list);
        let list = match kept {
            Some(list) => list,
            None => self.closed_list(crate::allocators::COPY)?,
        };
        match crate::submitzones::host(|| crate::allocators::open(crate::allocators::COPY, &list)) {
            Ok(lease) => Some((lease, list)),
            Err(e) => {
                tracing::warn!(error = %e, "copy queue: no list");
                None
            }
        }
    }

}

#[cfg(test)]
mod tests {
    use super::take_completed;
    #[test]
    fn detaches_only_completed_leases_and_preserves_selection() {
        let mut pool = vec![(8,Some(80)), (2,Some(20)), (5,Some(50)), (1,None)];
        let (selected, leases) = take_completed(&mut pool, 5, |e| (e.0,&mut e.1));
        assert_eq!(selected,Some((2,None)));
        assert_eq!(leases,vec![20,50]);
        assert_eq!(pool.iter().find(|e| e.0==8),Some(&(8,Some(80))));
        let (_, leases) = take_completed(&mut pool,5,|e|(e.0,&mut e.1));
        assert!(leases.is_empty());
        let (selected, leases) = take_completed(&mut pool,0,|e|(e.0,&mut e.1));
        assert!(selected.is_none() && leases.is_empty());
    }
}
