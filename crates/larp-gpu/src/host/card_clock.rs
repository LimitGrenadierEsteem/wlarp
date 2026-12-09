//! GPU queue idle/overlap accounting and fence observers.
use super::*;

/// The card's clock, for the frame line of every run, in microseconds since
/// the last one: how long the card had nothing of ours queued on either
/// host queue; how much of that while the thread that holds the submission
/// lock was working (the card idle behind us: preparing and copying back
/// are done with the card standing); how long that thread stood waiting for
/// the card; how long both host queues had something of ours to run with
/// neither standing at a wait for the other (the card could run both); and
/// per queue how long it stood at a wait for the other ([`card_clock_held`]).
///
/// Every send of lists to a queue is followed by a signal on a fence of the
/// clock's own for that queue ([`Host::card_sent`]). A thread of the clock
/// per queue waits for the newest signal on it and notes the moment the
/// card reached it with nothing newer sent; the next send to that queue
/// ends that queue's idle stretch.
pub(super) static CARD_CLOCK_US: [std::sync::atomic::AtomicU64; 6] = [const { std::sync::atomic::AtomicU64::new(0) }; 6];

/// Of the thread that holds the submission lock: the microseconds it has
/// worked so far (preparing, copying back; not its waits for the card), and
/// since when it works now ([`now_us`] plus one; 0: it does not).
static WORKING: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

/// The thread that holds the submission lock starts (`on`) or stops
/// working; whether it worked until now.
pub(super) fn working(on: bool) -> bool {
    let now = now_us() + 1;
    let since = WORKING[1].swap(if on { now } else { 0 }, Ordering::Relaxed);
    if since != 0 {
        WORKING[0].fetch_add(now.saturating_sub(since), Ordering::Relaxed);
    }
    since != 0
}

/// [`WORKING`] as of now: microseconds worked so far.
fn worked() -> u64 {
    let since = WORKING[1].load(Ordering::Relaxed);
    let now = if since != 0 { (now_us() + 1).saturating_sub(since) } else { 0 };
    WORKING[0].load(Ordering::Relaxed) + now
}

/// The thread that holds the submission lock stood waiting for the card
/// from `since` until now ([`CARD_CLOCK_US`]).
pub(super) fn stood(since: std::time::Instant) {
    CARD_CLOCK_US[2].fetch_add(since.elapsed().as_micros() as u64, Ordering::Relaxed);
}

/// What [`CARD_CLOCK_US`] is measured with.
struct CardClock {
    /// A fence per host queue.
    fences: [ID3D12Fence; 2],
    /// The host's own fence per host queue ([`Host::fences`]), which a
    /// queue's wait for the other names.
    host: [ID3D12Fence; 2],
    state: Mutex<ClockState>,
    /// Per queue: a signal was sent.
    sent: [std::sync::Condvar; 2],
    /// Per queue: a wait for the other queue was put on it.
    waits: [std::sync::Condvar; 2],
}

/// [`CardClock`]'s state.
struct ClockState {
    /// Signals sent so far on each queue's fence.
    sent: [u64; 2],
    /// Per queue, since when the card has reached its last signal (`None`
    /// while something sent to it is not run).
    idle: [Option<std::time::Instant>; 2],
    /// While both are idle: since when, and what [`worked`] said then.
    none: Option<(std::time::Instant, u64)>,
    /// Per queue, the waits for the other queue put on it and not yet
    /// watched, oldest first: the signals sent on its fence before the
    /// wait, and the value of the other queue's host fence it waits for.
    waits: [std::collections::VecDeque<(u64, u64)>; 2],
    /// Per queue, while it stands at a wait for the other queue (what was
    /// sent to it before the wait has run, the other has not reached the
    /// wait's value): since when.
    held: [Option<std::time::Instant>; 2],
    /// While both have something sent and not run and neither stands at a
    /// wait for the other: since when.
    both: Option<std::time::Instant>,
}

/// After a change of a queue's idle or held time: starts or ends the
/// stretch in which both queues run something ([`ClockState::both`]).
fn clock_both(state: &mut ClockState) {
    let on = (0..2).all(|q| state.idle[q].is_none() && state.held[q].is_none());
    if on {
        state.both.get_or_insert_with(std::time::Instant::now);
    } else if let Some(since) = state.both.take() {
        CARD_CLOCK_US[3].fetch_add(since.elapsed().as_micros() as u64, Ordering::Relaxed);
    }
}

/// The clock's second thread for host queue `queue`: for each wait for the
/// other queue put on it, in order, notes from when the queue stands at
/// the wait (what was sent before it has run) until the other queue has
/// reached the wait's value.
fn card_clock_held(clock: &'static CardClock, queue: usize) {
    // SAFETY: a plain event of our own.
    let Ok(event) = (unsafe { CreateEventW(None, false, false, None) }) else {
        return;
    };
    let reached = |fence: &ID3D12Fence, value: u64| {
        // SAFETY: a plain query; the fence and this thread's event.
        unsafe {
            if fence.GetCompletedValue() < value && fence.SetEventOnCompletion(value, event).is_ok() {
                WaitForSingleObject(event, INFINITE);
            }
        }
    };
    let other = crate::queues::other(queue);
    loop {
        let (before, value) = {
            let mut state = clock.state.lock().unwrap_or_else(|e| e.into_inner());
            let _noted = crate::stall::doing(crate::stall::Doing::Idle, 0);
            loop {
                if let Some(wait) = state.waits[queue].pop_front() {
                    break wait;
                }
                state = clock.waits[queue].wait(state).unwrap_or_else(|e| e.into_inner());
            }
        };
        reached(&clock.fences[queue], before);
        // SAFETY: a plain query.
        if unsafe { clock.host[other].GetCompletedValue() } >= value {
            continue;
        }
        {
            let mut state = clock.state.lock().unwrap_or_else(|e| e.into_inner());
            state.held[queue] = Some(std::time::Instant::now());
            clock_both(&mut state);
        }
        reached(&clock.host[other], value);
        let mut state = clock.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(since) = state.held[queue].take() {
            CARD_CLOCK_US[4 + queue].fetch_add(since.elapsed().as_micros() as u64, Ordering::Relaxed);
        }
        clock_both(&mut state);
    }
}

// SAFETY: fences (free-threaded) behind a lock.
unsafe impl Send for CardClock {}
// SAFETY: as above.
unsafe impl Sync for CardClock {}

/// The clock's thread for host queue `queue`: waits for the newest signal
/// sent to it and notes when the card got there with nothing newer behind
/// it.
fn card_clock_watch(clock: &'static CardClock, queue: usize) {
    // SAFETY: a plain event of our own.
    let Ok(event) = (unsafe { CreateEventW(None, false, false, None) }) else {
        tracing::warn!("card's clock: no event to wait on; its idle times stay 0");
        return;
    };
    CARD_CLOCK_WATCHED[queue].store(true, Ordering::Relaxed);
    let other = crate::queues::other(queue);
    let mut seen = 0;
    loop {
        let target = {
            let mut state = clock.state.lock().unwrap_or_else(|e| e.into_inner());
            let _noted = crate::stall::doing(crate::stall::Doing::Idle, 0);
            while state.sent[queue] == seen {
                state = clock.sent[queue].wait(state).unwrap_or_else(|e| e.into_inner());
            }
            state.sent[queue]
        };
        // SAFETY: the clock's fence and this thread's event.
        unsafe {
            if clock.fences[queue].SetEventOnCompletion(target, event).is_ok() {
                WaitForSingleObject(event, INFINITE);
            }
        }
        seen = target;
        let mut state = clock.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.sent[queue] == target && state.idle[queue].is_none() {
            let now = std::time::Instant::now();
            state.idle[queue] = Some(now);
            clock_both(&mut state);
            if state.idle[other].is_some() {
                state.none = Some((now, worked()));
            }
        }
    }
}

/// Whether the clock's thread for each host queue watches it
/// ([`card_clock_watch`]), which is what counts the idle time in
/// [`CARD_CLOCK_US`]. The threads say so themselves: that the clock was made
/// does not say that both started and got their event. Until both watch
/// (before the first send, or for the whole run where one could not), the
/// idle time stays 0, which is not a card that was never idle.
pub(super) static CARD_CLOCK_WATCHED: [std::sync::atomic::AtomicBool; 2] =
    [const { std::sync::atomic::AtomicBool::new(false) }; 2];

/// For the frame-rate line: [`CARD_CLOCK_US`] per frame, `ms` being the
/// frame's time. Returns the card's busy share by this count, in percent;
/// `None`, with no line, while the clock's threads do not watch both queues
/// ([`CARD_CLOCK_WATCHED`]).
pub(super) fn card_clock_line(frames: f64, ms: f64) -> Option<f64> {
    let [idle, behind, stood, both, graphics, compute] =
        CARD_CLOCK_US.each_ref().map(|c| c.swap(0, Ordering::Relaxed) as f64 / 1000.0 / frames);
    if !CARD_CLOCK_WATCHED.iter().all(|w| w.load(Ordering::Relaxed)) {
        return None;
    }
    let busy = if ms > 0.0 { (100.0 * (1.0 - idle / ms)).clamp(0.0, 100.0) } else { 0.0 };
    tracing::debug!(
        "the card's clock per frame: nothing of ours queued {idle:.1} ms (the card about {:.0}% busy by this count), \
         {behind:.1} ms of that while the submitting thread was working (the card idle behind us), the rest while the title \
         had not submitted; the submitting thread stood waiting for the card {stood:.1} ms; both host queues had \
         something of ours to run, neither standing at a wait for the other, {both:.1} ms; standing at a wait for \
         the other queue: the graphics queue {graphics:.1} ms, the compute queue {compute:.1} ms",
        busy
    );
    Some(busy)
}

impl Host {
    /// The card's clock ([`CARD_CLOCK_US`]), made at the first send.
    fn card_clock(&self) -> Option<&'static CardClock> {
        static CLOCK: OnceLock<Option<CardClock>> = OnceLock::new();
        static WATCH: std::sync::Once = std::sync::Once::new();
        let clock = CLOCK
            .get_or_init(|| {
                // SAFETY: plain fences on our device.
                let fence = || unsafe { self.device.CreateFence::<ID3D12Fence>(0, D3D12_FENCE_FLAG_NONE) }.ok();
                let now = std::time::Instant::now();
                Some(CardClock {
                    fences: [fence()?, fence()?],
                    host: self.fences.clone(),
                    state: Mutex::new(ClockState {
                        sent: [0; 2],
                        idle: [Some(now); 2],
                        none: None,
                        waits: Default::default(),
                        held: [None; 2],
                        both: None,
                    }),
                    sent: [std::sync::Condvar::new(), std::sync::Condvar::new()],
                    waits: [std::sync::Condvar::new(), std::sync::Condvar::new()],
                })
            })
            .as_ref()?;
        WATCH.call_once(|| {
            for queue in [crate::queues::GRAPHICS, crate::queues::COMPUTE] {
                let name = format!("larp-card-clock-{}", crate::queues::name(queue));
                if let Err(e) = std::thread::Builder::new().name(name).spawn(move || card_clock_watch(clock, queue)) {
                    tracing::warn!(error = %e, "card's clock: no thread; its idle times stay 0");
                }
                let name = format!("larp-card-clock-{}-held", crate::queues::name(queue));
                if let Err(e) = std::thread::Builder::new().name(name).spawn(move || card_clock_held(clock, queue)) {
                    tracing::warn!(error = %e, "card's clock: no thread; its held times stay 0");
                }
            }
        });
        Some(clock)
    }

    /// Lists of ours just went to host queue `queue`: the clock's signal
    /// goes behind them, and that queue's idle stretch, if one was under
    /// way, ends here, with the card's if the other queue was idle too
    /// ([`CARD_CLOCK_US`]).
    pub(super) fn card_sent(&self, queue: usize) {
        let Some(clock) = self.card_clock() else {
            return;
        };
        let _host = crate::submitzones::within(crate::submitzones::Kind::Host);
        let mut state = clock.state.lock().unwrap_or_else(|e| e.into_inner());
        state.sent[queue] += 1;
        // SAFETY: our queue and the clock's fence.
        let _ = unsafe { self.queues[queue].Signal(&clock.fences[queue], state.sent[queue]) };
        if state.idle[queue].take().is_some() {
            if let Some((since, worked_then)) = state.none.take() {
                CARD_CLOCK_US[0].fetch_add(since.elapsed().as_micros() as u64, Ordering::Relaxed);
                CARD_CLOCK_US[1].fetch_add(worked().saturating_sub(worked_then), Ordering::Relaxed);
            }
            clock_both(&mut state);
        }
        drop(state);
        clock.sent[queue].notify_one();
    }

    pub(super) fn card_wait(&self, queue: usize, value: u64) {
        if let Some(clock) = self.card_clock() {
            let mut state = clock.state.lock().unwrap_or_else(|e| e.into_inner());
            let before = state.sent[queue];
            state.waits[queue].push_back((before, value));
            drop(state);
            clock.waits[queue].notify_one();
        }
    }
}
