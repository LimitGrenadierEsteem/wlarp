//! Opt-in ScriptHookVI bridge. Calls occur only on the verified in-game
//! update thread; no render-thread callbacks or loader-lock teardown.
mod abi;
mod session;
mod monitor;

use std::path::Path;
pub(crate) use abi::Imports;
use larp_loader::{BindReport, LoadedImage};

pub(crate) fn requested() -> bool {
    std::env::var_os("LARP_SCRIPT_HOOK").is_some_and(|v| v == "1")
}

/// Called after initial import binding, before any title thread starts.
pub(crate) fn prepare(exe: &Path, hash: &str, image: &LoadedImage,
    main: &BindReport, dependencies: Imports, dependency_modules: usize) {
    if !requested() {
        tracing::info!("ScriptHookVI: disabled (enable LARP_SCRIPT_HOOK=1 in engine settings)");
        return;
    }
    let Some(report) = abi::Integration::new(image, hash, main, dependencies, dependency_modules) else {
        tracing::warn!("ScriptHookVI: invalid guest identity; disabled");
        return;
    };
    if let Err(e) = session::prepare(exe, report) {
        tracing::warn!("ScriptHookVI: {e:#}; disabled");
    }
}
pub(crate) fn on_game_tick() {
    session::advance(larp_hle::modules::lifecycle::is_ending());
}
pub(crate) fn configured() -> bool { session::configured() }
