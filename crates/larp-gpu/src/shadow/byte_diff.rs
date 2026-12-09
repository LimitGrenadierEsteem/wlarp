//! Byte-exact memory difference detection.

// Fixed-size equality compiles to two SIMD comparisons on Windows x64.
// Only the first or last unequal chunk needs a byte-wise search.
const DIFF_CHUNK: usize = 32;

/// Where `a` and `b` first differ within their common length.
pub(super) fn first_difference(a: &[u8], b: &[u8]) -> Option<usize> {
    let len = a.len().min(b.len());
    let (a_chunks, a_tail) = a[..len].as_chunks::<DIFF_CHUNK>();
    let (b_chunks, b_tail) = b[..len].as_chunks::<DIFF_CHUNK>();
    let (offset, a, b) = match a_chunks.iter().zip(b_chunks).position(|(x, y)| x != y) {
        Some(i) => (i * DIFF_CHUNK, &a_chunks[i][..], &b_chunks[i][..]),
        None => (len - a_tail.len(), a_tail, b_tail),
    };
    a.iter().zip(b).position(|(x, y)| x != y).map(|i| offset + i)
}

/// Where `a` and `b` last differ within their common length.
pub(super) fn last_difference(a: &[u8], b: &[u8]) -> Option<usize> {
    let len = a.len().min(b.len());
    let (a_chunks, a_tail) = a[..len].as_chunks::<DIFF_CHUNK>();
    let (b_chunks, b_tail) = b[..len].as_chunks::<DIFF_CHUNK>();
    if let Some(i) = a_tail.iter().zip(b_tail).rposition(|(x, y)| x != y) {
        return Some(len - a_tail.len() + i);
    }
    let chunk = a_chunks.iter().zip(b_chunks).rposition(|(x, y)| x != y)?;
    a_chunks[chunk]
        .iter()
        .zip(&b_chunks[chunk])
        .rposition(|(x, y)| x != y)
        .map(|i| chunk * DIFF_CHUNK + i)
}

/// The runs of bytes where `now` differs from `was` (of one length), as
/// (offset, bytes) in order: every differing byte is in a run and no equal
/// byte is.
fn visit_changed_runs_scalar(now: &[u8], was: &[u8], mut visit: impl FnMut(usize, usize)) {
    let n = now.len().min(was.len());
    let mut i = 0;
    while i < n {
        // Equal bytes, eight at a time while they last.
        while i + 8 <= n && now[i..i + 8] == was[i..i + 8] {
            i += 8;
        }
        while i < n && now[i] == was[i] {
            i += 1;
        }
        if i >= n {
            break;
        }
        let first = i;
        while i < n && now[i] != was[i] {
            i += 1;
        }
        visit(first, i - first);
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn visit_changed_runs_avx2(now: &[u8], was: &[u8], mut visit: impl FnMut(usize, usize)) {
    use std::arch::x86_64::{__m256i, _mm256_cmpeq_epi8, _mm256_loadu_si256, _mm256_movemask_epi8};

    let n = now.len().min(was.len());
    let mut start = None;
    let mut i = 0;
    while i + 32 <= n {
        // SAFETY: the whole unaligned block lies in both input slices.
        let mask = unsafe {
            let a = _mm256_loadu_si256(now.as_ptr().add(i).cast::<__m256i>());
            let b = _mm256_loadu_si256(was.as_ptr().add(i).cast::<__m256i>());
            !(_mm256_movemask_epi8(_mm256_cmpeq_epi8(a, b)) as u32)
        };
        // Avoid transition enumeration on the common uniform blocks.
        if mask == 0 {
            if let Some(first) = start.take() { visit(first, i - first); }
            i += 32;
            continue;
        }
        if mask == u32::MAX {
            if start.is_none() { start = Some(i); }
            i += 32;
            continue;
        }
        // A change of state at bit 0 closes or extends the preceding run.
        let carry = u32::from(start.is_some());
        let mut edges = mask ^ ((mask << 1) | carry);
        while edges != 0 {
            let at = i + edges.trailing_zeros() as usize;
            if let Some(first) = start.take() { visit(first, at - first); }
            else { start = Some(at); }
            edges &= edges - 1;
        }
        i += 32;
    }
    while i < n {
        if now[i] != was[i] {
            if start.is_none() { start = Some(i); }
        } else if let Some(first) = start.take() { visit(first, i - first); }
        i += 1;
    }
    if let Some(first) = start { visit(first, n - first); }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx512f,avx512bw")]
unsafe fn visit_changed_runs_avx512(now: &[u8], was: &[u8], mut visit: impl FnMut(usize, usize)) {
    use std::arch::x86_64::{_mm512_loadu_si512, _mm512_cmpneq_epi8_mask};

    let n = now.len().min(was.len());
    let mut start = None;
    let mut i = 0;
    while i + 64 <= n {
        // SAFETY: the whole unaligned block lies in both input slices.
        let mask = unsafe {
            let a = _mm512_loadu_si512(now.as_ptr().add(i).cast());
            let b = _mm512_loadu_si512(was.as_ptr().add(i).cast());
            _mm512_cmpneq_epi8_mask(a, b)
        };
        // Avoid transition enumeration on the common uniform blocks.
        if mask == 0 {
            if let Some(first) = start.take() { visit(first, i - first); }
            i += 64;
            continue;
        }
        if mask == u64::MAX {
            if start.is_none() { start = Some(i); }
            i += 64;
            continue;
        }
        // A change of state at bit 0 closes or extends the preceding run.
        let carry = u64::from(start.is_some());
        let mut edges = mask ^ ((mask << 1) | carry);
        while edges != 0 {
            let at = i + edges.trailing_zeros() as usize;
            if let Some(first) = start.take() { visit(first, at - first); }
            else { start = Some(at); }
            edges &= edges - 1;
        }
        i += 64;
    }
    while i < n {
        if now[i] != was[i] {
            if start.is_none() { start = Some(i); }
        } else if let Some(first) = start.take() { visit(first, i - first); }
        i += 1;
    }
    if let Some(first) = start { visit(first, n - first); }
}

pub(super) fn visit_changed_runs(now: &[u8], was: &[u8], visit: impl FnMut(usize, usize)) {
    #[cfg(target_arch = "x86_64")]
    {
        static AVX512: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if now.len().min(was.len()) >= 64 && *AVX512.get_or_init(|| std::env::var("LARP_AVX512_DIFF").is_ok_and(|v| v == "1") && std::arch::is_x86_feature_detected!("avx512f") && std::arch::is_x86_feature_detected!("avx512bw")) {
            // SAFETY: runtime CPU and OS feature detection succeeded.
            return unsafe { visit_changed_runs_avx512(now, was, visit) };
        }
        if now.len().min(was.len()) >= 32 && std::arch::is_x86_feature_detected!("avx2") {
            // SAFETY: runtime AVX2 feature check succeeded above.
            return unsafe { visit_changed_runs_avx2(now, was, visit) };
        }
    }
    visit_changed_runs_scalar(now, was, visit)
}

pub(super) fn changed_runs(now: &[u8], was: &[u8]) -> Vec<(usize, usize)> {
    let mut runs = Vec::new();
    visit_changed_runs(now, was, |a, n| runs.push((a, n)));
    runs
}

#[cfg(test)]
pub(super) fn changed_runs_scalar(now: &[u8], was: &[u8]) -> Vec<(usize, usize)> {
    let mut runs = Vec::new();
    visit_changed_runs_scalar(now, was, |a, n| runs.push((a, n)));
    runs
}


#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn avx512_matches_scalar_on_unaligned_and_unequal_slices() {
        if !std::arch::is_x86_feature_detected!("avx512f") || !std::arch::is_x86_feature_detected!("avx512bw") { return; }
        let mut seed = 0x12345678u32;
        for offset in 0..64 {
            for n in [0,1,31,63,64,65,127,128,129,1023,4097] {
                let mut a = vec![0u8; offset+n+3];
                let mut b = a.clone();
                for density in [0,1,16,64,128,255,256] {
                    for i in 0..n {
                        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                        a[offset+i] = (seed >> 16) as u8;
                        b[offset+i] = a[offset+i] ^ u8::from((seed >> 24) < density);
                    }
                    let a = &a[offset..offset+n];
                    let b = &b[offset..offset+n+3];
                    let mut got = Vec::new();
                    unsafe { visit_changed_runs_avx512(a,b,|at,len| got.push((at,len))); }
                    assert_eq!(got,changed_runs_scalar(a,b));
                }
            }
        }
    }
    #[test]
    fn simd_transitions_across_blocks() {
        for offset in 0..32 {
            for length in [31,32,33,63,64,65,127,128,129,257] {
                let a = vec![0u8; offset + length + 7];
                for pattern in 0..8 {
                    let mut b = a.clone();
                    for i in 0..length {
                        let changed = match pattern {
                            0 => false, 1 => true, 2 => i%2==0, 3 => i%2==1,
                            4 => i%32<3, 5 => i%32>28,
                            6 => (i/32)%2==0, _ => (i*17+3)%23<11,
                        };
                        b[offset+i]=u8::from(changed);
                    }
                    let a=&a[offset..offset+length];
                    let b=&b[offset..offset+length];
                    assert_eq!(changed_runs(a,b),changed_runs_scalar(a,b));
                }
            }
        }
    }
}
