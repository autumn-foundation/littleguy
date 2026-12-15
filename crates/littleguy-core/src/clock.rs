//! The clock line at the head of a message (littleguy ADR 0065), and the
//! gate line under it (ADR `a-gate-picks-the-context`).
//!
//! The daemon writes the line, and the pages and the offline model read a
//! message without it. So the mark lives here, where both crates see it.

/// The head of a clock line.
pub const CLOCK_MARK: &str = "[littleguy clock]";

/// `text` without the clock line and the gate line at its head.
///
/// The clock line comes first, then the gate line (ADR
/// `a-gate-picks-the-context`), then the block of a task skill (ADR
/// `a-metaskill-writes-the-skill`). Only those places hold a head, so a
/// person who writes one later keeps it.
#[must_use]
pub fn unstamped(text: &str) -> &str {
    let text = strip_line(text, CLOCK_MARK);
    let text = strip_line(text, crate::gate::GATE_MARK);
    crate::task_skill::strip(text)
}

/// `text` without its first line, when that line starts with `mark`.
fn strip_line<'a>(text: &'a str, mark: &str) -> &'a str {
    text.strip_prefix(mark).map_or(text, |rest| {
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

    #[test]
    fn a_task_skill_block_comes_off_after_the_gate_line() {
        let block = crate::task_skill::block("1. Sort.").unwrap();
        assert_eq!(
            unstamped(&format!(
                "[littleguy clock] Monday\n[littleguy context] Skills: `a`.\n{block}\nhi"
            )),
            "hi"
        );
        assert_eq!(
            unstamped(&format!("[littleguy clock] Monday\n{block}\nhi")),
            "hi"
        );
    }

    #[test]
    fn a_gate_line_comes_off_after_the_clock_line() {
        assert_eq!(
            unstamped("[littleguy clock] Monday\n[littleguy context] Skills: `a`.\nhi"),
            "hi"
        );
        assert_eq!(unstamped("[littleguy context] Skills: `a`.\nhi"), "hi");
        // A gate line before a clock line is not what the daemon writes.
        assert_eq!(
            unstamped("[littleguy context] x\n[littleguy clock] Monday\nhi"),
            "[littleguy clock] Monday\nhi"
        );
    }
}
