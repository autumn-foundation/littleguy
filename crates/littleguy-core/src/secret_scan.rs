//! The search of bytes for the values of the house keys (ADR
//! `a-key-scan-skips`).
//!
//! A push reads every byte of each file that it changes, once for all the
//! keys. The search looks at the last byte of a window as wide as the
//! shortest value. A table says how far that byte lets the window move: as
//! wide as the window when no value holds the byte. So most bytes of a file
//! are never read (Horspool, for more than one value).
//!
//! `formal/verus/src/secret_scan.rs` proves that a move never passes a
//! value, so the search finds a value exactly when the bytes hold one. Each
//! body between the mirror markers matches the proof, and `verus_mirror`
//! fails when they drift.

/// The length of the shortest value, or the largest number with no value.
const fn width_of(values: &[Vec<u8>]) -> usize {
    // mirror-begin width_start
    let mut width = usize::MAX;
    let mut v = 0;
    // mirror-end width_start
    while v < values.len() {
        // mirror-begin width_step
        if values[v].len() < width {
            width = values[v].len();
        }
        v += 1;
        // mirror-end width_step
    }
    width
}

/// How far each last byte of a window lets the window move. A byte that
/// ends the first `width` bytes of a value gives 0: a value can stand here.
fn skips(values: &[Vec<u8>], width: usize) -> [usize; 256] {
    // mirror-begin skips_start
    let mut skip = [width; 256];
    let mut v = 0;
    // mirror-end skips_start
    while v < values.len() {
        let mut i = 0;
        while i < width {
            // mirror-begin skips_step
            let byte = values[v][i] as usize;
            if width - 1 - i < skip[byte] {
                skip[byte] = width - 1 - i;
            }
            i += 1;
            // mirror-end skips_step
        }
        v += 1;
    }
    skip
}

/// Whether `value` stands in `bytes` at `at`. The caller keeps `at` at or
/// below the length of `bytes`.
const fn stands_at(bytes: &[u8], value: &[u8], at: usize) -> bool {
    // mirror-begin stands_start
    if bytes.len() - at < value.len() {
        return false;
    }
    let mut j = 0;
    // mirror-end stands_start
    while j < value.len() {
        // mirror-begin stands_step
        if bytes[at + j] != value[j] {
            return false;
        }
        j += 1;
        // mirror-end stands_step
    }
    true
}

/// Whether one of `values` stands in `bytes` at `at`.
fn any_at(bytes: &[u8], values: &[Vec<u8>], at: usize) -> bool {
    let mut v = 0;
    while v < values.len() {
        // mirror-begin any_step
        if stands_at(bytes, &values[v], at) {
            return true;
        }
        v += 1;
        // mirror-end any_step
    }
    false
}

/// Whether one of `values` stands in `bytes`. `width` and `skip` are those
/// of [`width_of`] and [`skips`] for `values`, and no value is empty.
fn find(bytes: &[u8], values: &[Vec<u8>], skip: &[usize; 256], width: usize) -> bool {
    let mut at = 0;
    while at < bytes.len() && width <= bytes.len() - at {
        // mirror-begin find_step
        let step = skip[bytes[at + (width - 1)] as usize];
        if step == 0 {
            if any_at(bytes, values, at) {
                return true;
            }
            at += 1;
        } else {
            at += step;
        }
        // mirror-end find_step
    }
    false
}

/// A search for a set of values. It keeps the table of the moves, so a
/// stream builds it once.
#[derive(Clone)]
pub struct Search {
    /// The values, without the empty ones.
    values: Vec<Vec<u8>>,
    /// The length of the shortest value.
    width: usize,
    /// How far each last byte of a window lets the window move.
    skip: [usize; 256],
}

impl std::fmt::Debug for Search {
    /// Shows how many values there are, and never a value: each one is a
    /// house key.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Search")
            .field("values", &self.values.len())
            .finish_non_exhaustive()
    }
}

impl Search {
    /// A search for `values`. An empty value matches nothing.
    pub fn new<T: AsRef<[u8]>>(values: &[T]) -> Self {
        let values: Vec<Vec<u8>> = values
            .iter()
            .map(|value| value.as_ref().to_vec())
            .filter(|value| !value.is_empty())
            .collect();
        let width = width_of(&values);
        let skip = skips(&values, width);
        Self {
            values,
            width,
            skip,
        }
    }

    /// Whether `bytes` hold one of the values.
    #[must_use]
    pub fn finds(&self, bytes: &[u8]) -> bool {
        find(bytes, &self.values, &self.skip, self.width)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// The search before the table: each window against each value.
    fn plain(values: &[Vec<u8>], bytes: &[u8]) -> bool {
        values.iter().any(|value| {
            !value.is_empty()
                && bytes
                    .windows(value.len())
                    .any(|part| part == value.as_slice())
        })
    }

    #[test]
    fn a_value_is_found_at_the_start_in_the_middle_and_at_the_end() {
        let search = Search::new(&["sk-live-0123456789", "zmcp.a.42"]);
        for text in [
            "sk-live-0123456789 then text",
            "text zmcp.a.42 text",
            "a long text that ends with sk-live-0123456789",
            "zmcp.a.42",
        ] {
            assert!(search.finds(text.as_bytes()), "{text}");
        }
        for text in ["", "sk-live-012345678", "zmcp.a.4", "zmcp.a.zmcp.a.4 2"] {
            assert!(!search.finds(text.as_bytes()), "{text}");
        }
    }

    #[test]
    fn no_value_and_an_empty_value_match_nothing() {
        assert!(!Search::new::<&str>(&[]).finds(b"text"));
        assert!(!Search::new(&[""]).finds(b"text"));
        assert!(Search::new(&["", "ex"]).finds(b"text"));
    }

    #[test]
    fn the_debug_text_holds_no_value() {
        let shown = format!("{:?}", Search::new(&["sk-live-0123456789"]));
        assert_eq!(shown, "Search { values: 1, .. }");
    }

    proptest! {
        /// Few letters make near misses and values that overlap.
        #[test]
        fn the_search_answers_as_a_look_at_each_window(
            values in prop::collection::vec(prop::collection::vec(b'a'..=b'c', 0..7), 0..5),
            bytes in prop::collection::vec(b'a'..=b'c', 0..60),
        ) {
            prop_assert_eq!(Search::new(&values).finds(&bytes), plain(&values, &bytes));
        }

        /// Any byte can stand in a value and beside it.
        #[test]
        fn a_value_in_any_bytes_is_found(
            before in prop::collection::vec(any::<u8>(), 0..80),
            value in prop::collection::vec(any::<u8>(), 1..40),
            other in prop::collection::vec(any::<u8>(), 1..12),
            after in prop::collection::vec(any::<u8>(), 0..80),
        ) {
            let bytes = [before.as_slice(), &value, &after].concat();
            prop_assert!(Search::new(&[other, value]).finds(&bytes));
        }
    }
}
