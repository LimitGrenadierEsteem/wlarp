//! Cross-queue resource hazards and dependency ordering.
use super::*;

/// What a flight's lists touch: materialized eagerly when the other queue has
/// flights in the air, or deferred until a cross-queue check actually inspects it.
pub(super) enum FlightTouch {
    Ready(Box<Touch>),
    Pending {
        noted: PreludeNotes,
        from: u64,
        built: std::sync::OnceLock<Box<Touch>>,
    },
}

impl FlightTouch {
    pub(super) fn get_or_build(&self, build: impl FnOnce(&PreludeNotes, u64) -> Touch) -> &Touch {
        match self {
            FlightTouch::Ready(t) => t,
            FlightTouch::Pending { noted, from, built } => built.get_or_init(|| Box::new(build(noted, *from))),
        }
    }
}

/// What a submission's own work beside the title's commands did, for the
/// order between the host queues: the title textures its copies of
/// textures read back (`crate::copyback::behind`) took to a copy layout
/// and back (by host copy), and the host copies its fills on the card
/// read.
#[derive(Default)]
pub(super) struct PreludeNotes {
    pub(super) moves: Vec<usize>,
    pub(super) read: Vec<usize>,
}

/// A texture as a submission uses it ([`Touch`]).
#[derive(Clone, Copy)]
pub(super) struct TexUse {
    /// A list writes it ([`Named`]'s); else the lists only read it or
    /// state its layout.
    pub(super) write: bool,
    /// The layer takes it to a copy layout and back behind the lists, for
    /// the copy of a texture read back (`crate::copyback::behind`): the
    /// one layout change that is not the title's.
    pub(super) bracket: bool,
}

/// What a submission's lists and the layer's work in them touch, as far as
/// the layer tracks it: the textures they name and those the layer takes
/// to a copy layout, the ranges of host copies they bring up to date
/// and those their shaders and card copies write, what the layer's copies
/// on the card read, the copies of memory the GPU owns they name, the
/// copies their compare in the card's memory reads, the copies their fills
/// on the card read. What shaders read through views they pick from a heap
/// by a computed index is not in it.
#[derive(Default)]
pub(super) struct Touch {
    pub(super) textures: FastMap<usize, TexUse>,
    /// By host copy (its pointer): title address ranges, sorted and joined.
    pub(super) reads: FastMap<usize, Vec<(usize, usize)>>,
    pub(super) writes: FastMap<usize, Vec<(usize, usize)>>,
    /// What the layer's copies on the card read ([`HostList::card_constants`],
    /// the card copies of [`refresh_late`]).
    pub(super) steps: FastMap<usize, Vec<(usize, usize)>>,
    /// Copies of memory the GPU owns and buffer objects the lists name
    /// (read or written: not told apart).
    pub(super) held: FastSet<usize>,
    /// The host copies the compare in the card's memory reads.
    pub(super) card: FastSet<usize>,
    /// The host copies the fills of [`fill_late`] read in the preludes.
    pub(super) fills: FastSet<usize>,
    /// The value of its host queue's fence signalled last before its
    /// lists: its marks (the signals behind its groups,
    /// [`Host::send_groups`]) and its fence are above it, and no other
    /// signal of that queue lies between them ([`bracketed`]).
    pub(super) from: u64,
}

impl Touch {
    /// Of the lists `runs` of a submission, with its compare `card` and
    /// what its own work did, `noted`; `from`, its host queue's fence value
    /// signalled last before its lists.
    pub(super) fn of(runs: &[&HostList], card: Option<&CardPlan>, noted: &PreludeNotes, from: u64) -> Touch {
        Self::collect(runs, card, noted, from, false)
    }

    /// Only for the eager submission path, outside the flight-line lock.
    pub(super) fn of_eager(runs: &[&HostList], card: Option<&CardPlan>, noted: &PreludeNotes, from: u64) -> Touch {
        Self::collect(runs, card, noted, from, true)
    }

    fn collect(runs: &[&HostList], card: Option<&CardPlan>, noted: &PreludeNotes, from: u64, parallel: bool) -> Touch {
        use std::sync::Arc;
        let mut t = Touch { from, ..Touch::default() };
        let add = |to: &mut FastMap<usize, Vec<(usize, usize)>>, shadow: usize, from: usize, end: usize| {
            to.entry(shadow).or_default().push((from, end));
        };
        for list in runs {
            for (&key, n) in list.named.lock().unwrap_or_else(|e| e.into_inner()).iter() {
                t.textures.entry(key).or_insert(TexUse { write: false, bracket: false }).write |= n.write;
            }
            {
                let deferred = list.deferred();
                for step in &deferred.copies {
                    match step {
                        Step::Refresh(shadow, address, len, _) | Step::Exact(shadow, address, len, _) => {
                            add(&mut t.reads, Arc::as_ptr(shadow) as usize, *address, *address + *len)
                        }
                        Step::GpuWrite(shadow, address, len) => {
                            add(&mut t.writes, Arc::as_ptr(shadow) as usize, *address, *address + *len)
                        }
                        _ => {}
                    }
                }
                for &key in deferred.copies_held.keys() {
                    t.held.insert(key);
                }
            }
            for (shadow, address, len) in list.card_declared.lock().unwrap_or_else(|e| e.into_inner()).iter() {
                add(&mut t.writes, Arc::as_ptr(shadow) as usize, *address, *address + *len);
            }
            for (shadow, address, len, from) in list.card_closed.lock().unwrap_or_else(|e| e.into_inner()).iter() {
                add(&mut t.writes, Arc::as_ptr(shadow) as usize, *address, *address + *len);
                add(&mut t.steps, Arc::as_ptr(from) as usize, *address, *address + *len);
            }
            for &(shadow, from, end) in list.card_reads.lock().unwrap_or_else(|e| e.into_inner()).iter() {
                add(&mut t.steps, shadow, from, end);
            }
        }
        // The layer's own: a texture taken to a copy layout and back.
        for &key in &noted.moves {
            t.textures.entry(key).or_insert(TexUse { write: false, bracket: false }).bracket = true;
        }
        t.fills.extend(noted.read.iter().copied());
        if let Some(plan) = card {
            t.card.extend(plan.ranges.iter().map(|r| Arc::as_ptr(&r.shadow) as usize));
        }
        normalize_maps(&mut t, parallel);
        t
    }

    /// Whether the submission names host copy `shadow` at all.
    pub(super) fn names(&self, shadow: usize) -> bool {
        self.held.contains(&shadow)
            || self.reads.contains_key(&shadow)
            || self.writes.contains_key(&shadow)
            || self.steps.contains_key(&shadow)
            || self.card.contains(&shadow)
            || self.fills.contains(&shadow)
    }
}

type RangeMap = FastMap<usize, Vec<(usize, usize)>>;

fn normalize(map: &mut RangeMap) {
    for ranges in map.values_mut() {
        *ranges = crate::shadow::joined(std::mem::take(ranges));
    }
}

fn normalize_maps(t: &mut Touch, allow_parallel: bool) {
    // Avoid dispatch overhead for small submissions and imbalanced maps.
    let size = |map: &RangeMap| map.values().map(Vec::len).sum::<usize>();
    let maps = [&mut t.reads, &mut t.writes, &mut t.steps];
    let parallel = allow_parallel && maps.iter().filter(|m| size(m) >= 1024).count() >= 2;
    if !parallel {
        for map in maps { normalize(map); }
        return;
    }
    let _zone = larp_tracy::zone!("parallel command dependency normalization");
    // Jobs own their maps; no borrowed list, descriptor, or GPU pointer.
    let mut results = Vec::with_capacity(3);
    let mut jobs: Vec<Box<dyn FnOnce() + Send>> = Vec::with_capacity(3);
    for map in maps {
        let mut owned = std::mem::take(map);
        let result = std::sync::Arc::new(std::sync::OnceLock::new());
        let slot = result.clone();
        results.push((map, result));
        jobs.push(Box::new(move || {
            normalize(&mut owned);
            assert!(slot.set(owned).is_ok());
        }));
    }
    crate::shadow::wide_run(jobs);
    for (map, result) in results {
        *map = std::sync::Arc::try_unwrap(result).ok()
            .and_then(std::sync::OnceLock::into_inner)
            .expect("dependency normalization completed");
    }
}

#[cfg(test)]
mod preparation_tests {
    use super::*;

    #[test]
    fn parallel_normalization_matches_serial() {
        fn fixture() -> Touch {
            let mut t = Touch::default();
            for i in (0..2048).rev() {
                t.reads.entry(i % 7).or_default().push((i, i + 2));
                t.writes.entry(i % 5).or_default().push((i * 2, i * 2 + 4));
                t.steps.entry(i % 3).or_default().push((i, i + 1));
            }
            t
        }
        let mut serial = fixture();
        let mut parallel = fixture();
        normalize_maps(&mut serial, false);
        normalize_maps(&mut parallel, true);
        assert_eq!(serial.reads, parallel.reads);
        assert_eq!(serial.writes, parallel.writes);
        assert_eq!(serial.steps, parallel.steps);
    }
}

/// What a submission and a flight of the other host queue the card may
/// still run share ([`meet`]).
#[derive(Default)]
pub(super) struct Shared {
    /// The submission's work goes behind the flight.
    pub(super) order: bool,
    /// Of that, a texture one of the two writes by a title command, and a
    /// range of a host copy one writes and the other touches: the pairs the
    /// title's own fences are to order between its queues.
    pub(super) textures: bool,
    pub(super) ranges: bool,
    /// Both name a copy of memory the GPU owns or a buffer object (reads
    /// and writes not told apart).
    pub(super) held: bool,
}

/// Whether submission `a` must go behind flight `b` of the other host
/// queue, by what both touch as the layer tracks it (the rule is the same
/// either way round):
/// - a texture both name, one of the two writing it, or taking it to a
///   copy layout and back for a copy back (a layout change of the layer's
///   own on one queue may not meet a use on the other). A layout change a
///   barrier of the title's states is no reason: it stands on the host
///   where it stands on the console, and the title orders it against its
///   other queue's uses by its fences as it does there;
/// - a range of a host copy one writes and the other reads or writes;
/// - a host copy one writes that the other's layer copies on the card,
///   compare in the card's memory or fills on the card read;
/// - a fill of one over a copy the other's compare reads;
/// - two compares in the card's memory, whatever copies they read: the
///   fetch behind a compare takes its tickets on the card in the order the
///   lists run, and the landings count on that being the line's order
///   ([`inflight_tickets_landed`]).
///
/// Copies of memory the GPU owns and buffer objects both name are not a
/// reason: in a list the layer neither copies into them nor moves them
/// (its sends to them go ahead of a submission's lists, ordered by
/// [`Host::graphics_send`] and the compute queue's wait for the sends), so
/// what both do there is the title's commands, ordered by its fences as on
/// the console. They are counted.
pub(super) fn meet(a: &Touch, b: &Touch) -> Shared {
    let mut s = Shared::default();
    let (small, large) = if a.textures.len() <= b.textures.len() { (&a.textures, &b.textures) } else { (&b.textures, &a.textures) };
    for (k, u) in small {
        let Some(v) = large.get(k) else { continue };
        if u.write || v.write {
            s.order = true;
            s.textures = true;
        } else if u.bracket || v.bracket {
            s.order = true;
        }
    }
    for (x, y) in [(a, b), (b, a)] {
        for (k, w) in &x.writes {
            if y.reads.get(k).is_some_and(|r| ranges_meet(r, w)) || y.writes.get(k).is_some_and(|r| ranges_meet(r, w)) {
                s.order = true;
                s.ranges = true;
            }
            if y.steps.get(k).is_some_and(|r| ranges_meet(r, w)) || y.card.contains(k) || y.fills.contains(k) {
                s.order = true;
            }
        }
        if x.fills.iter().any(|k| y.card.contains(k)) {
            s.order = true;
        }
    }
    if !a.card.is_empty() && !b.card.is_empty() {
        s.order = true;
    }
    s.held = a.held.iter().any(|k| b.names(*k)) || b.held.iter().any(|k| a.names(*k));
    s
}

/// The textures of submission `t` that the layer takes to a copy layout
/// and back for a copy back and that its lists do not write, which a
/// flight of the other host queue may read through a view picked from a
/// heap (which no [`Touch`] holds): each asks the wait for every flight of
/// the other queue. A texture the submission writes by the title's
/// commands is not asked about: the title orders its writes against every
/// read on its other queues by its fences. Nor is a layout change a
/// barrier of the title's states ([`meet`]). `newest` is the newest flight
/// of the other queue the submission is not behind yet: one that names the
/// texture is behind every flight before it on its queue, and [`meet`]
/// puts the submission behind it.
pub(super) fn untold(t: &Touch, newest: &Touch) -> u32 {
    t.textures.iter().filter(|(k, u)| u.bracket && !u.write && !newest.textures.contains_key(*k)).count() as u32
}

/// The other way round from [`untold`]: the textures flight `f` of the
/// other host queue takes to a copy layout and back for a copy back that
/// submission `t`, sent after it, does not name, which `t`'s lists may
/// reach through a view picked from a heap: each asks the wait for all of
/// `f`. The copy back follows `f`'s last list, behind every mark of `f`'s
/// (the signals behind its groups, [`Host::send_groups`]), so a value wait
/// of the title's met at a mark of `f`'s puts `t` behind `f`'s lists up to
/// it and not behind the copy back. A texture `f` writes by the title's
/// commands is asked about only where the title's waits put `t` behind a
/// mark of `f`'s (`floor`, the fence value of `f`'s queue they put it
/// behind, [`Host::title_ordered`], above `f`'s `from`): the title orders a
/// use of it on its other queues behind the write by its fences, and a use
/// behind none of `f` would meet the write on the console. One `f` does
/// not write (a first copy into a buffer just asked for) is asked about
/// whatever the title's waits. A texture `t` names is [`meet`]'s.
pub(super) fn bracketed(t: &Touch, f: &Touch, floor: u64) -> u32 {
    let into = floor > f.from;
    f.textures.iter().filter(|(k, u)| u.bracket && (into || !u.write) && !t.textures.contains_key(*k)).count() as u32
}

/// [`Host::graphics_lists`] and [`Host::compute_lists`]: submission `t` to
/// host queue `queue` against `flights` of the other queue, those above
/// the title's order (oldest first; `waited`: the other queue's fence value
/// `queue` was told to wait for so far; `floor`: the one the title's waits
/// put `t` behind, [`Host::title_ordered`]). The newest flight it shares
/// something with ([`meet`]; 0: none), and where [`untold`] found textures
/// the newest flight does not name or [`bracketed`] textures of a flight
/// `queue` is not behind yet, the newest such flight with what each found.
/// The pairs the title's waits leave unordered are counted.
pub(super) fn across(
    queue: usize,
    t: &Touch,
    flights: &[(u64, Option<&Touch>)],
    waited: u64,
    floor: u64,
) -> (u64, Option<(u64, [u32; 2])>) {
    let _zone = larp_tracy::zone!("GPU queue dependency analysis");
    let started = tracing::enabled!(tracing::Level::DEBUG).then(std::time::Instant::now);
    let mut shared = 0;
    let mut pairs = [0u64; 3];
    let (mut latest, mut found) = (0, [0u32; 2]);
    for &(fence, other) in flights {
        let Some(other) = other else {
            shared = fence;
            continue;
        };
        let s = meet(t, other);
        if s.order {
            shared = fence;
        }
        for (n, on) in pairs.iter_mut().zip([s.textures, s.ranges, s.held]) {
            *n += u64::from(on);
        }
        if fence > waited {
            let n = bracketed(t, other, floor);
            if n > 0 {
                latest = fence;
                found[1] += n;
            }
        }
    }
    crate::queues::unordered(queue, pairs);
    if let Some(&(fence, Some(newest))) = flights.last()
        && fence > waited
    {
        let n = untold(t, newest);
        if n > 0 {
            latest = fence;
            found[0] = n;
        }
    }
    if let Some(started) = started {
        record_profile(queue, flights.len(), shared > 0 || latest > 0, started.elapsed());
    }
    (shared, (latest > 0).then_some((latest, found)))
}

/// Whether `ranges` (sorted and joined, of one host copy) meet any of
/// `other`'s.
pub(super) fn ranges_meet(ranges: &[(usize, usize)], other: &[(usize, usize)]) -> bool {
    crate::ranges::intersect_sorted(ranges, other)
}


// CPU time spent inspecting dependencies, not time spent waiting on the GPU.
static DEP_PROFILE: [[std::sync::atomic::AtomicU64; 5]; 2] =
    [const { [const { std::sync::atomic::AtomicU64::new(0) }; 5] }; 2];

fn record_profile(queue: usize, flights: usize, ordering: bool, elapsed: std::time::Duration) {
    let Some([calls, inspected, ordered, total, peak]) = DEP_PROFILE.get(queue) else { return };
    let ns = elapsed.as_nanos().min(u64::MAX as u128) as u64;
    calls.fetch_add(1, Ordering::Relaxed);
    inspected.fetch_add(flights as u64, Ordering::Relaxed);
    ordered.fetch_add(u64::from(ordering), Ordering::Relaxed);
    total.fetch_add(ns, Ordering::Relaxed);
    peak.fetch_max(ns, Ordering::Relaxed);
}

pub(super) fn profile_line() {
    for (queue, counters) in DEP_PROFILE.iter().enumerate() {
        let [calls, inspected, ordered, total, peak] = counters.each_ref().map(|c| c.swap(0, Ordering::Relaxed));
        if calls != 0 {
            tracing::debug!(queue, calls, inspected, ordering_candidates = ordered,
                cpu_total_ms = total as f64 / 1e6, cpu_peak_ms = peak as f64 / 1e6,
                "GPU queue dependency analysis");
        }
    }
}
