//! `grep_files`: find the lines of the workspace that match a pattern
//! (issue #75).
//!
//! `search_notes` ranks the files of the workspace by their words. Code needs the other kind of
//! search: each line that matches, with its path and its line number, as
//! `rg` gives them. The `regex` crate matches in linear time, so no
//! pattern can hang a call, and a size limit keeps a pattern small. It only
//! reads, so a heartbeat tick may call it.

use std::sync::Arc;

use autumn_harvest_agent::{AgentError, FnTool, Tool, ToolContext, ToolEffect};
use littleguy_core::refusal::as_refusal;
use regex::{Regex, RegexBuilder};
use serde_json::{Value, json};

use crate::{refuse, text_field};

/// The most matches that one call returns when it names none. A call
/// names any count, and `more` says when more lines match.
pub const DEFAULT_GREP_MATCHES: usize = 50;

/// The longest pattern, in bytes.
const MAX_PATTERN_BYTES: usize = 1000;

/// The most memory that a compiled pattern may take, in bytes.
const PATTERN_SIZE_LIMIT: usize = 1 << 20;

/// The most bytes of whole lines that one look for any match reads.
const BLOCK_BYTES: usize = 4096;

/// One line that matches.
#[derive(Debug, PartialEq, Eq)]
struct Hit {
    path: String,
    /// The line number, from 1.
    line: usize,
    text: String,
}

/// The pattern of a call.
#[derive(Debug)]
struct Pattern {
    regex: Regex,
    /// Whether a text of many lines without a match has no line with one.
    /// See [`spans_lines`].
    spans: bool,
}

impl Pattern {
    /// `text` split in blocks of whole lines, without each block that
    /// holds no match. Each block comes with the count of the lines before
    /// it.
    ///
    /// Most lines of a search do not match, and one call of the regex costs
    /// far more than the bytes of one line. So one call reads the whole
    /// text first, then one call reads each block. A search reads each byte
    /// three times at most, so it stays linear.
    ///
    /// A carriage return at the end of a line is not part of the line, but
    /// it hides the end of the line from `$`. So a text that holds one
    /// comes whole.
    fn blocks<'t>(&self, text: &'t str) -> impl Iterator<Item = (usize, &'t str)> {
        let whole = !self.spans || text.contains('\r');
        let mut rest = if whole || self.regex.is_match(text) {
            text
        } else {
            ""
        };
        // The lines before `last` are counted, and those of `last` are not
        // until a next block needs them. Most searches stop before that.
        let (mut lines, mut last) = (0, "");
        std::iter::from_fn(move || {
            while !rest.is_empty() {
                lines += newlines(last);
                let end = if whole { rest.len() } else { block_end(rest) };
                (last, rest) = rest.split_at(end);
                if whole || self.regex.is_match(last) {
                    return Some((lines, last));
                }
            }
            None
        })
    }
}

/// The count of the line ends of `text`. A sum of at most 255 bytes fits a
/// `u8`, and the compiler adds bytes 16 at a time.
fn newlines(text: &str) -> usize {
    text.as_bytes()
        .chunks(255)
        .map(|part| usize::from(part.iter().map(|byte| u8::from(*byte == b'\n')).sum::<u8>()))
        .sum()
}

/// The end of the first block of `text`: after the last line that ends
/// within [`BLOCK_BYTES`], or after the first line when that one is longer.
fn block_end(text: &str) -> usize {
    let bytes = text.as_bytes();
    let ends = |byte: &u8| *byte == b'\n';
    if bytes.len() <= BLOCK_BYTES {
        return bytes.len();
    }
    bytes[..BLOCK_BYTES]
        .iter()
        .rposition(ends)
        .or_else(|| bytes.iter().position(ends))
        .map_or(bytes.len(), |at| at + 1)
}

/// Whether each match of `source` in one line is also a match in a text
/// that holds the line.
///
/// It holds when `^` and `$` match at each line, as [`pattern`] then builds
/// them. It does not hold for `\A` and `\z`, which match at the ends
/// of the text only, or for a pattern that sets flags of its own, such as
/// `(?-m)`. The flags `i` and `s` are safe. This reads the source and not
/// its syntax, so it can say no for a pattern where yes is true. Then the
/// search reads line by line.
fn spans_lines(source: &str) -> bool {
    if source.contains(r"\A") || source.contains(r"\z") {
        return false;
    }
    source.split("(?").skip(1).all(|group| {
        group.starts_with('<')
            || group.starts_with("P<")
            || group.trim_start_matches(['i', 's']).starts_with([':', ')'])
    })
}

/// The pattern of a call. `^` and `$` match at each line of a text when a
/// look at many lines is safe. In one line they mean the same either way.
fn pattern(input: &Value) -> Result<Pattern, AgentError> {
    let pattern = text_field(input, "pattern")?;
    if pattern.is_empty() {
        return Err(refuse("the pattern is empty"));
    }
    if pattern.len() > MAX_PATTERN_BYTES {
        return Err(refuse(format!(
            "the pattern is longer than {MAX_PATTERN_BYTES} bytes"
        )));
    }
    let literal = input["literal"].as_bool().unwrap_or(false);
    let source = if literal {
        regex::escape(pattern)
    } else {
        pattern.to_owned()
    };
    let spans = spans_lines(&source);
    let regex = RegexBuilder::new(&source)
        .case_insensitive(input["ignore_case"].as_bool().unwrap_or(false))
        .multi_line(spans)
        .size_limit(PATTERN_SIZE_LIMIT)
        .build()
        .map_err(|error| refuse(format!("`{pattern}` is not a pattern: {error}")))?;
    Ok(Pattern { regex, spans })
}

/// The matching lines of `text`, at most `room` of them, and whether more
/// lines match.
fn hits(path: &str, text: &str, pattern: &Pattern, room: usize) -> (Vec<Hit>, bool) {
    let mut found = Vec::new();
    for (before, block) in pattern.blocks(text) {
        for (index, line) in block.lines().enumerate() {
            if !pattern.regex.is_match(line) {
                continue;
            }
            if found.len() == room {
                return (found, true);
            }
            found.push(Hit {
                path: path.to_owned(),
                line: before + index + 1,
                text: line.to_owned(),
            });
        }
    }
    (found, false)
}

fn grep(input: &Value, ctx: &ToolContext) -> Result<Value, AgentError> {
    let pattern = pattern(input)?;
    let prefix = input["path"].as_str().unwrap_or_default();
    let limit = crate::limit_or(input, DEFAULT_GREP_MATCHES)?;
    let workspace = ctx
        .workspace
        .as_ref()
        .ok_or_else(|| refuse("this agent has no workspace"))?;
    let (found, searched, more) = workspace.with(|files| {
        let mut found = Vec::new();
        let mut searched = 0;
        let mut more = false;
        let mut paths: Vec<_> = files
            .files()
            .iter()
            .filter(|(path, _)| path.starts_with(prefix))
            .collect();
        paths.sort_by(|a, b| a.0.cmp(b.0));
        for (path, file) in paths {
            // A file that is not text has no lines.
            let Ok(text) = std::str::from_utf8(&file.data) else {
                continue;
            };
            searched += 1;
            if found.len() == limit {
                // The room is full: a match here is one more than it shows.
                more = more || hits(path, text, &pattern, 0).1;
                continue;
            }
            let (hits, cut) = hits(path, text, &pattern, limit - found.len());
            found.extend(hits);
            more = more || cut;
        }
        (found, searched, more)
    });
    Ok(json!({
        "pattern": pattern.regex.as_str(),
        "searched": searched,
        "more": more,
        "matches": found.iter().map(|hit| json!({
            "path": hit.path,
            "line": hit.line,
            "text": hit.text,
        })).collect::<Vec<_>>(),
    }))
}

/// The `grep_files` tool over the workspace.
#[must_use]
pub fn grep_files_tool() -> Arc<dyn Tool> {
    FnTool::with_context(
        "grep_files",
        "Find the lines of the files of your workspace that match a pattern, as rg does: \
         each match gives its path, its line number from 1, and the line. Use it to find \
         where code is defined or used. Then read around a match with read_file.",
        json!({
            "type": "object",
            "properties": {
                "pattern": {"type": "string", "description": "A regex in Rust syntax, such as `fn (begin|end)_turn`. With `literal`, plain text."},
                "literal": {"type": "boolean", "description": "Match `pattern` as plain text. Default false."},
                "ignore_case": {"type": "boolean", "description": "Match upper and lower case alike. Default false."},
                "path": {"type": "string", "description": "Keep only the files whose path starts with this, such as `crates/littleguy/src/`."},
                "limit": {"type": "integer", "minimum": 1, "description": "The most matches. Default 50."},
            },
            "required": ["pattern"],
        }),
        |input, ctx| async move { grep(&input, &ctx).map_err(as_refusal) },
    )
    .effect(ToolEffect::ReadOnly)
    .idempotent()
    .uses_workspace()
    .shared()
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn regex(source: &str) -> Pattern {
        pattern(&json!({"pattern": source})).unwrap()
    }

    /// The search before the blocks: it reads each line on its own.
    fn hits_by_line(path: &str, text: &str, regex: &Regex, room: usize) -> (Vec<Hit>, bool) {
        let mut found = Vec::new();
        for (index, line) in text.lines().enumerate() {
            if !regex.is_match(line) {
                continue;
            }
            if found.len() == room {
                return (found, true);
            }
            found.push(Hit {
                path: path.to_owned(),
                line: index + 1,
                text: line.to_owned(),
            });
        }
        (found, false)
    }

    /// Patterns that could match in a line and not in a text that holds the
    /// line, or the other way round.
    const PATTERNS: [&str; 34] = [
        "a",
        "ab",
        "^a",
        "a$",
        "^$",
        "^",
        "$",
        "^a.*b$",
        r"\Aa",
        r"a\z",
        r"\A\z",
        r"\\A",
        r"\ba\b",
        r"\Ba",
        r"a\B",
        r"\b{start}a",
        r"a\b{end}",
        r"\b{start-half}a",
        r"a\b{end-half}",
        r"\s",
        r"a\s+b",
        r"[^b]+a",
        "[^a]{3}",
        "(?s)a.b",
        "(?i)AB",
        "(?i:A)b",
        "(?-m)^a",
        "(?-m)a$",
        "(?-m:^)a|b(?-m:$)",
        "(?R)a$",
        "(?x) ^ a $ # a note",
        "(?<name>a)b|(?P<other>b)$",
        r"a\(?b",
        "é|a.é",
    ];

    /// Lines of few letters, so that the patterns match often, with the
    /// ends that a file can have. The padding moves the lines across the
    /// ends of the blocks.
    fn a_text() -> impl Strategy<Value = String> {
        let line = prop_oneof![
            4 => "[ab ]{0,4}",
            2 => "[abé(\\r]{0,4}",
            1 => Just("-".repeat(BLOCK_BYTES / 3)),
            1 => Just("-".repeat(BLOCK_BYTES + 7)),
        ];
        let end = prop_oneof![6 => Just("\n"), 1 => Just("\r\n")];
        (proptest::collection::vec((line, end), 0..12), any::<bool>()).prop_map(
            |(lines, closed)| {
                let mut text: String = lines
                    .into_iter()
                    .flat_map(|(line, end)| [line, end.to_owned()])
                    .collect();
                if !closed {
                    text.pop();
                }
                text
            },
        )
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(4000))]

        #[test]
        fn the_blocks_lose_no_line_and_add_none(
            text in a_text(),
            source in proptest::sample::select(PATTERNS.as_slice()),
            room in 0_usize..8,
        ) {
            let by_line = hits_by_line("a", &text, &Regex::new(source).unwrap(), room);
            prop_assert_eq!(hits("a", &text, &regex(source), room), by_line);
        }
    }

    #[test]
    fn a_pattern_that_reads_the_ends_of_a_text_reads_line_by_line() {
        for source in [r"\Aa", r"a\z", "(?-m)^a", "(?i-m)^a", "(?R)a$", "(?x) a"] {
            assert!(!spans_lines(source), "{source}");
        }
        for source in [
            "^a$",
            "a(?:b|c)",
            "(?i)a",
            "(?is:a.b)",
            "(?<n>a)",
            "(?P<n>a)",
        ] {
            assert!(spans_lines(source), "{source}");
        }
    }

    #[test]
    fn a_count_of_line_ends_fits_more_than_a_byte() {
        for lines in [0, 1, 254, 255, 256, 1000] {
            assert_eq!(newlines(&"\n".repeat(lines)), lines);
            assert_eq!(newlines(&"é\n-".repeat(lines)), lines);
        }
    }

    #[test]
    fn a_block_ends_after_a_line() {
        let short = "ab\n".repeat(10);
        assert_eq!(block_end(&short), short.len());
        let text = "abc\n".repeat(BLOCK_BYTES);
        assert_eq!(block_end(&text), BLOCK_BYTES);
        let long = format!("{}\nab\n", "é".repeat(BLOCK_BYTES));
        assert_eq!(block_end(&long), BLOCK_BYTES * 2 + 1);
        assert_eq!(block_end(&"é".repeat(BLOCK_BYTES)), BLOCK_BYTES * 2);
    }

    #[test]
    fn hits_give_their_line_from_one_and_stop_at_the_room() {
        let text = "fn a() {}\nlet x = 1;\nfn b() {}\nfn c() {}\n";
        let (found, more) = hits("src/lib.rs", text, &regex("^fn "), 2);
        let lines: Vec<usize> = found.iter().map(|hit| hit.line).collect();
        assert_eq!(lines, [1, 3]);
        assert_eq!(found[1].text, "fn b() {}");
        assert!(more);
        let (found, more) = hits("src/lib.rs", text, &regex("^fn "), 3);
        assert_eq!(found.len(), 3);
        assert!(!more);
    }

    #[test]
    fn a_long_line_comes_whole() {
        let line = "x".repeat(10_000);
        let (found, _) = hits("a.txt", &line, &regex("x"), 1);
        assert_eq!(found[0].text, line);
    }

    #[test]
    fn a_bad_pattern_is_a_tool_error() {
        for input in [
            json!({"pattern": "("}),
            json!({"pattern": ""}),
            json!({"pattern": "x".repeat(MAX_PATTERN_BYTES + 1)}),
            json!({}),
        ] {
            assert!(pattern(&input).is_err(), "{input}");
        }
        let literal = pattern(&json!({"pattern": "a.b(", "literal": true})).unwrap();
        assert!(literal.regex.is_match("a.b("));
        assert!(!literal.regex.is_match("axb("));
        let loose = pattern(&json!({"pattern": "TICK", "ignore_case": true})).unwrap();
        assert!(loose.regex.is_match("tick_log"));
    }
}
