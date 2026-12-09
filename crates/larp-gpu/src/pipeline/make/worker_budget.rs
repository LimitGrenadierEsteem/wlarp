//! Conservative adaptive admission for existing pipeline workers.
use super::*;
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
static LIMIT: AtomicU64 = AtomicU64::new(u64::MAX);
static CEILING: AtomicU64 = AtomicU64::new(1);
const GIB: u64 = 1 << 30;

pub(super) fn initialize(ceiling: usize) {
    if std::env::var_os("LARP_ADAPTIVE_PRELOAD").is_some_and(|v| v == "1")
        && std::env::var_os("LARP_PRELOAD_THREADS").is_none()
        && std::env::var_os("LARP_PRELOAD_CPU").is_none()
    {
        CEILING.store(ceiling as u64, Ordering::Relaxed);
        LIMIT.store(ceiling as u64, Ordering::Relaxed);
    }
}
pub(super) fn limit() -> u64 { LIMIT.load(Ordering::Relaxed) }
pub(super) fn enabled() -> bool { limit() != u64::MAX }

fn target(current: u64, ceiling: u64, available: u64, commit: u64, recovery: &mut u32) -> u64 {
    if available < 3 * GIB / 2 || commit < 2 * GIB {
        *recovery = 0;
        (current / 2).max(1)
    } else if available >= 3 * GIB && commit >= 4 * GIB {
        *recovery = recovery.saturating_add(1);
        if *recovery >= 3 {
            *recovery = 0;
            current.saturating_add(1).min(ceiling)
        } else { current }
    } else {
        *recovery = 0;
        current
    }
}
pub(super) fn sample(recovery: &mut u32) -> bool {
    let mut mem = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..unsafe { std::mem::zeroed() }
    };
    if unsafe { GlobalMemoryStatusEx(&mut mem) } == 0 { *recovery = 0; return false; }
    let Some(commit) = SystemCommit::sample() else { *recovery = 0; return false; };
    let current = limit();
    if current == u64::MAX { return false; }
    let next = target(current, CEILING.load(Ordering::Relaxed), mem.ullAvailPhys, commit.headroom(), recovery);
    if next == current { return false; }
    LIMIT.store(next, Ordering::Relaxed);
    tracing::info!(previous = current, workers = next, available_mib = mem.ullAvailPhys >> 20,
        commit_headroom_mib = commit.headroom() >> 20, "pipeline workers: adaptive admission");
    true
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pressure_reduces_admission_and_recovery_is_delayed() {
        let mut stable = 0;
        assert_eq!(target(8,8,GIB,8*GIB,&mut stable),4);
        assert_eq!(target(4,8,8*GIB,GIB,&mut stable),2);
        assert_eq!(target(1,8,0,0,&mut stable),1);
        assert_eq!(target(2,8,4*GIB,5*GIB,&mut stable),2);
        assert_eq!(target(2,8,4*GIB,5*GIB,&mut stable),2);
        assert_eq!(target(2,8,4*GIB,5*GIB,&mut stable),3);
        assert_eq!(target(3,8,2*GIB,5*GIB,&mut stable),3);
        assert_eq!(stable,0);
        for _ in 0..3 { assert_eq!(target(8,8,4*GIB,5*GIB,&mut stable),8); }
    }
}
