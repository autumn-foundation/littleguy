//! The clock line at the head of a message (littleguy ADR 0065).
//!
//! The daemon writes the line, and the pages and the offline model read a
//! message without it. So the mark lives here, where both crates see it.

/// The head of a clock line.
pub const CLOCK_MARK: &str = "[littleguy clock]";

/// `text` without the clock line at its head. Only the first line can be
/// a clock line, so a person who writes one later keeps it.
#[must_use]
pub fn unstamped(text: &str) -> &str {
    text.strip_prefix(CLOCK_MARK).map_or(text, |rest| {
        rest.split_once('\n').map_or("", |(_, body)| body)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_with_no_clock_line_stays_as_it_is() {
        assert_eq!(unstamped("hello"), "hello");
        assert_eq!(unstamped(""), "");
        assert_eq!(
            unstamped("hi\n[littleguy clock] Monday"),
            "hi\n[littleguy clock] Monday"
        );
    }

    #[test]
    fn a_clock_line_comes_off_whole() {
        assert_eq!(
            unstamped("[littleguy clock] Monday 09:00\nhi\nthere"),
            "hi\nthere"
        );
        assert_eq!(unstamped("[littleguy clock] Monday"), "");
    }
}
