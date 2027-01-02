//! The text of a command in its permission.
//!
//! The permission is the only guard of a command on the machine of the
//! owner. So its text holds the whole call, and nothing in the call can
//! hide: each argument is one quoted line, and each character that does
//! not show is an escape, such as `\u202e`. The text follows `argv::text`
//! of `littleguy-core`. The bridge does not depend on that crate, because
//! it runs where the editor runs.

use std::fmt::Write as _;

use crate::text::clip;

/// The longest command line in the title of a permission, in characters.
const MAX_TITLE_CHARS: usize = 200;

/// Whether `c` draws nothing, but the standard library says that it shows.
///
/// These are the letters among the characters that draw nothing, such as
/// the Hangul fillers, and the Braille blank.
const fn is_blank(c: char) -> bool {
    matches!(
        c,
        '\u{115F}'..='\u{1160}' | '\u{17B4}'..='\u{17B5}' | '\u{2800}' | '\u{3164}' | '\u{FFA0}'
    )
}

/// Whether `c` must be an escape: it draws nothing, moves the text around
/// it, or joins the character before it.
fn hides(c: char) -> bool {
    // `escape_debug` also escapes the three characters that show.
    is_blank(c) || (!matches!(c, '\'' | '"' | '\\') && c.escape_debug().nth(1).is_some())
}

/// `word` as a JSON string with each character that `hides` escaped. So
/// the text is one line, and two words never look the same.
fn quoted(word: &str) -> String {
    let mut out = String::from("\"");
    for c in word.chars() {
        match c {
            '"' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if hides(c) => {
                for unit in c.encode_utf16(&mut [0; 2]) {
                    let _ = write!(out, "\\u{unit:04x}");
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// `word` as the title shows it. A plain word, such as `--quiet`, needs no
/// quotes. No backtick stays, because it would end the code span.
fn short(word: &str) -> String {
    let odd = |c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '\\' | '`') || hides(c);
    if word.is_empty() || word.contains(odd) {
        quoted(word).replace('`', "\\u0060")
    } else {
        word.to_owned()
    }
}

/// The command line as one short title. [`whole`] has the rest.
#[must_use]
pub fn title(command: &str, args: &[String]) -> String {
    let line = std::iter::once(command)
        .chain(args.iter().map(String::as_str))
        .map(short)
        .collect::<Vec<_>>()
        .join(" ");
    format!("Run `{}`", clip(&line, MAX_TITLE_CHARS))
}

/// The whole call as markdown: the program, then each argument, with one
/// quoted word on each line of a code block.
///
/// Each line starts with a quote, so no line can end the block.
#[must_use]
pub fn whole(command: &str, args: &[String]) -> String {
    let mut out = String::from("```json\n");
    for word in std::iter::once(command).chain(args.iter().map(String::as_str)) {
        out.push_str(&quoted(word));
        out.push('\n');
    }
    out.push_str("```");
    out
}

#[cfg(test)]
mod tests;
