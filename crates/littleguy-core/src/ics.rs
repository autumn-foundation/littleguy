//! The iCalendar kernel (ADR `the-owner-adds-ahead-to-a-calendar`).
//!
//! The Ahead list says what wakes the assistant next. An owner lives by a
//! calendar, so the list also leaves as an iCalendar file (RFC 5545). Two
//! rules of the format bind each line of that file:
//!
//! - **Text.** A text value escapes a backslash, a semicolon, a comma and
//!   a line break (RFC 5545, 3.3.11). A text value holds no other control
//!   character, so each one becomes a space.
//! - **Folding.** A line holds at most [`LINE_OCTETS`] octets. A longer
//!   line breaks into a first part and parts that each start with one
//!   space (RFC 5545, 3.1). A break never cuts a UTF-8 sequence.
//!
//! `formal/verus/src/ics.rs` proves [`cut`] and the walk back that it
//! takes. Each body between the mirror markers matches the proof.
//! `verus_mirror` fails when they drift.

/// The most octets of one line, without its line break.
pub const LINE_OCTETS: usize = 75;

/// The line break of the format.
pub const CRLF: &str = "\r\n";

/// `value` as an iCalendar text value.
#[must_use]
pub fn text(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => out.push_str("\\\\"),
            ';' => out.push_str("\\;"),
            ',' => out.push_str("\\,"),
            // A CRLF pair is one break.
            '\r' if chars.peek() == Some(&'\n') => {}
            '\r' | '\n' => out.push_str("\\n"),
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

/// `line` folded to parts of at most [`LINE_OCTETS`] octets, joined by a
/// line break and one space. The leading space counts toward the limit
/// of its part. The result ends with no line break.
#[must_use]
pub fn fold(line: &str) -> String {
    let bytes = line.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() + bytes.len() / LINE_OCTETS * 3);
    let mut start = 0;
    while start < bytes.len() {
        let limit = if start == 0 {
            LINE_OCTETS
        } else {
            out.extend_from_slice(b"\r\n ");
            LINE_OCTETS - 1
        };
        let end = cut(bytes, start, limit);
        out.extend_from_slice(&bytes[start..end]);
        start = end;
    }
    // Each cut of valid UTF-8 lands on a boundary, so the bytes stay valid.
    String::from_utf8(out)
        .unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned())
}

/// Where the part of `p` that starts at `start` ends: at most `limit`
/// octets on, and never inside a UTF-8 sequence.
///
/// `start` is below the length of `p`, and `limit` is one or more.
#[must_use]
pub const fn cut(p: &[u8], start: usize, limit: usize) -> usize {
    // mirror-begin cut
    if p.len() - start <= limit {
        p.len()
    } else {
        back(p, start, start + limit)
    }
    // mirror-end cut
}

/// The last place at or before `end`, and after `floor`, where no UTF-8
/// sequence goes on. It is `floor + 1` when every byte between is a
/// continuation byte, which valid UTF-8 never holds for four bytes in a
/// row. The recursion is at most `end - floor` deep.
const fn back(p: &[u8], floor: usize, end: usize) -> usize {
    // mirror-begin back
    if end <= floor + 1 || p[end] & 0xC0 != 0x80 {
        end
    } else {
        back(p, floor, end - 1)
    }
    // mirror-end back
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each part of a folded line, without the space of a continuation.
    fn parts(folded: &str) -> Vec<&str> {
        folded
            .split(CRLF)
            .enumerate()
            .map(|(i, part)| if i == 0 { part } else { &part[1..] })
            .collect()
    }

    #[test]
    fn text_escapes_what_the_format_reserves() {
        assert_eq!(text("a\\b;c,d"), "a\\\\b\\;c\\,d");
        assert_eq!(text("one\ntwo\r\nthree\rfour"), "one\\ntwo\\nthree\\nfour");
        assert_eq!(text("tab\there\u{7}"), "tab here ");
        assert_eq!(text("plain: café"), "plain: café");
    }

    #[test]
    fn a_short_line_stays_whole() {
        assert_eq!(fold(""), "");
        let line = "x".repeat(LINE_OCTETS);
        assert_eq!(fold(&line), line);
    }

    #[test]
    fn a_long_line_folds_into_parts_that_fit() {
        let line = "x".repeat(200);
        let folded = fold(&line);
        let lines: Vec<&str> = folded.split(CRLF).collect();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0].len(), LINE_OCTETS);
        assert_eq!(lines[1].len(), LINE_OCTETS);
        assert!(lines[1].starts_with(' '));
        assert_eq!(parts(&folded).concat(), line);
    }

    #[test]
    fn a_fold_never_cuts_a_code_point() {
        // Each of these is 2, 3 and 4 octets, so a cut at 75 falls inside.
        for unit in ["é", "€", "🌟"] {
            let line = format!("SUMMARY:{}", unit.repeat(60));
            let folded = fold(&line);
            for part in folded.split(CRLF) {
                assert!(part.len() <= LINE_OCTETS, "{unit}: {} octets", part.len());
            }
            assert_eq!(parts(&folded).concat(), line, "{unit}");
        }
    }

    #[test]
    fn a_cut_walks_back_to_a_boundary() {
        let p = "ab€".as_bytes();
        // The euro sign is bytes 2, 3 and 4, so a cut at 3 or 4 walks to 2.
        assert_eq!(cut(p, 0, 3), 2);
        assert_eq!(cut(p, 0, 4), 2);
        assert_eq!(cut(p, 0, 5), 5);
        // Bytes that are all continuations end one byte on.
        assert_eq!(cut(&[0x80, 0x80, 0x80, 0x80], 0, 2), 1);
    }
}
