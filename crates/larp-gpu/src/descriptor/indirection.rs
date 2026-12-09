//! Prototype GPU-visible logical-to-physical table for raw-memory copies.
//! This is an immutable diagnostic snapshot, not a replacement shader ABI.
use crate::host::HostList;
use super::host::DynamicLease;

const RECORD_BYTES: usize = 16;

fn enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("LARP_DESCRIPTOR_INDIRECTION_CAPTURE").is_ok_and(|v| v == "1"))
}

// Logical zero and vacant copies resolve to the range's null slot.
// Four little-endian u32 words: physical slot, generation low, generation
// high, resident flag. Generations here identify the memory copy handout,
// not the allocator's lease generation.
fn encode(base: u32, count: u32, shown: &[u64]) -> Option<Vec<u8>> {
    let count = usize::try_from(count).ok()?;
    if count == 0 || shown.len() >= count { return None; }
    base.checked_add(u32::try_from(count - 1).ok()?)?;
    let mut bytes = Vec::with_capacity(count.checked_mul(RECORD_BYTES)?);
    for logical in 0..count {
        let generation = logical.checked_sub(1).and_then(|i| shown.get(i)).copied().unwrap_or(0);
        let resident = generation != 0;
        let physical = if resident { base + logical as u32 } else { base };
        for word in [physical, generation as u32, (generation >> 32) as u32, u32::from(resident)] {
            bytes.extend_from_slice(&word.to_le_bytes());
        }
    }
    Some(bytes)
}

/// Capture once at a list's first raw-memory bind. The upload belongs to
/// the command list; it is never overwritten or globally published.
/// No shader reads this buffer yet: a new root/descriptor ABI must be
/// negotiated before production use.
pub(crate) fn capture(list: &HostList, lease: DynamicLease, shown: &[u64]) {
    if !enabled() { return; }
    let Some(bytes) = encode(lease.first(), lease.count(), shown) else { return; };
    let Some((gpu, data)) = list.scratch(bytes.len() as u64) else {
        tracing::warn!("descriptor indirection capture: upload allocation refused");
        return;
    };
    // SAFETY: scratch provides the requested mapped length for this list.
    // The source is a distinct owned CPU vector.
    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), data, bytes.len()); }
    tracing::info!(gpu = format_args!("{gpu:#x}"), entries = lease.count(),
        bytes = bytes.len(), resident = shown.iter().filter(|&&id| id != 0).count(),
        "descriptor indirection snapshot (unbound prototype)");
}

#[cfg(test)]
mod tests {
    use super::*;
    fn words(bytes: &[u8], index: usize) -> [u32; 4] {
        std::array::from_fn(|i| {
            let offset = index * RECORD_BYTES + i * 4;
            u32::from_le_bytes(bytes[offset..offset+4].try_into().unwrap())
        })
    }
    #[test]
    fn null_and_sparse_copy_generations_encode_exactly() {
        let bytes = encode(100, 5, &[0x12345678_90abcdef, 0, 9]).unwrap();
        assert_eq!(bytes.len(),80);
        assert_eq!(words(&bytes,0),[100,0,0,0]);
        assert_eq!(words(&bytes,1),[101,0x90abcdef,0x12345678,1]);
        assert_eq!(words(&bytes,2),[100,0,0,0]);
        assert_eq!(words(&bytes,3),[103,9,0,1]);
        assert_eq!(words(&bytes,4),[100,0,0,0]);
    }
    #[test]
    fn rejects_invalid_range_and_overflow() {
        assert!(encode(0,0,&[]).is_none());
        assert!(encode(0,2,&[1,2]).is_none());
        assert!(encode(u32::MAX,2,&[]).is_none());
    }
    #[test]
    fn immutable_snapshots_keep_previous_generation() {
        let old = encode(100,2,&[1]).unwrap();
        let new = encode(100,2,&[2]).unwrap();
        assert_eq!(words(&old,1),[101,1,0,1]);
        assert_eq!(words(&new,1),[101,2,0,1]);
    }
}
