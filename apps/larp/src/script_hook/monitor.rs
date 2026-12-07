//! Adapter for ScriptHookVI's optional monitor ABI. No guest memory is accessed.
use larp_hle::overlay::{panels, perf};
use std::sync::Mutex;

const OK: i32 = 0;
const INVALID: i32 = 1;
const INTERNAL: i32 = 6;

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Settings {
    size: u32,
    version: u32,
    detail: u32,
    dock: u32,
}
const _: () = assert!(std::mem::size_of::<Settings>() == 16);

struct State {
    detail: u32,
    dock: u32,
    previous: Option<(perf::Size, (bool, bool))>,
}
static STATE: Mutex<State> = Mutex::new(State { detail: 2, dock: 1, previous: None });

fn panel_size(detail: u32) -> perf::Size {
    if detail == 0 { perf::Size::Small } else { perf::Size::Medium }
}
fn corner(right: bool, bottom: bool) -> &'static str {
    match (right, bottom) {
        (false, false) => "top-left",
        (true, false) => "top-right",
        (false, true) => "bottom-left",
        (true, true) => "bottom-right",
    }
}
fn boundary(f: impl FnOnce() -> i32) -> i32 {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or(INTERNAL)
}
pub(super) unsafe extern "C" fn configure(settings: *const Settings, size: u32) -> i32 {
    boundary(|| {
        if settings.is_null() || size < 16 { return INVALID; }
        // SAFETY: the C ABI caller supplies a readable settings record for this synchronous call.
        let s = unsafe { settings.read_unaligned() };
        if s.size != 16 || s.version != 1 || s.detail > 2 || s.dock > 1 { return INVALID; }
        let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
        state.detail = s.detail;
        state.dock = s.dock;
        if state.previous.is_some() {
            panels::set("panel_corner", corner(s.dock == 1, false));
            perf::set_size(panel_size(s.detail));
        }
        OK
    })
}
pub(super) unsafe extern "C" fn control(enabled: u32) -> i32 {
    boundary(|| {
        if enabled > 1 { return INVALID; }
        let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
        if enabled == 1 {
            if state.previous.is_none() { state.previous = Some((perf::size(), panels::sides())); }
            panels::set("panel_corner", corner(state.dock == 1, false));
            perf::set_size(panel_size(state.detail));
            tracing::info!(detail=state.detail,dock=state.dock,"ScriptHookVI: native performance overlay enabled");
        } else if let Some((size, (right, bottom))) = state.previous.take() {
            panels::set("panel_corner", corner(right, bottom));
            perf::set_size(size);
            tracing::info!("ScriptHookVI: native performance overlay restored");
        }
        OK
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn invalid_records_are_rejected() {
        assert_eq!(unsafe { configure(std::ptr::null(), 16) }, INVALID);
        let s=Settings{size:16,version:1,detail:3,dock:1};
        assert_eq!(unsafe { configure(&s,16) }, INVALID);
        assert_eq!(unsafe { configure(&s,8) }, INVALID);
        assert_eq!(unsafe { control(2) }, INVALID);
    }
    #[test]
    fn native_detail_mapping() {
        assert_eq!(panel_size(0),perf::Size::Small);
        assert_eq!(panel_size(1),perf::Size::Medium);
        assert_eq!(panel_size(2),perf::Size::Medium);
        assert_eq!(corner(true,true),"bottom-right");
    }
}
