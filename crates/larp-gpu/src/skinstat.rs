//! Sparse, allocation-lifetime telemetry for candidate skin-material textures.
//! Records CPU descriptor binding order, not completed GPU writes.
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use windows::Win32::Graphics::Direct3D12::{
    D3D12_RESOURCE_DESC, D3D12_RESOURCE_DIMENSION_TEXTURE2D,
    D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
};

pub(crate) fn candidate(d: &D3D12_RESOURCE_DESC) -> bool {
    d.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D
        && d.Width == 256 && d.Height == 256
        && d.DepthOrArraySize == 1 && d.MipLevels == 1 && d.SampleDesc.Count == 1
        && (23..=25).contains(&d.Format.0)
        && d.Flags.0 & D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS.0 != 0
}

#[derive(Default)]
pub(crate) struct State {
    reads: AtomicU64,
    uavs: AtomicU64,
    reads_before_uav: AtomicU64,
}

impl State {
    fn record_srv(&self) -> (bool, bool) {
        let first = self.reads.fetch_add(1, Relaxed) == 0;
        let first_before = self.uavs.load(Relaxed) == 0
            && self.reads_before_uav.fetch_add(1, Relaxed) == 0;
        (first, first_before)
    }

    fn record_uav(&self) -> bool {
        self.uavs.fetch_add(1, Relaxed) == 0
    }

    pub(crate) fn note(&self, host: usize, title: usize, uav: bool, fed: bool) {
        if uav {
            if self.record_uav() {
                tracing::info!(host = format_args!("{host:#x}"), title = format_args!("{title:#x}"),
                    frame = crate::frame::current(), prior_srvs = self.reads.load(Relaxed), fed,
                    "skin candidate: first recorded UAV binding (not GPU completion)");
            }
        } else {
            let (first, first_before) = self.record_srv();
            if first_before {
                tracing::warn!(host = format_args!("{host:#x}"), title = format_args!("{title:#x}"),
                    frame = crate::frame::current(), fed,
                    "skin candidate: SRV binding before observed UAV; inspect initialization and queue order (not proof of missing GPU writes)");
            } else if first {
                tracing::info!(host = format_args!("{host:#x}"), title = format_args!("{title:#x}"),
                    frame = crate::frame::current(), fed, "skin candidate: first recorded SRV binding");
            }
        }
    }

    pub(crate) fn report(&self, host: usize) {
        let reads = self.reads.load(Relaxed);
        let uavs = self.uavs.load(Relaxed);
        if reads != 0 || uavs != 0 {
            tracing::info!(host = format_args!("{host:#x}"), reads, uavs,
                reads_before_uav = self.reads_before_uav.load(Relaxed),
                "skin candidate: allocation lifetime binding summary");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn skin_binding_state_is_allocation_local() {
        let a = State::default();
        assert_eq!(a.record_srv(), (true, true));
        assert_eq!(a.record_srv(), (false, false));
        assert!(a.record_uav());
        assert!(!a.record_uav());
        assert_eq!(a.record_srv(), (false, false));
        assert_eq!(a.reads_before_uav.load(Relaxed), 2);
        let b = State::default();
        assert!(b.record_uav());
        assert_eq!(b.record_srv(), (true, false));
        assert_eq!(b.reads_before_uav.load(Relaxed), 0);
        assert_eq!(State::default().record_srv(), (true, true));
    }
    #[test]
    fn skin_candidate_shape_is_narrow() {
        use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R10G10B10A2_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC};
        let mut d = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D, Width: 256, Height: 256,
            DepthOrArraySize: 1, MipLevels: 1, Format: DXGI_FORMAT_R10G10B10A2_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, ..Default::default()
        };
        assert!(candidate(&d));
        d.MipLevels = 2; assert!(!candidate(&d));
        d.MipLevels = 1;
        d.Format = DXGI_FORMAT_R8G8B8A8_UNORM; assert!(!candidate(&d));
    }
}