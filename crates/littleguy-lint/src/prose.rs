//! The prose of a Markdown text: what a rule about wording reads.
//!
//! [`mask`] blanks code, comments, quotes and front matter. It keeps the
//! length, so a place in the prose is the same place in the text.

use std::ops::Range;
use std::sync::LazyLock;

use regex::Regex;

/// The front matter, with the byte order mark that an editor can put
/// before it, and the comments.
static HIDDEN: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?s)\A\u{feff}?---\r?\n.*?\n---[ \t]*(?:\r?\n|\z)|<!--.*?-->").ok()
});

/// A code span.
static CODE_SPAN: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"`+[^`\n]*`+").ok());

/// The start of a block: a heading, a list item or a table row.
static BLOCK: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^\s*(?:#{1,6}\s|[-*+]\s|\d+[.)]\s|\|)").ok());

/// The end of a sentence.
static STOP: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"[.!?][)\x22*_]*\s+").ok());

/// `text` with front matter, comments, code blocks and quotes blank. A
/// quote in a prompt shows an example.
///
/// The result has the same length in bytes and the same lines.
pub fn without_blocks(text: &str) -> String {
    let mut masked = text.as_bytes().to_vec();
    let mut fence: Option<(u8, usize)> = None;
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        let body = line.trim();
        let mark = body.bytes().next().unwrap_or_default();
        let run = body.bytes().take_while(|byte| *byte == mark).count();
        let is_fence = matches!(mark, b'`' | b'~') && run >= 3;
        let hide = fence.is_some() || is_fence || mark == b'>';
        fence = match fence {
            None if is_fence => Some((mark, run)),
            Some((open, len)) if open == mark && run >= len && run == body.len() => None,
            other => other,
        };
        if hide {
            blank(&mut masked, at..at + line.len(), b' ');
        }
        at += line.len();
    }
    fill(masked, HIDDEN.as_ref(), b' ')
}

/// `text` as [`without_blocks`] gives it, with each code span as `x`, so a
/// sentence keeps its words and loses the words of the code.
pub fn mask(text: &str) -> String {
    fill(without_blocks(text).into_bytes(), CODE_SPAN.as_ref(), b'x')
}

/// Writes `with` over each match of `pattern`.
fn fill(mut bytes: Vec<u8>, pattern: Option<&Regex>, with: u8) -> String {
    let now = String::from_utf8_lossy(&bytes).into_owned();
    for found in pattern
        .into_iter()
        .flat_map(|pattern| pattern.find_iter(&now))
    {
        blank(&mut bytes, found.range(), with);
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Writes `fill` over `range`, and keeps the line ends.
fn blank(bytes: &mut [u8], range: Range<usize>, fill: u8) {
    for byte in bytes.iter_mut().take(range.end).skip(range.start) {
        if *byte != b'\n' {
            *byte = fill;
        }
    }
}

/// The sentences of masked prose, as ranges with no space at either end.
///
/// A list item, a table row, a heading and a blank line each end one.
pub fn sentences(prose: &str) -> Vec<Range<usize>> {
    let mut blocks: Vec<Range<usize>> = Vec::new();
    let mut open = false;
    let mut at = 0;
    for line in prose.split_inclusive('\n') {
        let end = at + line.len();
        let starts = BLOCK.as_ref().is_some_and(|block| block.is_match(line));
        if line.trim().is_empty() {
            open = false;
        } else if let Some(last) = blocks.last_mut().filter(|_| open && !starts) {
            last.end = end;
        } else {
            blocks.push(at..end);
            open = true;
        }
        at = end;
    }
    blocks
        .into_iter()
        .flat_map(|block| split(prose, block))
        .collect()
}

/// The sentences of one block.
fn split(prose: &str, block: Range<usize>) -> Vec<Range<usize>> {
    let text = &prose[block.clone()];
    let mut cuts: Vec<usize> = STOP
        .iter()
        .flat_map(|stop| stop.find_iter(text))
        .map(|found| found.end())
        .collect();
    cuts.push(text.len());
    let mut from = 0;
    let mut found = Vec::new();
    for cut in cuts {
        let part = &text[from..cut];
        let start = block.start + from + (part.len() - part.trim_start().len());
        let end = block.start + from + part.trim_end().len();
        if start < end {
            found.push(start..end);
        }
        from = cut;
    }
    found
}

#[cfg(test)]
mod tests;
