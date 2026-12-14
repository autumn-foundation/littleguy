//! The clone report: runs of tokens that appear more than once in the Rust
//! sources of the workspace.
//!
//! A refactor that merges copies needs a report from a tool, not from an
//! eye. This command is that tool. It reads every `.rs` file under
//! `crates/` and `xtask/`, drops whitespace and comments, and splits the rest
//! into tokens. It hashes each window of `--min-tokens` tokens and groups the
//! windows that hold the same tokens. A class is a set of places that share
//! one maximal run: the run grows while every copy still matches and no
//! other place joins. The report ranks the classes by mass, the token count
//! of the run times the copies beyond the first.
//!
//! The match is exact (a type-1 clone): a renamed variable ends a run. Each
//! item under `#[cfg(test)]` is left out, and so is each file under a `tests/` folder and each `tests.rs` or
//! `*_tests.rs` file, because tests repeat on purpose.
//! The Verus mirrors in `formal/` are left out too: `cargo xtask mirror`
//! keeps them equal to their kernels.
//!
//! The report is evidence, not a verdict. A class is one decision only when
//! its history says so. CI does not run it.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use smop::prelude::*;

/// Arguments of `cargo xtask clones`.
#[derive(Debug, Args)]
pub struct ClonesArgs {
    /// The shortest run of tokens that counts as a clone.
    #[arg(long, default_value_t = 100)]
    pub min_tokens: usize,
    /// How many classes to print, the heaviest first.
    #[arg(long, default_value_t = 30)]
    pub top: usize,
    /// Read only the files whose path holds this text.
    pub filter: Option<String>,
}

/// One token of a source file, with the line where it starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    /// The text of the token.
    pub text: String,
    /// The line of the token, counted from 1.
    pub line: usize,
}

/// Splits Rust source into tokens. It drops whitespace and comments and
/// keeps each identifier, literal and punctuation mark. It leaves out each
/// item under `#[cfg(test)]`.
#[must_use]
pub fn tokenize(source: &str) -> Vec<Token> {
    without_test_items(&lex(source))
}

/// The tokens of `source`, test items and all.
fn lex(source: &str) -> Vec<Token> {
    let bytes = source.as_bytes();
    let mut tokens = Vec::new();
    let mut line = 1;
    let mut at = 0;
    while at < bytes.len() {
        let byte = bytes[at];
        let start = at;
        let start_line = line;
        if byte == b'\n' {
            line += 1;
            at += 1;
            continue;
        }
        if byte.is_ascii_whitespace() {
            at += 1;
            continue;
        }
        if source[at..].starts_with("//") {
            at = source[at..].find('\n').map_or(bytes.len(), |end| at + end);
            continue;
        }
        if source[at..].starts_with("/*") {
            at = skip_block_comment(source, at, &mut line);
            continue;
        }
        at = if byte == b'"' || source[at..].starts_with("b\"") {
            skip_string(bytes, at + usize::from(byte == b'b') + 1, &mut line)
        } else if let Some(end) = raw_string_end(source, at) {
            line += source[at..end].matches('\n').count();
            end
        } else if byte == b'\'' {
            char_or_lifetime_end(bytes, at)
        } else if byte == b'_' || byte.is_ascii_alphanumeric() || !byte.is_ascii() {
            word_end(source, at)
        } else {
            at + 1
        };
        tokens.push(Token {
            text: source[start..at].to_owned(),
            line: start_line,
        });
    }
    tokens
}

/// The attribute that marks an item for tests only.
const CFG_TEST: [&str; 7] = ["#", "[", "cfg", "(", "test", ")", "]"];

/// `tokens` without each item under `#[cfg(test)]`: a test module, a test
/// function, a field or a statement. An item ends at a `;` or `,` outside
/// brackets, or at the brace that closes its body.
fn without_test_items(tokens: &[Token]) -> Vec<Token> {
    let mut kept = Vec::with_capacity(tokens.len());
    let mut at = 0;
    while at < tokens.len() {
        let marked = tokens.len() - at >= CFG_TEST.len()
            && tokens[at..at + CFG_TEST.len()]
                .iter()
                .zip(CFG_TEST)
                .all(|(token, text)| token.text == text);
        if !marked {
            kept.push(tokens[at].clone());
            at += 1;
            continue;
        }
        at += CFG_TEST.len();
        let mut depth = 0_usize;
        while at < tokens.len() {
            match tokens[at].text.as_str() {
                "(" | "[" | "{" => depth += 1,
                ")" | "]" => depth = depth.saturating_sub(1),
                "}" if depth == 0 => break,
                "}" => {
                    depth -= 1;
                    if depth == 0 {
                        at += 1;
                        break;
                    }
                }
                ";" | "," if depth == 0 => {
                    at += 1;
                    break;
                }
                _ => {}
            }
            at += 1;
        }
    }
    kept
}

/// The byte after the block comment that starts at `at`. Block comments
/// nest in Rust.
fn skip_block_comment(source: &str, mut at: usize, line: &mut usize) -> usize {
    let mut depth = 0_usize;
    while at < source.len() {
        let rest = &source[at..];
        if rest.starts_with("/*") {
            depth += 1;
            at += 2;
        } else if rest.starts_with("*/") {
            depth -= 1;
            at += 2;
            if depth == 0 {
                return at;
            }
        } else {
            if rest.starts_with('\n') {
                *line += 1;
            }
            at += rest.chars().next().map_or(1, char::len_utf8);
        }
    }
    at
}

/// The byte after the closing quote of a string whose body starts at `at`.
const fn skip_string(bytes: &[u8], mut at: usize, line: &mut usize) -> usize {
    while at < bytes.len() {
        match bytes[at] {
            b'\\' => {
                // An escaped newline still ends a line.
                if at + 1 < bytes.len() && bytes[at + 1] == b'\n' {
                    *line += 1;
                }
                at += 2;
            }
            b'"' => return at + 1,
            b'\n' => {
                *line += 1;
                at += 1;
            }
            _ => at += 1,
        }
    }
    bytes.len()
}

/// The byte after a raw string such as `r#"..."#` or `br"..."` that starts
/// at `at`, or `None` when no raw string starts there.
fn raw_string_end(source: &str, at: usize) -> Option<usize> {
    let rest = &source[at..];
    let after_prefix = rest.strip_prefix("br").or_else(|| rest.strip_prefix('r'))?;
    let hashes = after_prefix.len() - after_prefix.trim_start_matches('#').len();
    let body = after_prefix[hashes..].strip_prefix('"')?;
    let close = format!("\"{}", "#".repeat(hashes));
    let end = body.find(&close)?;
    Some(source.len() - body.len() + end + close.len())
}

/// The byte after a char literal or a lifetime that starts at `at`.
fn char_or_lifetime_end(bytes: &[u8], at: usize) -> usize {
    let mut end = at + 1;
    if bytes.get(end) == Some(&b'\\') {
        end += 2;
        // A `\u{..}` escape runs to its closing brace.
        if bytes.get(end - 1) == Some(&b'u') && bytes.get(end) == Some(&b'{') {
            while end < bytes.len() && bytes[end] != b'}' && bytes[end] != b'\n' {
                end += 1;
            }
            end += 1;
        } else if bytes.get(end - 1) == Some(&b'x') {
            // A `\x7f` escape holds two hex digits.
            end += 2;
        }
    } else {
        end += 1;
        while end < bytes.len() && bytes[end] >= 0x80 && bytes[end] < 0xC0 {
            end += 1;
        }
    }
    if bytes.get(end) == Some(&b'\'') {
        return end + 1;
    }
    // A lifetime: a quote and a word.
    let mut end = at + 1;
    while end < bytes.len() && (bytes[end] == b'_' || bytes[end].is_ascii_alphanumeric()) {
        end += 1;
    }
    end
}

/// The byte after the word or number that starts at `at`.
///
/// Any char past ASCII that is not whitespace continues a word, so a
/// combining mark stays in its identifier. A word always holds at least
/// its first char, so each step of the lexer moves on.
fn word_end(source: &str, at: usize) -> usize {
    let word = |c: char| c == '_' || c.is_alphanumeric() || (!c.is_ascii() && !c.is_whitespace());
    let first = source[at..].chars().next().map_or(1, char::len_utf8);
    source[at + first..]
        .char_indices()
        .find(|&(_, c)| !word(c))
        .map_or(source.len(), |(end, _)| at + first + end)
}

/// One copy of a clone class: a span of lines in one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    /// The file, relative to the root that the detector read.
    pub file: PathBuf,
    /// The first line of the copy.
    pub first: usize,
    /// The last line of the copy.
    pub last: usize,
}

/// A set of places that share one maximal run of tokens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Class {
    /// How many tokens the run holds.
    pub tokens: usize,
    /// Each copy, in the order of the files.
    pub places: Vec<Place>,
}

impl Class {
    /// The duplicated mass: the tokens of the copies beyond the first.
    #[must_use]
    pub const fn mass(&self) -> usize {
        self.tokens * self.places.len().saturating_sub(1)
    }
}

/// The marker of a window that matches no other window.
const ALONE: usize = usize::MAX;

/// Finds every clone class of at least `min_tokens` tokens in `files`, the
/// heaviest first. A window never crosses from one file into the next.
#[must_use]
pub fn detect(files: &[(PathBuf, Vec<Token>)], min_tokens: usize) -> Vec<Class> {
    let min_tokens = min_tokens.max(1);
    let mut ids: HashMap<&str, u32> = HashMap::new();
    let mut stream: Vec<u32> = Vec::new();
    // The file and the token index of each window start.
    let mut origin: Vec<(usize, usize)> = Vec::new();
    // The window starts, as indexes into `stream`.
    let mut starts: Vec<usize> = Vec::new();
    for (file, (_, tokens)) in files.iter().enumerate() {
        let base = stream.len();
        for token in tokens {
            let next = u32::try_from(ids.len()).unwrap_or(u32::MAX);
            stream.push(*ids.entry(token.text.as_str()).or_insert(next));
        }
        for index in 0..=tokens.len().saturating_sub(min_tokens) {
            if tokens.len() >= min_tokens {
                starts.push(base + index);
                origin.push((file, index));
            }
        }
        // A file boundary breaks every window.
        stream.push(u32::MAX);
    }
    let mut groups: HashMap<&[u32], Vec<usize>> = HashMap::new();
    for (window, &start) in starts.iter().enumerate() {
        groups
            .entry(&stream[start..start + min_tokens])
            .or_default()
            .push(window);
    }
    let mut group_of = vec![ALONE; starts.len()];
    let mut members: Vec<Vec<usize>> = Vec::new();
    for windows in groups.into_values().filter(|windows| windows.len() > 1) {
        for &window in &windows {
            group_of[window] = members.len();
        }
        members.push(windows);
    }
    let same_set_shifted = |group: usize, shift: isize| -> bool {
        let windows = &members[group];
        let Some(first) = windows[0].checked_add_signed(shift) else {
            return false;
        };
        let Some(&target) = group_of.get(first) else {
            return false;
        };
        target != ALONE
            && members[target].len() == windows.len()
            && windows.iter().all(|&window| {
                window.checked_add_signed(shift).is_some_and(|moved| {
                    origin.get(moved).map(|o| o.0) == origin.get(window).map(|o| o.0)
                        && group_of[moved] == target
                })
            })
    };
    let mut classes = Vec::new();
    for group in 0..members.len() {
        if same_set_shifted(group, -1) {
            continue;
        }
        let mut grown = 0;
        let mut at = group;
        while same_set_shifted(at, 1) {
            grown += 1;
            at = group_of[members[at][0] + 1];
        }
        let tokens = min_tokens + grown;
        let mut places: Vec<Place> = members[group]
            .iter()
            .map(|&window| {
                let (file, index) = origin[window];
                let source = &files[file].1;
                Place {
                    file: files[file].0.clone(),
                    first: source[index].line,
                    last: source[index + tokens - 1].line,
                }
            })
            .collect();
        places.sort_by(|a, b| (&a.file, a.first).cmp(&(&b.file, b.first)));
        classes.push(Class { tokens, places });
    }
    // The first place breaks a tie, so each run prints the same order.
    classes.sort_by(|a, b| {
        b.mass().cmp(&a.mass()).then_with(|| {
            let first = |c: &Class| c.places.first().map(|p| (p.file.clone(), p.first));
            first(a).cmp(&first(b))
        })
    });
    classes
}

/// Renders the report: one block per class, then the totals.
#[must_use]
pub fn render(classes: &[Class], top: usize) -> String {
    let mut out = String::new();
    for (rank, class) in classes.iter().take(top).enumerate() {
        let _ = writeln!(
            out,
            "#{} {} tokens x {} copies, mass {}",
            rank + 1,
            class.tokens,
            class.places.len(),
            class.mass()
        );
        for place in &class.places {
            let _ = writeln!(
                out,
                "    {}:{}-{}",
                place.file.display(),
                place.first,
                place.last
            );
        }
    }
    let mass: usize = classes.iter().map(Class::mass).sum();
    let _ = writeln!(
        out,
        "{} classes, {} duplicated tokens in all",
        classes.len(),
        mass
    );
    out
}

/// Whether a file named `name` holds only tests.
fn is_test_file(name: &str) -> bool {
    name == "tests.rs" || name.ends_with("_tests.rs")
}

/// The Rust files that the report reads, relative to `root`.
fn sources(root: &Path, filter: Option<&str>) -> Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    let mut pending = vec![root.join("crates"), root.join("xtask")];
    while let Some(dir) = pending.pop() {
        for entry in
            std::fs::read_dir(&dir).with_context(|| format!("reading {}", dir.display()))?
        {
            let path = entry?.path();
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if path.is_dir() {
                if name != "tests" && name != "target" && name != "fixtures" {
                    pending.push(path);
                }
            } else if path.extension().is_some_and(|ext| ext == "rs") && !is_test_file(name) {
                let relative = path.strip_prefix(root).unwrap_or(&path).to_path_buf();
                if filter.is_none_or(|text| relative.to_string_lossy().contains(text)) {
                    found.push(relative);
                }
            }
        }
    }
    found.sort();
    Ok(found)
}

/// Runs `cargo xtask clones`.
pub fn run(root: &Path, args: &ClonesArgs) -> Result<()> {
    let mut files = Vec::new();
    for relative in sources(root, args.filter.as_deref())? {
        let source = std::fs::read_to_string(root.join(&relative))
            .with_context(|| format!("reading {}", relative.display()))?;
        files.push((relative, tokenize(&source)));
    }
    let classes = detect(&files, args.min_tokens);
    let tokens: usize = files.iter().map(|(_, t)| t.len()).sum();
    print!("{}", render(&classes, args.top));
    println!(
        "read {} files, {} tokens, windows of {} tokens",
        files.len(),
        tokens,
        args.min_tokens
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(source: &str) -> Vec<String> {
        tokenize(source).into_iter().map(|t| t.text).collect()
    }

    #[test]
    fn the_tokenizer_drops_comments_and_whitespace() {
        let source = "// a\nlet x = 1; /* b /* c */ d */ let y = 'a';\n/// doc\nfn f<'a>() {}";
        assert_eq!(
            texts(source),
            [
                "let", "x", "=", "1", ";", "let", "y", "=", "'a'", ";", "fn", "f", "<", "'a", ">",
                "(", ")", "{", "}"
            ]
        );
    }

    #[test]
    fn the_tokenizer_keeps_each_string_whole_and_counts_its_lines() {
        let source = "a(\"x \\\" y\", r#\"q\n\"z\"#, b\"k\");\nend";
        let tokens = tokenize(source);
        let found: Vec<&str> = tokens.iter().map(|t| t.text.as_str()).collect();
        assert_eq!(
            found,
            [
                "a",
                "(",
                "\"x \\\" y\"",
                ",",
                "r#\"q\n\"z\"#",
                ",",
                "b\"k\"",
                ")",
                ";",
                "end"
            ]
        );
        assert_eq!(tokens.last().map(|t| t.line), Some(3));
    }

    #[test]
    fn the_tokenizer_leaves_out_a_test_module_and_reads_on() {
        assert_eq!(
            texts("fn a() {}\n#[cfg(test)]\nmod tests { fn b() {} }\nfn c() {}"),
            ["fn", "a", "(", ")", "{", "}", "fn", "c", "(", ")", "{", "}"]
        );
        assert_eq!(texts("#[cfg(test)]\nmod tests;\nuse x;"), ["use", "x", ";"]);
    }

    #[test]
    fn the_tokenizer_leaves_out_a_test_method_field_and_statement() {
        let source = "impl A { #[cfg(test)] #[must_use] fn t(&self) -> B<C> { x() } fn k() {} }";
        assert_eq!(
            texts(source),
            ["impl", "A", "{", "fn", "k", "(", ")", "{", "}", "}"]
        );
        assert_eq!(
            texts("struct S { a: u8, #[cfg(test)] b: Vec<u8>, c: u8 }"),
            ["struct", "S", "{", "a", ":", "u8", ",", "c", ":", "u8", "}"]
        );
        assert_eq!(
            texts("fn f() { #[cfg(test)] { y(); } z(); }"),
            ["fn", "f", "(", ")", "{", "z", "(", ")", ";", "}"]
        );
    }

    fn file(name: &str, source: &str) -> (PathBuf, Vec<Token>) {
        (PathBuf::from(name), tokenize(source))
    }

    #[test]
    fn three_copies_make_one_class_of_the_longest_shared_run() {
        let shared = "let total = items.iter().map(|i| i.cost).sum::<u64>();";
        let files = [
            file("a.rs", &format!("fn a() {{ one(); {shared} }}")),
            file("b.rs", &format!("fn b() {{\ntwo(); {shared} }}")),
            file("c.rs", &format!("fn c() {{ three(); {shared} }}")),
        ];
        let classes = detect(&files, 8);
        let first = &classes[0];
        // The run grows past the shared text: the `();` of each call before
        // it and the closing brace of each function after it.
        assert_eq!(first.tokens, tokenize(shared).len() + 4);
        assert_eq!(first.places.len(), 3);
        assert_eq!(first.places[1].file, PathBuf::from("b.rs"));
        assert_eq!(first.places[1].first, 2);
        assert_eq!(first.mass(), first.tokens * 2);
    }

    #[test]
    fn a_run_shorter_than_the_window_is_no_clone() {
        let files = [
            file("a.rs", "fn a() { x(); }"),
            file("b.rs", "fn b() { x(); }"),
        ];
        assert_eq!(detect(&files, 50), Vec::new());
    }

    #[test]
    fn a_window_never_crosses_a_file_boundary() {
        let files = [
            file("a.rs", "a b c"),
            file("b.rs", "d e f"),
            file("c.rs", "c d e"),
        ];
        assert_eq!(detect(&files, 3), Vec::new());
    }

    #[test]
    fn the_tokenizer_keeps_each_char_escape_whole() {
        assert_eq!(
            texts(r"f('\u{201c}', '\x7f', '\n', '\'');"),
            [
                "f",
                "(",
                r"'\u{201c}'",
                ",",
                r"'\x7f'",
                ",",
                r"'\n'",
                ",",
                r"'\''",
                ")",
                ";"
            ]
        );
    }

    #[test]
    fn an_escaped_newline_in_a_string_counts_its_line() {
        let tokens = tokenize("a(\"x \\\n y\");\nend");
        assert_eq!(tokens.last().map(|t| t.line), Some(3));
    }

    #[test]
    fn the_tokenizer_moves_past_each_char_past_ascii() {
        // A combining mark continues the identifier before it.
        assert_eq!(
            texts("let cafe\u{301} = 1;"),
            ["let", "cafe\u{301}", "=", "1", ";"]
        );
        // A lone mark or symbol is a token of its own, never a stall.
        assert_eq!(
            texts("a \u{301} \u{2192} b"),
            ["a", "\u{301}", "\u{2192}", "b"]
        );
    }

    #[test]
    fn a_file_of_tests_is_left_out() {
        assert!(is_test_file("tests.rs"));
        assert!(is_test_file("reembed_tests.rs"));
        assert!(!is_test_file("tests_of_mine.rs"));
        assert!(!is_test_file("masking.rs"));
    }

    #[test]
    fn the_report_names_each_copy_and_the_total() {
        let files = [file("a.rs", "x y z w"), file("b.rs", "x y z w")];
        let report = render(&detect(&files, 3), 5);
        assert!(report.contains("#1 4 tokens x 2 copies, mass 4"));
        assert!(report.contains("    b.rs:1-1"));
        assert!(report.contains("1 classes, 4 duplicated tokens in all"));
    }
}
