//! Per-thread shader lowering modes.
use std::{cell::Cell, thread::LocalKey};

pub(super) fn scoped<R>(key: &'static LocalKey<Cell<bool>>, value: bool, f: impl FnOnce() -> R) -> R {
    struct Restore(&'static LocalKey<Cell<bool>>, bool);
    impl Drop for Restore {
        fn drop(&mut self) { self.0.set(self.1); }
    }
    let _restore = Restore(key, key.replace(value));
    f()
}

/// The widest wave the host GPU runs (0: not known – no host-specific forms); see
/// [`set_host_max_wave`].
static HOST_MAX_WAVE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

#[cfg(test)]
thread_local! {
    /// For tests on this thread: [`host_uses_wave32`] as if the host's widest wave were 32
    /// lanes (`Some(true)`) or 64 (`Some(false)`), whatever [`set_host_max_wave`] said.
    pub(in crate::emit) static TEST_HOST_WAVE32: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// The host GPU's `WaveLaneCountMax`: 32 lets console wave64 compute programs whose cross-lane
/// code stays inside 32-lane halves run in waves of 32 instead of being refused.
pub fn set_host_max_wave(lanes: u32) {
    HOST_MAX_WAVE.store(lanes, std::sync::atomic::Ordering::Relaxed);
}

thread_local! {
    /// See [`take_needs`].
    pub(super) static NEEDS: std::cell::RefCell<Vec<usize>> = const { std::cell::RefCell::new(Vec::new()) };
    /// See [`with_console_branches`].
    pub(super) static CONSOLE_BRANCHES: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// See [`with_local_waves`].
    pub(super) static LOCAL_WAVES: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// See [`with_idle_lds_reads`].
    pub(super) static IDLE_LDS_READS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// See [`with_local_waves_any`].
    pub(super) static LOCAL_ANY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// See [`with_made`].
    pub(super) static MADE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Runs `f` with console wave64 programs on 32-lane hosts lowered with their first-lane
/// reads of values made of scalars alone given as what the scalars make ([`crate::emit::made`]):
/// no wave operation and no exchange between the two host waves for those. Exact; asked for
/// per program (`crate::emit::by_hash`), so that every other program's translation stays as it is.
pub(in crate::emit) fn with_made<R>(f: impl FnOnce() -> R) -> R {
    scoped(&MADE, true, f)
}

/// Whether [`with_made`] holds on this thread.
pub(in crate::emit) fn made_on() -> bool {
    MADE.get()
}

/// Runs `f` with the lowering of a program taken as the console runs it
/// ([`crate::emit::by_hash::Rule::ConsoleBranches`]): a console wave as two host waves that exchange,
/// with the rules that keep the exchanges (two group barriers each) to the values that do
/// depend on the other half. Those rules are only on here, so every other program is lowered
/// as before.
pub(in crate::emit) fn with_console_branches<R>(f: impl FnOnce() -> R) -> R {
    scoped(&CONSOLE_BRANCHES, true, f)
}

/// As [`with_local_waves`], with every other use of a lane mask as a number
/// and every lane read and write taken per host wave too: the program runs
/// as it would on a console of 32-lane waves, lanes numbered 0..31 or
/// 32..63 by half. Right for code that only relies on what HLSL's wave
/// operations promise; a program that takes one wave to be its whole
/// thread group gets per-half results. The last resort for programs that
/// do not translate otherwise.
pub(in crate::emit) fn with_local_waves_any<R>(f: impl FnOnce() -> R) -> R {
    scoped(&LOCAL_ANY, true, || with_local_waves(f))
}

/// Runs `f` with (`on`) the LDS reads of lanes outside EXEC kept inside the group's memory:
/// such a lane reads dword 0, where it otherwise reads at whatever its address register
/// holds (the result is dropped either way; `Lower::ds`). For the programs
/// [`crate::emit::by_hash::idle_lds_reads`] names, so that every other program is lowered as
/// before.
pub(in crate::emit) fn with_idle_lds_reads<R>(on: bool, f: impl FnOnce() -> R) -> R {
    scoped(&IDLE_LDS_READS, on, f)
}

/// Runs `f` with console wave64 programs on 32-lane hosts lowered with each
/// host wave as a wave of its own ("local"): no exchange between the two
/// halves of a console wave, so no barriers and no need for every lane to
/// reach the code. What HLSL's wave operations promise holds for any
/// division of the threads into waves, and the idiom the title's compute
/// programs use them for does not care which wave a thread is in: count or
/// sum over the wave, the first lane reserves that many slots with an atomic
/// add, every lane takes the base (`WaveReadLaneFirst`) plus its prefix.
/// Each lane still gets a slot of its own; only the order differs.
/// Only that idiom's operations are lowered this way: a lane mask read as
/// a number by anything but a bit count, a first-set-bit or `v_mbcnt`, and
/// lane reads and writes outside whole-wave sections, stop the translation.
/// shortcut: where a count or sum goes is not checked. A program that uses
/// a wave-wide result as data for the whole console wave (a tile's maximum,
/// say, with one wave per thread group) gets its half's result. It is used
/// only for programs that do not translate otherwise.
pub(in crate::emit) fn with_local_waves<R>(f: impl FnOnce() -> R) -> R {
    scoped(&LOCAL_WAVES, true, f)
}

/// The refusal of a descriptor load that no instruction uses.
pub(in crate::emit) const ONLY_DATA: &str = "a descriptor read only as data";

thread_local! {
    /// See [`with_measured_descriptors`].
    pub(super) static MEASURED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Runs `f` with eight-dword descriptor loads no instruction uses taken for 2D images
/// whose size the program reads (Trexies/VIwork c62ce6f6, 5b18c7ed: the title's
/// PS_PuddleDetect programs). Only for programs refused otherwise: a refused load is
/// harmless where nothing needs its dwords, and those programs must keep translating as
/// they did.
pub(in crate::emit) fn with_measured_descriptors<R>(f: impl FnOnce() -> R) -> R {
    scoped(&MEASURED, true, f)
}

thread_local! {
    /// See [`with_lane_pairs`].
    pub(super) static LANE_PAIRS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// See [`with_quad_mask`].
    pub(super) static QUAD_MASK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Runs `f` with pixel programs lowered as their quad mask variant
/// ([`crate::emit::translate_quad_masked`]): the program begins by killing the pixel
/// whose bit of the [`crate::emit::shader::USER_QUAD_MASK`] dword is clear, reads
/// `SV_Position` for it (declared if the program does not), and is not
/// depth-tested before it runs (a killed pixel must not write depth or
/// stencil). Every other translation is as before.
pub(in crate::emit) fn with_quad_mask<R>(f: impl FnOnce() -> R) -> R {
    scoped(&QUAD_MASK, true, f)
}

/// Runs `f` with console wave64 compute programs lowered as for a host of 64-lane waves and
/// then rewritten so that every host thread carries console lanes `n` and `n + 32`
/// ([`crate::emit::shader::Shader::pair_lanes`]): a host wave of 32 then is a whole console wave.
/// For the program as the console runs it (every branch on a lane mask taken by the wave,
/// [`crate::structure::structure_wide`]); other programs are refused by the rewrite.
pub(in crate::emit) fn with_lane_pairs<R>(f: impl FnOnce() -> R) -> R {
    scoped(&LANE_PAIRS, true, f)
}

/// Whether lowering uses the forms for an adapter limited to 32 lanes.
pub fn host_uses_wave32() -> bool {
    // (lane pairs: lowered for waves of 64, which the pairing then makes of the host's)
    if LANE_PAIRS.get() {
        return false;
    }
    #[cfg(test)]
    if let Some(wave32) = TEST_HOST_WAVE32.get() {
        return wave32;
    }
    HOST_MAX_WAVE.load(std::sync::atomic::Ordering::Relaxed) == 32
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lowering_modes_restore_after_nested_unwind() {
        for flag in [&MADE,&CONSOLE_BRANCHES,&LOCAL_WAVES,&LOCAL_ANY,&MEASURED,&IDLE_LDS_READS,&LANE_PAIRS,&QUAD_MASK] {
            assert!(!flag.get());
            let result=std::panic::catch_unwind(|| scoped(flag,true,|| {
                assert!(flag.get());
                scoped(flag,false,|| { assert!(!flag.get()); panic!("test unwind"); });
            }));
            assert!(result.is_err());
            assert!(!flag.get());
        }
        let result=std::panic::catch_unwind(|| with_local_waves_any(|| panic!("nested unwind")));
        assert!(result.is_err());
        assert!(!LOCAL_WAVES.get());
        assert!(!LOCAL_ANY.get());
    }

    #[test]
    fn lowering_modes_restore_previous_value_on_success() {
        assert!(!IDLE_LDS_READS.get());
        with_idle_lds_reads(true, || {
            assert!(IDLE_LDS_READS.get());
            with_idle_lds_reads(false, || assert!(!IDLE_LDS_READS.get()));
            assert!(IDLE_LDS_READS.get());
        });
        assert!(!IDLE_LDS_READS.get());
    }
}
