//! Command-list prelude and copy-back recording.
use super::*;

/// Preserve first-seen order and avoid quadratic identity comparisons
/// for larger fill batches. Small lists avoid hash allocation.
struct UniqueChunks<T> {
    values: Vec<(usize, T)>,
    index: Option<std::collections::HashSet<usize>>,
}
impl<T> UniqueChunks<T> {
    fn new(count: usize) -> Self {
        Self {
            values: Vec::new(),
            index: (count > 32).then(std::collections::HashSet::new),
        }
    }
    fn insert(&mut self, key: usize, value: T) {
        let fresh = match &mut self.index {
            Some(index) => index.insert(key),
            None => !self.values.iter().any(|(k, _)| *k == key),
        };
        if fresh {
            self.values.push((key, value));
        }
    }
}

impl HostList {
    /// At submission: the list that runs just before this one with the
    /// fills done on the card ([`fill_late`]), if it has any. What it
    /// reads goes into `noted`.
    pub(super) fn prelude(&self, noted: &mut PreludeNotes) -> Option<ID3D12CommandList> {
        let _zone = larp_tracy::zone!("list prelude");
        let fills = std::mem::take(&mut *self.card_fills.lock().unwrap_or_else(|e| e.into_inner()));
        noted.read.extend(fills.iter().map(|(_, _, shadow, _, _)| std::sync::Arc::as_ptr(shadow) as usize));
        if fills.is_empty() {
            return None;
        }
        let Some(list) = self.prelude.get_or_init(|| host().and_then(|h| h.prelude_list())).as_ref() else {
            fail(format_args!("no host list for a prelude"));
        };
        // SAFETY: the prelude's last submission has finished (the list's
        // has: a host list is submitted again only after that); the
        // buffers are live.
        let recorded = unsafe {
            self.open_side(LEASE_PRELUDE, list).and_then(|()| {
                crate::cardzones::layer(list, false, "layer: preludes");
                // Behind what the flights' shaders wrote to the copies,
                // into the scratch (a GPU upload heap's buffer, in the
                // common state, taken to the copy state by the copy),
                // which the list's draws then read.
                FILL_LATE[5].fetch_add(1, Ordering::Relaxed);
                list.ResourceBarrier(&[D3D12_RESOURCE_BARRIER {
                    Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
                    ..Default::default()
                }]);
                let mut chunks = UniqueChunks::new(fills.len());
                for (chunk, at, shadow, from, len) in &fills {
                    list.CopyBufferRegion(chunk, *at, &shadow.buffer, *from, *len);
                    chunks.insert(chunk.as_raw() as usize, chunk);
                }
                let chunks = chunks.values;
                let read: Vec<D3D12_RESOURCE_BARRIER> = chunks
                    .iter()
                    .map(|(_, c)| transition(c, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_GENERIC_READ))
                    .collect();
                list.ResourceBarrier(&read);
                crate::cardzones::layer_close(list);
                list.Close()
            })
        };
        if let Err(e) = recorded {
            fail(format_args!("a host prelude did not record ({e})"));
        }
        self.closed_side(LEASE_PRELUDE);
        // The copies are held by the list's steps until it is reset.
        drop(fills);
        list.cast().ok()
    }

    /// For `crate::copyback`: records the list that runs behind the
    /// submission this list ends (`record` fills it) and returns it closed.
    /// As for the prelude, the list is not executing: a host list is
    /// submitted again only once its last submission has run.
    pub(crate) fn record_behind(&self, record: impl FnOnce(&ID3D12GraphicsCommandList)) -> Option<ID3D12CommandList> {
        let list = self.behind.get_or_init(|| host().and_then(|h| h.prelude_list())).as_ref()?;
        // SAFETY: as above; the caller records commands on live objects.
        let recorded = unsafe {
            self.open_side(LEASE_BEHIND, list).and_then(|()| {
                crate::cardzones::layer(list, false, "layer: copies back behind the lists");
                record(list);
                crate::cardzones::layer_close(list);
                list.Close()
            })
        };
        if let Err(e) = recorded {
            fail(format_args!("a host list of texture copies back did not record ({e})"));
        }
        self.closed_side(LEASE_BEHIND);
        list.cast().ok()
    }

}

#[cfg(test)]
mod tests {
    use super::UniqueChunks;
    #[test]
    fn first_seen_order_matches_linear_reference() {
        for n in [0, 1, 32, 33, 256, 2048] {
            let mut actual = UniqueChunks::new(n);
            let mut expected = Vec::new();
            for i in 0..n {
                let key = i * 17 % 43;
                if !expected.iter().any(|&(k, _)| k == key) {
                    expected.push((key, i));
                }
                actual.insert(key, i);
            }
            assert_eq!(actual.values, expected);
        }
    }
}
