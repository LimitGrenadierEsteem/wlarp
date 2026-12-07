//! Title hooks: resources.
use super::*;

/// `desc_view_pool_free` as it was.
static VIEW_POOL_FREE: AtomicUsize = AtomicUsize::new(0);

/// In place of `desc_view_pool_free(slot)`: the layer is told that the
/// slot is no texture's any more; the slot's record is made to read as no
/// view and the slot is held back from the title's pool until no list in
/// flight can name it, when the function as it was pushes it
/// (`larp_gpu::slotfree`); then the layer is told that the slot holds no
/// view (`larp_gpu::descriptor`). The function's `rax` was its
/// compare-and-exchange's leftover, which no caller reads:
/// `desc_view_free_slot` and `gbuf_release_parts` return nothing, and
/// `desc_view_free_slot_nocheck` leaves `rax` as it came when the view has
/// no slot.
extern "system" fn view_pool_freed(slot: u64) -> u64 {
    larp_hle::view_slot_freeing(slot);
    larp_hle::slotfree::defer(slot);
    larp_hle::view_slot_freed(slot);
    0
}

/// Detours `desc_view_pool_free` in the image at `base`, if it is a build
/// we have it for: a view slot the title frees is told to the layer, which
/// no device call does. Call before the title runs.
pub fn view_pool_free(blake3_hex: &str, base: usize) {
    const WITHOUT: &str = "a freed view slot is found by the sweep of the buffer views picked by index";
    let Some(f) = larp_game::hooks::hooks(blake3_hex).and_then(|h| h.view_pool_free) else {
        tracing::warn!("hook: none for this build (desc_view_pool_free): {WITHOUT}");
        return;
    };
    // SAFETY: the table is for this exact image (its hash), mapped at `base`, and no title
    // code runs yet.
    match unsafe { larp_loader::detour(base + f.rva, f.entry, f.rip_relative, view_pool_freed as *const () as usize, &VIEW_POOL_FREE) } {
        Ok(()) => {
            larp_hle::slotfree::placed(VIEW_POOL_FREE.load(Ordering::Acquire));
            tracing::debug!("hook: desc_view_pool_free at title+{:#x} (freed view slots, held back from the pool)", f.rva);
        }
        Err(e) => tracing::warn!("hook: desc_view_pool_free at title+{:#x} not placed: {e}; {WITHOUT}", f.rva),
    }
}

/// In place of `tex_stream_band_from_thresholds(d2, thresholds, n, scale)`:
/// the title's band (`larp_game::hooks` `Hooks::stream_band` has its
/// rule), less the levels the texture detail asks for
/// (`larp_hle::cardmem::texture_drop`), at least 0.
///
/// The title asks for a texture's levels by band, one mip level a band, 3
/// the finest, from its distance against thresholds four times apart (two
/// times in distance). So every band less k is every streamed texture asked
/// for k levels coarser at every distance: the finest k levels of those
/// near the camera, and as far out as their bands reach. Scaling the
/// thresholds instead (the title's free-memory scale, the view's scale
/// terms) moves the bands outward but leaves the nearest textures whole, and
/// misses paths that build thresholds without that term or shrinks the
/// range of entities streamed at all. The title drops the
/// levels through its own jobs and sets its own views; a texture whose
/// class has fewer levels is capped by the title after this, as before.
extern "system" fn stream_band(d2: f32, thresholds: *const f32, n: u32, scale: f32) -> u32 {
    let x = d2 * scale;
    // With none the title reads nothing (the pointer need not be one).
    let i = if n == 0 {
        0
    } else {
        // SAFETY: the title's `n` thresholds, as the function it replaces
        // reads them.
        let thresholds = unsafe { std::slice::from_raw_parts(thresholds, n as usize) };
        thresholds.iter().position(|&t| t > x).unwrap_or(n as usize)
    };
    let band = 3u32.saturating_sub(i as u32);
    band.saturating_sub(larp_hle::cardmem::texture_drop())
}

/// Replaces the title's band choice of streamed textures in the image at
/// `base` ([`stream_band`]), if it is a build we have it for: the texture
/// detail of the menu then takes effect. Call before the title runs.
pub fn stream_band_choice(blake3_hex: &str, base: usize) {
    const WITHOUT: &str = "the texture detail option does nothing";
    let Some(f) = larp_game::hooks::hooks(blake3_hex).and_then(|h| h.stream_band) else {
        tracing::warn!("hook: none for this build (tex_stream_band_from_thresholds): {WITHOUT}");
        return;
    };
    // SAFETY: the table is for this exact image (its hash), mapped at `base`, its entry compared by
    // the call; the replacement has the function's signature and no title code runs yet.
    match unsafe { larp_loader::replace(base + f.rva, f.entry, stream_band as *const () as usize) } {
        Ok(()) => {
            larp_hle::cardmem::texture_drop_placed();
            tracing::debug!("hook: tex_stream_band_from_thresholds at title+{:#x} replaced (texture detail)", f.rva);
        }
        Err(e) => tracing::warn!("hook: tex_stream_band_from_thresholds at title+{:#x} not replaced: {e}; {WITHOUT}", f.rva),
    }
}
