//! Error chains: an error does not print its cause twice (issue 130).
//!
//! thiserror makes a field the source of an error when the field has
//! `#[from]` or `#[source]`, or has the name `source`. `{:#}` of an
//! `anyhow::Error` prints the message of each error in the chain. So a
//! message that also prints its source field prints the cause twice:
//! `[Decode] x: [Decode] x`.
//!
//! This check reads each Rust file of the workspace. It finds each
//! `#[error(...)]` attribute, the fields of the item below it, and the
//! source field. It fails when the message prints that field. Use
//! `#[error(transparent)]`, or keep the cause in the message and write the
//! `From` conversion by hand.
//!
//! `check` runs in `cargo xtask ci` and in a test.

use std::ffi::OsStr;
use std::path::Path;

use smop::prelude::*;

/// The directories with Rust files, from the repository root.
const DIRS: &[&str] = &["crates", "xtask/src"];
/// This file. Its tests hold examples that fail the check.
const THIS_FILE: &str = "chains.rs";
/// The start of an error attribute.
const ATTRIBUTE: &str = "#[error(";

/// One field of an error item.
#[derive(Debug, PartialEq, Eq)]
struct Field {
    /// The name of a named field, or the position of a tuple field.
    name: String,
    /// Whether thiserror takes the field as the source.
    source: bool,
}

/// Each place in `text` where a message prints its source field, as
/// `line: field`.
pub fn doubled(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(start) = text[from..].find(ATTRIBUTE).map(|at| at + from) {
        let open = start + ATTRIBUTE.len() - 1;
        let Some(close) = closing(text, open) else {
            break;
        };
        from = close + 1;
        let message = &text[open + 1..close];
        if message.trim() == "transparent" {
            continue;
        }
        let after = &text[from..];
        let Some(fields) = fields_after(after.strip_prefix(']').unwrap_or(after)) else {
            continue;
        };
        let printed = printed(message);
        for field in fields.iter().filter(|field| field.source) {
            if printed.contains(&field.name) {
                let line = text[..start].matches('\n').count() + 1;
                found.push(format!("{line}: {}", field.name));
            }
        }
    }
    found
}

/// The index of the bracket that closes the one at `open`. It skips the
/// text of string literals.
fn closing(text: &str, open: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 0_usize;
    let mut quoted = false;
    let mut n = open;
    while n < bytes.len() {
        let byte = bytes[n];
        if quoted {
            match byte {
                b'\\' => n += 1,
                b'"' => quoted = false,
                _ => {}
            }
        } else {
            match byte {
                b'"' => quoted = true,
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => {
                    depth = depth.checked_sub(1)?;
                    if depth == 0 {
                        return Some(n);
                    }
                }
                _ => {}
            }
        }
        n += 1;
    }
    None
}

/// The names that the format strings of `message` print: `{0}`, `{path}`
/// or `{source:?}`. `{{` prints a brace, not a name.
fn printed(message: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut quoted = false;
    let mut chars = message.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        match c {
            '"' => quoted = !quoted,
            '\\' if quoted => {
                chars.next();
            }
            '{' if quoted => {
                if chars.peek().is_some_and(|(_, next)| *next == '{') {
                    chars.next();
                    continue;
                }
                let rest = &message[at + 1..];
                let name: String = rest
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                if !name.is_empty() {
                    names.push(name);
                }
            }
            _ => {}
        }
    }
    names
}

/// The fields of the item that starts in `text`, after its doc comments
/// and attributes. A unit item has none. `None` when no item follows.
fn fields_after(text: &str) -> Option<Vec<Field>> {
    let body = skip_attributes(text);
    let at = body.find(['(', '{', ',', ';', '}'])?;
    let open = body.as_bytes()[at];
    if open != b'(' && open != b'{' {
        return Some(Vec::new());
    }
    let close = closing(body, at)?;
    let named = open == b'{';
    let fields = split(&body[at + 1..close])
        .into_iter()
        .enumerate()
        .map(|(n, field)| {
            let source = field.contains("#[from]") || field.contains("#[source]");
            let declared = skip_attributes(field);
            let declared = declared.strip_prefix("pub ").unwrap_or(declared);
            let name = if named {
                declared
                    .split(':')
                    .next()
                    .unwrap_or_default()
                    .trim()
                    .to_owned()
            } else {
                n.to_string()
            };
            let source = source || (named && name == "source");
            Field { name, source }
        })
        .collect();
    Some(fields)
}

/// `text` from its first line that is no doc comment, comment or
/// attribute.
fn skip_attributes(text: &str) -> &str {
    let mut rest = text.trim_start();
    loop {
        if rest.starts_with("//") {
            rest = rest
                .find('\n')
                .map_or("", |end| &rest[end + 1..])
                .trim_start();
        } else if rest.starts_with("#[") {
            let Some(end) = closing(rest, 1) else {
                return rest;
            };
            rest = rest[end + 1..].trim_start();
        } else {
            return rest;
        }
    }
}

/// The parts of `fields` between the commas at depth zero. A comma in a
/// type, as in `HashMap<K, V>`, stays in its part.
fn split(fields: &str) -> Vec<&str> {
    let bytes = fields.as_bytes();
    let mut parts = Vec::new();
    let mut depth = 0_i32;
    let mut start = 0;
    for (n, byte) in bytes.iter().enumerate() {
        match byte {
            b'(' | b'[' | b'{' | b'<' => depth += 1,
            b'>' if n > 0 && bytes[n - 1] == b'-' => {}
            b')' | b']' | b'}' | b'>' => depth -= 1,
            b',' if depth == 0 => {
                parts.push(&fields[start..n]);
                start = n + 1;
            }
            _ => {}
        }
    }
    parts.push(&fields[start..]);
    parts.retain(|part| !skip_attributes(part).is_empty());
    parts
}

/// Fails with each error message of the workspace that prints its source.
pub fn check(root: &Path) -> Result<()> {
    let mut problems = Vec::new();
    let mut files = 0_usize;
    for dir in DIRS {
        for path in crate::drift::files_under(&root.join(dir), &["rs"])? {
            if path.file_name() == Some(OsStr::new(THIS_FILE)) {
                continue;
            }
            let (shown, text) = crate::drift::read(root, &path)?;
            files += 1;
            problems.extend(
                doubled(&text)
                    .into_iter()
                    .map(|place| format!("{shown}:{place}")),
            );
        }
    }
    if problems.is_empty() {
        println!("chains: no error of {files} files prints its source twice");
        return Ok(());
    }
    for problem in &problems {
        eprintln!("{problem}");
    }
    bail!(
        "{} error messages print their source field, so `{{:#}}` prints the cause twice. \
         Use #[error(transparent)], or keep the cause in the message and write `From` by hand",
        problems.len()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_that_prints_its_from_field_is_found() {
        let text = "enum E {\n    #[error(\"bad: {0}\")]\n    Io(#[from] std::io::Error),\n}\n";
        assert_eq!(doubled(text), vec!["2: 0".to_owned()]);
    }

    #[test]
    fn a_transparent_or_quiet_message_passes() {
        let text = "enum E {\n\
            #[error(transparent)]\n    A(#[from] X),\n\
            #[error(\"bad\")]\n    B(#[from] Y),\n\
            #[error(\"bad: {0}\")]\n    C(String),\n\
            #[error(\"{{0}} is a brace\")]\n    D(#[source] Z),\n}\n";
        assert_eq!(doubled(text), Vec::<String>::new());
    }

    #[test]
    fn a_named_source_field_counts_by_its_name() {
        let text = "enum E {\n\
            #[error(\"cannot read {path}: {source}\")]\n\
            Read { path: String, source: std::io::Error },\n\
            #[error(\"cannot read {path}\")]\n\
            Quiet { path: String, source: std::io::Error },\n\
            #[error(\"cannot parse {path}: {inner:?}\")]\n\
            Parse { path: String, #[source] inner: X },\n}\n";
        assert_eq!(
            doubled(text),
            vec!["2: source".to_owned(), "6: inner".to_owned()]
        );
    }

    #[test]
    fn docs_attributes_and_long_messages_before_the_item_are_skipped() {
        let text = "#[derive(Debug, thiserror::Error)]\n\
            #[error(\n    \"the line is not valid, see (a): {0}\"\n)]\n\
            /// The doc, with a comma, and (brackets).\n\
            #[non_exhaustive]\n\
            pub struct W(#[from] serde_json::Error);\n";
        assert_eq!(doubled(text), vec!["2: 0".to_owned()]);
    }

    #[test]
    fn a_second_field_and_generic_types_keep_their_place() {
        let text = "enum E {\n\
            #[error(\"{0} failed: {1}\")]\n\
            A(HashMap<String, u8>, #[source] Box<dyn Fn(u8) -> u8>),\n\
            #[error(\"unit\")]\n    B,\n}\n";
        assert_eq!(doubled(text), vec!["2: 1".to_owned()]);
    }

    #[test]
    fn no_error_of_the_workspace_prints_its_source_twice() {
        check(Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap()).unwrap();
    }
}
