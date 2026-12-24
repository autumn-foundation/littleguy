//! The path kernel of a provider call (ADR `calls-through-a-grant`): whether
//! a path stays under the base URL that it is added to.
//!
//! A call names an integration and a path. The path goes after a base URL,
//! such as `<remote>/grant/proxy/<integration>`. A URL parser then resolves
//! each dot segment, so `/../google/x` names another integration. The
//! owner gave the caller one integration, so such a path is refused.
//!
//! The parser is the one of the WHATWG URL standard. These facts bind the
//! kernel:
//!
//! - A dot is `.` or `%2e`, in any case. A dot segment is one or two dots.
//! - A segment starts after `/` or `\`, and ends at `/`, `\`, `?`, `#` or
//!   the end.
//! - The parser drops a tab and a line break, and it cuts white space at the
//!   end. So the kernel refuses each control byte and each space.
//! - The first `?` or `#` ends the path. A dot segment after it is text.
//!
//! `formal/verus/src/provider_path.rs` proves that the kernel is exactly that
//! reading. Each body between the mirror markers matches the proof.

/// Whether a segment ends before the byte `b`.
const fn is_end_byte(b: u8) -> bool {
    // mirror-begin is_end_byte
    b == 47 || b == 92 || b == 63 || b == 35
    // mirror-end is_end_byte
}

/// Whether a segment of `p` ends at `i`.
const fn ends_at(p: &[u8], i: usize) -> bool {
    // mirror-begin ends_at
    i == p.len() || (i < p.len() && is_end_byte(p[i]))
    // mirror-end ends_at
}

/// Whether a segment of `p` starts at `i`, for `i` inside the path.
const fn starts_at(p: &[u8], i: usize) -> bool {
    // mirror-begin starts_at
    i == 0 || (i <= p.len() && (p[i - 1] == 47 || p[i - 1] == 92))
    // mirror-end starts_at
}

/// The bytes that the dot at `i` takes: 1 for `.`, 3 for `%2e`, and 0 when
/// no dot is there.
const fn dot_len(p: &[u8], i: usize) -> usize {
    // mirror-begin dot_len
    if i >= p.len() {
        0
    } else if p[i] == 46 {
        1
    } else if p.len() - i >= 3
        && p[i] == 37
        && p[i + 1] == 50
        && (p[i + 2] == 69 || p[i + 2] == 101)
    {
        3
    } else {
        0
    }
    // mirror-end dot_len
}

/// Whether the segment at `i` is one dot or two dots.
const fn is_dot_segment(p: &[u8], i: usize) -> bool {
    // mirror-begin is_dot_segment
    let one = dot_len(p, i);
    if one == 0 {
        return false;
    }
    let two = dot_len(p, i + one);
    ends_at(p, i + one) || (two > 0 && ends_at(p, i + one + two))
    // mirror-end is_dot_segment
}

/// [`stays`] on the bytes of a path.
#[must_use]
pub const fn stays_bytes(p: &[u8]) -> bool {
    let mut i = 0;
    while i < p.len() {
        // mirror-begin scan
        let b = p[i];
        if b == 63 || b == 35 {
            return true;
        }
        if b <= 32 || (starts_at(p, i) && is_dot_segment(p, i)) {
            return false;
        }
        i += 1;
        // mirror-end scan
    }
    true
}

/// Whether `path` stays under each base URL that it is added to.
#[must_use]
pub const fn stays(path: &str) -> bool {
    stays_bytes(path.as_bytes())
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;
    use url::Url;

    use super::*;

    const BASE: &str = "https://zerg.example.com/grant/proxy/acme";

    /// Whether the URL parser leaves `path` under [`BASE`].
    fn parsed_under_base(path: &str) -> bool {
        Url::parse(&format!("{BASE}{path}"))
            .is_ok_and(|url| url.as_str().starts_with(&format!("{BASE}/")))
    }

    #[test]
    fn a_dot_segment_leaves_in_each_spelling() {
        for path in [
            "/..",
            "/../google/x",
            "/v1/../../google/x",
            "/%2e%2e/google",
            "/%2E./google",
            "/.%2e?q=1",
            "/..#x",
            "/a\\..\\..\\google",
            "/.",
            "/%2e/x",
            "/.\t./google",
            "/a/.. ",
        ] {
            assert!(!stays(path), "{path:?}");
        }
    }

    #[test]
    fn a_dot_in_a_name_or_a_query_stays() {
        for path in [
            "/",
            "/repos/m/lg/compare/v1...v2",
            "/repos/m/lg/contents/.github/ci.yml",
            "/a/..b/b../.../%2e%2e%2e/%2ex",
            "/search?path=/../x&q=a b",
            "/a%2",
            "/a/%",
            "",
        ] {
            assert!(stays(path), "{path:?}");
        }
    }

    proptest! {
        /// The kernel knows no less than the parser that the transport uses.
        #[test]
        fn a_path_that_stays_is_under_its_base_after_the_parse(
            parts in proptest::collection::vec(
                prop_oneof![
                    Just("/"), Just("\\"), Just("."), Just(".."), Just("%2e"), Just("%2E"),
                    Just("%"), Just("2e"), Just("?"), Just("#"), Just("\t"), Just("\n"),
                    Just(" "), Just("a"), Just("é"), Just("google"), Just("%2f"), Just("%5c"),
                ],
                0..12,
            )
        ) {
            let path = format!("/{}", parts.concat());
            if stays(&path) {
                prop_assert!(parsed_under_base(&path), "{path:?} left its base");
            }
        }
    }
}
