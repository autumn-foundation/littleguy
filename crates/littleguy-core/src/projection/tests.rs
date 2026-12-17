use proptest::prelude::*;

use super::*;

#[test]
fn a_copy_fits_up_to_its_cap_and_never_past_it() {
    assert!(admit(0, 0));
    assert!(admit(10, 10));
    assert!(!admit(11, 10));
    assert!(admit(9, 10));
}

#[test]
fn a_chunk_holds_at_most_its_size_and_the_last_one_ends_the_rows() {
    assert_eq!(next_end(0, 2_500, CHUNK), 1_000);
    assert_eq!(next_end(2_000, 2_500, CHUNK), 2_500);
    assert_eq!(next_end(0, 1_000, CHUNK), 1_000);
    assert_eq!(
        chunks(2_500, CHUNK),
        vec![0..1_000, 1_000..2_000, 2_000..2_500]
    );
    assert_eq!(chunks(0, CHUNK), Vec::<std::ops::Range<usize>>::new());
    assert_eq!(chunks(3, 0), vec![0..1, 1..2, 2..3]);
}

proptest! {
    /// The chunks cover `0..len` end to end, each row once, and each chunk
    /// holds one row or more and at most `size`.
    #[test]
    fn chunks_cover_each_row_once(len in 0_usize..20_000, size in 1_usize..3_000) {
        let ranges = chunks(len, size);
        let mut next = 0;
        for range in &ranges {
            prop_assert_eq!(range.start, next);
            prop_assert!(range.start < range.end);
            prop_assert!(range.end - range.start <= size);
            next = range.end;
        }
        prop_assert_eq!(next, len);
        prop_assert_eq!(ranges.len(), len.div_ceil(size));
    }

    #[test]
    fn admit_is_exactly_the_cap(len in 0_usize..100_000, cap in 0_usize..100_000) {
        prop_assert_eq!(admit(len, cap), len <= cap);
    }
}
