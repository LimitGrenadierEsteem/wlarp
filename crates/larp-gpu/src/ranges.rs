//! Shared half-open range operations for submission and shadow memory.

pub(crate) fn touches<T: Ord + Copy>(ranges: &[(T, T)], from: T, to: T) -> bool {
    if from >= to {
        return false;
    }
    let at = ranges.partition_point(|r| r.1 <= from);
    ranges.get(at).is_some_and(|r| r.0 < to)
}

/// Both inputs are sorted, coalesced, nonempty half-open ranges.
/// Probe the shorter list when sparse; sweep comparable dense lists linearly.
pub(crate) fn intersect_sorted<T: Ord + Copy>(a: &[(T,T)], b: &[(T,T)]) -> bool {
    let (short,long) = if a.len() <= b.len() {(a,b)} else {(b,a)};
    if short.is_empty() { return false; }
    if short.len() < 8 || long.len() / short.len() >= 8 {
        return short.iter().any(|&(from,to)| touches(long,from,to));
    }
    let (mut i,mut j)=(0,0);
    while i < a.len() && j < b.len() {
        let (from,to)=a[i];
        let (other_from,other_to)=b[j];
        if to <= other_from { i+=1; }
        else if other_to <= from { j+=1; }
        else { return true; }
    }
    false
}

pub(crate) fn joined<T: Ord + Copy>(mut ranges: Vec<(T, T)>) -> Vec<(T, T)> {
    ranges.retain(|r| r.0 < r.1);
    ranges.sort_unstable();
    ranges.dedup_by(|next, prev| {
        if next.0 <= prev.1 {
            prev.1 = prev.1.max(next.1);
            true
        } else {
            false
        }
    });
    ranges
}

/// Insert one half-open range into sorted, disjoint ranges, merging adjacent ranges.
pub(crate) fn insert_joined<T: Ord + Copy>(ranges: &mut Vec<(T, T)>, from: T, to: T) {
    if from >= to { return; }
    if let Some(last) = ranges.last_mut() {
        if from > last.1 { ranges.push((from, to)); return; }
        if from >= last.0 { last.1 = last.1.max(to); return; }
    } else { ranges.push((from, to)); return; }
    let first = ranges.partition_point(|r| r.1 < from);
    let end = first + ranges[first..].partition_point(|r| r.0 <= to);
    if first == end {
        ranges.insert(first, (from, to));
    } else {
        let merged = (from.min(ranges[first].0), to.max(ranges[end - 1].1));
        ranges[first] = merged;
        ranges.drain(first + 1..end);
    }
}

pub(crate) fn join_ranges(ranges: &mut Vec<(usize, usize)>, more: impl IntoIterator<Item = (usize, usize)>) {
    ranges.extend(more);
    *ranges = joined(std::mem::take(ranges));
}

pub(crate) fn join_copy_ranges(
    ranges: &mut Vec<(usize, usize, usize)>,
    more: impl IntoIterator<Item = (usize, usize, usize)>,
) {
    ranges.extend(more);
    ranges.retain(|r| r.1 < r.2);
    ranges.sort_unstable();
    ranges.dedup_by(|next, prev| {
        if next.0 == prev.0 && next.1 <= prev.2 {
            prev.2 = prev.2.max(next.2);
            true
        } else {
            false
        }
    });
}

/// Append gaps without cloning or allocating a temporary vector.
/// `skip` must be sorted and coalesced.
pub(crate) fn append_outside(from: usize, to: usize, skip: &[(usize, usize)], out: &mut Vec<(usize, usize)>) {
    if from >= to {
        return;
    }
    let mut at = from;
    let first = skip.partition_point(|r| r.1 <= from);
    for &(a, b) in &skip[first..] {
        if a >= to {
            break;
        }
        if a > at {
            out.push((at, a));
        }
        at = at.max(b);
        if at >= to {
            return;
        }
    }
    if at < to {
        out.push((at, to));
    }
}

pub(crate) fn outside(from: usize, to: usize, skip: Vec<(usize, usize)>) -> Vec<(usize, usize)> {
    let skip = joined(skip);
    let mut out = Vec::new();
    append_outside(from, to, &skip, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intersection_matches_reference_for_sparse_and_dense_inputs() {
        let mut seed=19u64;
        let mut next=||{ seed^=seed<<13;seed^=seed>>7;seed^=seed<<17;(seed%512)as usize };
        for (n,m) in [(0,0),(1,256),(8,8),(64,64),(256,1),(16,128),(128,128)] {
            for _ in 0..100 {
                let a=joined((0..n).map(|_|{let x=next();(x,x+next()%3+1)}).collect());
                let b=joined((0..m).map(|_|{let x=next();(x,x+next()%3+1)}).collect());
                let expected=a.iter().any(|&(x,y)|b.iter().any(|&(u,v)|x<v&&u<y));
                assert_eq!(intersect_sorted(&a,&b),expected);
                assert_eq!(intersect_sorted(&b,&a),expected);
            }
        }
        let a:Vec<_>=(0..64).map(|x|(x*4,x*4+1)).collect();
        let b:Vec<_>=(0..64).map(|x|(x*4+1,x*4+2)).collect();
        assert!(!intersect_sorted(&a,&b));
        assert!(intersect_sorted(&a,&[(252,253)]));
    }

    #[test]
    fn incremental_union_matches_batch_union() {
        let mut state = 43u64;
        let mut next = || { state ^= state << 13; state ^= state >> 7; state ^= state << 17; (state % 1024) as usize };
        for _ in 0..32 {
            let mut all = Vec::new();
            let mut incremental = Vec::new();
            for _ in 0..256 {
                let from = next();
                let to = from + next() % 16;
                all.push((from, to));
                insert_joined(&mut incremental, from, to);
                assert_eq!(incremental, joined(all.clone()));
            }
        }
        let mut ranges = vec![(1, 3), (5, 7), (10, 12)];
        insert_joined(&mut ranges, 3, 10);
        assert_eq!(ranges, [(1, 12)]);
    }

    #[test]
    fn joins_in_place_and_preserves_allocation() {
        let mut ranges = Vec::with_capacity(16);
        ranges.extend([(12, 18), (4, 8), (8, 12), (5, 6), (21, 21), (30, 25)]);
        let ptr = ranges.as_ptr();
        join_ranges(&mut ranges, [(18, 20)]);
        assert_eq!(ranges, [(4, 20)]);
        assert_eq!(ptr, ranges.as_ptr());
    }

    #[test]
    fn ownership_is_not_merged_across_copies() {
        let mut ranges = vec![(2, 1, 5), (1, 1, 5), (1, 3, 8)];
        join_copy_ranges(&mut ranges, [(2, 5, 9), (1, 9, 9)]);
        assert_eq!(ranges, [(1, 1, 8), (2, 1, 9)]);
    }

    #[test]
    fn gaps_clip_and_ignore_invalid_ranges() {
        assert_eq!(outside(10, 30, vec![(0, 12), (18, 20), (15, 17), (17, 18), (24, 24), (28, 50), (27, 23)]), [(12, 15), (20, 28)]);
        assert!(outside(20, 10, vec![(0, 30)]).is_empty());
        assert_eq!(outside(0, 8, vec![]), [(0, 8)]);
        assert!(outside(0, 8, vec![(0, 8)]).is_empty());
    }

    #[test]
    fn gaps_match_pointwise_reference() {
        let mut seed = 123456789u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % 64) as usize
        };
        for _ in 0..1024 {
            let skip: Vec<_> = (0..12).map(|_| (next(), next())).collect();
            let (from, to) = (next(), next());
            let got = outside(from, to, skip.clone());
            for x in 0..64 {
                let want = from <= x && x < to && !skip.iter().any(|&(a, b)| a <= x && x < b);
                assert_eq!(got.iter().any(|&(a, b)| a <= x && x < b), want);
            }
        }
    }
}
