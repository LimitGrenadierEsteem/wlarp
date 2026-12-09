//! Exact release range membership and stable-order merging.

use std::{cell::RefCell, collections::HashSet};

type Index = HashSet<(usize, usize)>;
const MAX_RETAINED_CAPACITY: usize = 16384;
thread_local! {
    static INDEX: RefCell<Index> = RefCell::new(Index::new());
}

// Take the index out of TLS before calling user code. Nested merges do
// not borrow the same RefCell and panic unwinding releases the index.
struct RangeIndex(Index);
impl RangeIndex {
    fn take(capacity: usize) -> Self {
        let mut index = INDEX.try_with(|cell| std::mem::take(&mut *cell.borrow_mut())).unwrap_or_default();
        index.reserve(capacity);
        Self(index)
    }
}
impl Drop for RangeIndex {
    fn drop(&mut self) {
        if self.0.capacity() > MAX_RETAINED_CAPACITY { return; }
        self.0.clear();
        let _ = INDEX.try_with(|cell| {
            let mut cached = cell.borrow_mut();
            if cached.capacity() < self.0.capacity() {
                std::mem::swap(&mut *cached, &mut self.0);
            }
        });
    }
}

/// Adds ranges not already present, retaining a borrowed slice when no
/// new range is needed. The callback receives each duplicate in input order.
pub(super) fn merge_release_ranges(
    into: &mut std::borrow::Cow<'_, [(usize, usize)]>,
    ranges: &[(usize, usize)],
    mut duplicate: impl FnMut((usize, usize)),
) {
    // Keep small merges allocation-free. The V10.4 CPU benchmark found
    // hash setup costly at 64+64 and duplicate-only 128+128 entries.
    // This conservative crossover is a heuristic, not a gameplay result.
    if ranges.len() > 8 && into.len().saturating_add(ranges.len()).saturating_mul(ranges.len()) > 32768 {
        let mut seen = RangeIndex::take(into.len().saturating_add(ranges.len()));
        seen.0.extend(into.iter().copied());
        for &range in ranges {
            if seen.0.insert(range) { into.to_mut().push(range); }
            else { duplicate(range); }
        }
        return;
    }
    for &range in ranges {
        if into.contains(&range) {
            duplicate(range);
        } else {
            into.to_mut().push(range);
        }
    }
}

#[cfg(test)]
mod release_range_tests {
    use super::merge_release_ranges;
    use std::borrow::Cow;

    #[test]
    fn duplicate_ranges_keep_the_borrowed_slice() {
        let back = [(4, 8), (12, 16)];
        let closed = [(4, 8), (12, 16)];
        let mut merged = Cow::Borrowed(&back[..]);
        let mut duplicates = Vec::new();

        merge_release_ranges(&mut merged, &closed, |range| duplicates.push(range));

        assert!(matches!(merged, Cow::Borrowed(_)));
        assert_eq!(&*merged, &back);
        assert_eq!(duplicates, closed);
    }

    #[test]
    fn new_ranges_clone_only_when_the_merge_is_needed() {
        let back = [(4, 8), (12, 16)];
        let closed = [(4, 8), (20, 24)];
        let mut merged = Cow::Borrowed(&back[..]);
        let mut duplicates = Vec::new();

        merge_release_ranges(&mut merged, &closed, |range| duplicates.push(range));

        assert!(matches!(merged, Cow::Owned(_)));
        assert_eq!(&*merged, &[(4, 8), (12, 16), (20, 24)]);
        assert_eq!(duplicates, [(4, 8)]);
    }
    #[test]
    fn indexed_merge_matches_linear_reference() {
        for n in [0,1,8,32,128,1024] {
            let back: Vec<_> = (0..n).map(|i| (i*4,i*4+8)).collect();
            let input: Vec<_> = (0..n*2+1).map(|i| {
                let a=(i*17%(n+1))*4;
                (a,a+if i%3==0 {4}else{8})
            }).collect();
            let mut expected=back.clone();
            let mut dup=Vec::new();
            for &r in &input {
                if expected.contains(&r){dup.push(r)}else{expected.push(r)}
            }
            let mut actual=Cow::Borrowed(back.as_slice());
            let mut got=Vec::new();
            merge_release_ranges(&mut actual,&input,|r|got.push(r));
            assert_eq!(&*actual,expected.as_slice());
            assert_eq!(got,dup);
        }
    }
    #[test]
    fn indexed_duplicate_only_keeps_borrowed_storage() {
        let back:Vec<_>=(0..256).map(|i|(i,i+1)).collect();
        let mut actual=Cow::Borrowed(back.as_slice());
        let mut dup=Vec::new();
        merge_release_ranges(&mut actual,&back,|r|dup.push(r));
        assert!(matches!(actual,Cow::Borrowed(_)));
        assert_eq!(dup,back);
    }
    #[test]
    fn nested_indexed_merge_is_reentrant() {
        let back: Vec<_> = (0..256).map(|i| (i,i+1)).collect();
        let mut outer = Cow::Borrowed(back.as_slice());
        let mut called = false;
        merge_release_ranges(&mut outer, &back, |_| {
            if !called {
                called = true;
                let mut nested = Cow::Borrowed(back.as_slice());
                merge_release_ranges(&mut nested, &back, |_| {});
                assert!(matches!(nested,Cow::Borrowed(_)));
            }
        });
        assert!(called);
        assert!(matches!(outer,Cow::Borrowed(_)));
    }

    #[test]
    fn index_reuse_is_empty_and_bounded() {
        let mut index = super::RangeIndex::take(512);
        index.0.insert((1,2));
        let capacity = index.0.capacity();
        drop(index);
        let index = super::RangeIndex::take(512);
        assert!(index.0.is_empty());
        assert!(index.0.capacity() >= capacity);
        drop(index);
        drop(super::RangeIndex::take(super::MAX_RETAINED_CAPACITY * 2));
        super::INDEX.with(|i| assert!(i.borrow().capacity() <= super::MAX_RETAINED_CAPACITY));
    }
}

