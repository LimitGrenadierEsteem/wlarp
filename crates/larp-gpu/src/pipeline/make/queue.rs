//! Priority lanes and stale-entry filtering.
use super::*;

pub(super) struct Queue {
    /// Compute pipelines, made ahead of the graphics variants: the slowest
    /// to make start with every worker free, not as the last few. (Each
    /// lane in the order queued: largest shaders first took a quarter
    /// longer, 2,164 s against 1,731 s for the whole set made anew.)
    compute_queued: VecDeque<Arc<Pending>>,
    historical: VecDeque<Arc<Pending>>,
    queued: VecDeque<Arc<Pending>>,
    pub(super) requested: VecDeque<Arc<Pending>>,
}

impl Queue {
    pub(super) const fn new() -> Self {
        Self {
            compute_queued: VecDeque::new(),
            historical: VecDeque::new(),
            queued: VecDeque::new(),
            requested: VecDeque::new(),
        }
    }

    /// Queues a pipeline, or puts a queued one among those asked for.
    /// Returns whether it is new to the queue, or `None` if nothing changed.
    #[cfg(test)]
    pub(super) fn push(&mut self, p: &Arc<Pending>, priority: u8) -> Option<bool> {
        self.push_with_history(p, priority, false)
    }

    pub(super) fn push_with_history(&mut self, p: &Arc<Pending>, priority: u8, historical: bool) -> Option<bool> {
        let prev = p.queue_state.load(Ordering::Relaxed);
        if prev >= priority {
            return None;
        }
        p.queue_state.store(priority, Ordering::Relaxed);
        if priority == REQUESTED {
            self.requested.push_back(p.clone());
        } else if p.computes() {
            self.compute_queued.push_back(p.clone());
        } else if historical {
            self.historical.push_back(p.clone());
        } else {
            self.queued.push_back(p.clone());
        }
        Some(prev == NOT_QUEUED)
    }

    pub(super) fn pop(&mut self) -> Option<Arc<Pending>> {
        // Keep lane order and skip stale entries in one shared helper.
        fn take(lane: &mut VecDeque<Arc<Pending>>, state: u8) -> Option<Arc<Pending>> {
            std::iter::from_fn(|| lane.pop_front())
                .find(|p| p.queue_state.load(Ordering::Relaxed) == state)
        }
        let p = take(&mut self.requested, REQUESTED)
            .or_else(|| take(&mut self.compute_queued, QUEUED))
            .or_else(|| take(&mut self.historical, QUEUED))
            .or_else(|| take(&mut self.queued, QUEUED))?;
        p.queue_state.store(MAKING, Ordering::Relaxed);
        Some(p)
    }
}
