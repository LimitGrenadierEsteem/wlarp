//! Hooks in the title's own code, placed before it runs: the table for
//! the build is `larp_game::hooks`, the detours are the loader's, and
//! what a hook learns goes to the graphics side.

use std::sync::atomic::{AtomicUsize, Ordering};

/// Patches the title's constant buffer uploads in the image at `base` to
/// allocate on 256 bytes of the transient pool, if it is a build we have
/// them for (`larp_game::hooks::Hooks::constant_alignments`): a table's
/// constant view in the fed graphics heap is then on 256 bytes of its card
/// buffer, and bound where it is with no copy where no heap view reads it
/// (`larp_gpu`'s `draw::table_constants`). Without them such a view is
/// copied into the list's scratch memory there, as any view off 256 bytes
/// is. Call before the title runs.
pub fn constant_uploads(blake3_hex: &str, base: usize) {
    let Some(hooks) = larp_game::hooks::hooks(blake3_hex).filter(|h| !h.constant_alignments.is_empty()) else {
        tracing::warn!("hook: none for this build (constant buffer uploads): tables' constant views are copied");
        return;
    };
    let placed = hooks
        .constant_alignments
        .iter()
        // SAFETY: the table is for this exact image (its hash), mapped at
        // `base`, and no title code runs yet; `mov r8d, 10h` becomes
        // `mov r8d, 100h`.
        .filter(|&&rva| match unsafe {
            larp_loader::patch(base + rva, &[0x41, 0xB8, 0x10, 0, 0, 0], &[0x41, 0xB8, 0, 1, 0, 0])
        } {
            Ok(()) => true,
            Err(e) => {
                tracing::warn!("hook: constant alignment at title+{rva:#x} not patched: {e}");
                false
            }
        })
        .count();
    tracing::debug!(
        "hook: {placed} of {} constant buffer uploads allocate on 256 bytes of the transient pool (bound in place)",
        hooks.constant_alignments.len()
    );
}

mod audio;
pub(crate) use audio::*;
mod display;
pub(crate) use display::*;
mod capacity;
pub(crate) use capacity::*;
mod streaming;
pub(crate) use streaming::*;
mod frame;
pub(crate) use frame::*;
mod descriptors;
pub(crate) use descriptors::*;
mod write_combined;
pub(crate) use write_combined::*;
mod upscaler;
pub(crate) use upscaler::*;
mod bvh;
pub(crate) use bvh::*;
mod resources;
pub(crate) use resources::*;
mod settings;
pub(crate) use settings::*;
mod camera;
pub(crate) use camera::*;
#[cfg(feature = "diagnostics")]
mod mip_diagnostics;
#[cfg(feature = "diagnostics")]
pub(crate) use mip_diagnostics::*;
mod video;
pub(crate) use video::*;
#[cfg(feature = "diagnostics")]
mod speech;
#[cfg(feature = "diagnostics")]
pub(crate) use speech::*;
