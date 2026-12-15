//! Error chains: an error does not print its cause twice (issue 130).
//!
//! thiserror makes a field the source of an error when the field has
//! `#[from]` or `#[source]`, or has the name `source`. `{:#}` of an
//! `anyhow::Error` prints the message of each error in the chain. So a
//! message that also prints its source field prints the cause twice:
//! `[Decode] x: [Decode] x`.
//!
//! This check reads each Rust file of the workspace. It finds each
//! `#[error(...)]` attribute outside comments and string literals. It
//! reads the fields of the item below the attribute and finds the source
//! field. It fails when the message prints that field.
//!
//! To fix a case, use `#[error(transparent)]`. Or keep the cause in the
//! message, remove `#[from]` and `#[source]`, rename a field called
//! `source`, and write the `From` conversion by hand.
//!
//! `check` runs in `cargo xtask ci` and in a test.

use std::path::Path;

use smop::prelude::*;

/// The directories with Rust files, from the repository root.
const DIRS: &[&str] = &["crates", "xtask/src"];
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
    let mut n = 0;
    while n < text.len() {
        if let Some(next) = skip_token(text, n) {
            n = next;
            continue;
        }
        if !text[n..].starts_with(ATTRIBUTE) {
            n += 1;
            continue;
        }
        let start = n;
        let open = start + ATTRIBUTE.len() - 1;
        let Some(close) = closing(text, open) else {
            // The attribute does not close. Look for the next one.
            n = open + 1;
            continue;
        };
        n = close + 1;
        let message = &text[open + 1..close];
        if message.trim() == "transparent" {
            continue;
        }
        let after = &text[n..];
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

/// Whether `byte` can be part of a name.
const fn is_name(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// The string literal at `n`: the range of its text, and the index after
/// it. It reads `"..."`, `r"..."` and `r#"..."#`, with an optional `b`.
fn literal_at(text: &str, n: usize) -> Option<(std::ops::Range<usize>, usize)> {
    let bytes = text.as_bytes();
    let before = |at: usize| at.checked_sub(1).map(|at| bytes[at]);
    if bytes.get(n) == Some(&b'"') {
        let mut at = n + 1;
        while at < bytes.len() {
            match bytes[at] {
                b'\\' => at += 2,
                b'"' => return Some((n + 1..at, at + 1)),
                _ => at += 1,
            }
        }
        return None;
    }
    if bytes.get(n) != Some(&b'r') {
        return None;
    }
    // An `r` that ends a name, as in `for`, starts no raw string. A `b`
    // before it is a byte string, when no name goes on before the `b`.
    let prefix = match before(n) {
        Some(b'b') => before(n - 1).is_some_and(is_name),
        Some(byte) => is_name(byte),
        None => false,
    };
    if prefix {
        return None;
    }
    let hashes = bytes[n + 1..].iter().take_while(|b| **b == b'#').count();
    let quote = n + 1 + hashes;
    if bytes.get(quote) != Some(&b'"') {
        return None;
    }
    let end: Vec<u8> = std::iter::once(b'"')
        .chain(std::iter::repeat_n(b'#', hashes))
        .collect();
    let rest = &bytes[quote + 1..];
    let length = rest.windows(end.len()).position(|window| window == end)?;
    let stop = quote + 1 + length;
    Some((quote + 1..stop, stop + end.len()))
}

/// The index after the comment, string literal or character literal at
/// `n`, or `None` when none starts there. A lifetime is no literal.
fn skip_token(text: &str, n: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let rest = &text[n..];
    if rest.starts_with("//") {
        return Some(rest.find('\n').map_or(text.len(), |end| n + end + 1));
    }
    if rest.starts_with("/*") {
        return Some(rest.find("*/").map_or(text.len(), |end| n + end + 2));
    }
    if bytes[n] == b'\'' {
        if bytes.get(n + 1) == Some(&b'\\') {
            return rest[2..].find('\'').map(|end| n + 2 + end + 1);
        }
        let width = rest[1..].chars().next().map_or(1, char::len_utf8);
        if bytes.get(n + 1 + width) == Some(&b'\'') {
            return Some(n + 2 + width);
        }
        return None;
    }
    literal_at(text, n).map(|(_, end)| end)
}

/// The index of the bracket that closes the one at `open`. It skips
/// comments and literals.
fn closing(text: &str, open: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 0_usize;
    let mut n = open;
    while n < bytes.len() {
        if let Some(next) = skip_token(text, n) {
            n = next;
            continue;
        }
        match bytes[n] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(n);
                }
            }
            _ => {}
        }
        n += 1;
    }
    None
}

/// The names that `message` prints. A format string gives `{0}`, `{path}`
/// or `{source:?}`, and `{{` prints a brace. An argument gives `.0` or
/// `.source`.
fn printed(message: &str) -> Vec<String> {
    let bytes = message.as_bytes();
    let mut names = Vec::new();
    let mut n = 0;
    while n < bytes.len() {
        if let Some((range, end)) = literal_at(message, n) {
            names.extend(braced(&message[range]));
            n = end;
            continue;
        }
        if let Some(next) = skip_token(message, n) {
            n = next;
            continue;
        }
        if bytes[n] == b'.' && !n.checked_sub(1).is_some_and(|at| is_name(bytes[at])) {
            let name: String = message[n + 1..]
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            n += name.len();
            if !name.is_empty() {
                names.push(name);
            }
        }
        n += 1;
    }
    names
}

/// The names in braces in the format string `format`.
fn braced(format: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut chars = format.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        if c != '{' {
            continue;
        }
        if chars.peek().is_some_and(|(_, next)| *next == '{') {
            chars.next();
            continue;
        }
        let name: String = format[at + 1..]
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        if !name.is_empty() {
            names.push(name);
        }
    }
    names
}

/// The fields of the item that starts in `text`, after its comments and
/// attributes. A unit item has none. `None` when no item follows.
fn fields_after(text: &str) -> Option<Vec<Field>> {
    let (_, body) = attributes(text);
    let bytes = body.as_bytes();
    // A bracket in generics, as in `E<T: Fn(u8)>`, does not open the fields.
    let mut angle = 0_i32;
    let mut n = 0;
    let at = loop {
        let byte = *bytes.get(n)?;
        if let Some(next) = skip_token(body, n) {
            n = next;
            continue;
        }
        match byte {
            b'<' => angle += 1,
            b'>' if n > 0 && bytes[n - 1] == b'-' => {}
            b'>' => angle -= 1,
            b'(' | b'{' | b',' | b';' | b'}' if angle == 0 => break n,
            _ => {}
        }
        n += 1;
    };
    if bytes[at] != b'(' && bytes[at] != b'{' {
        return Some(Vec::new());
    }
    let close = closing(body, at)?;
    let named = bytes[at] == b'{';
    let fields = split(&body[at + 1..close])
        .into_iter()
        .enumerate()
        .map(|(n, field)| {
            let (marks, declared) = attributes(field);
            let mut source = marks
                .iter()
                .any(|mark| matches!(mark.trim(), "from" | "source"));
            let name = if named {
                let declared = without_visibility(declared);
                declared
                    .split(':')
                    .next()
                    .unwrap_or_default()
                    .trim()
                    .to_owned()
            } else {
                n.to_string()
            };
            source |= named && name == "source";
            Field { name, source }
        })
        .collect();
    Some(fields)
}

/// The text inside each attribute at the start of `text`, and the rest of
/// `text` after its leading comments and attributes.
fn attributes(text: &str) -> (Vec<&str>, &str) {
    let mut marks = Vec::new();
    let mut rest = text.trim_start();
    loop {
        if rest.starts_with("//") || rest.starts_with("/*") {
            let next = skip_token(rest, 0).unwrap_or(rest.len());
            rest = rest[next..].trim_start();
        } else if rest.starts_with("#[") {
            let Some(end) = closing(rest, 1) else {
                return (marks, rest);
            };
            marks.push(&rest[2..end]);
            rest = rest[end + 1..].trim_start();
        } else {
            return (marks, rest);
        }
    }
}

/// `declared` without a leading `pub`, `pub(crate)` or `pub(in path)`.
fn without_visibility(declared: &str) -> &str {
    let Some(rest) = declared.strip_prefix("pub") else {
        return declared;
    };
    if rest.starts_with('(') {
        return closing(rest, 0).map_or(rest, |end| rest[end + 1..].trim_start());
    }
    if rest.starts_with(char::is_whitespace) {
        return rest.trim_start();
    }
    declared
}

/// The parts of `fields` between the commas at depth zero. A comma in a
/// type, as in `HashMap<K, V>`, stays in its part.
fn split(fields: &str) -> Vec<&str> {
    let bytes = fields.as_bytes();
    let mut parts = Vec::new();
    let mut depth = 0_i32;
    let mut start = 0;
    let mut n = 0;
    while n < bytes.len() {
        if let Some(next) = skip_token(fields, n) {
            n = next;
            continue;
        }
        match bytes[n] {
            b'(' | b'[' | b'{' | b'<' => depth += 1,
            b'>' if n > 0 && bytes[n - 1] == b'-' => {}
            b')' | b']' | b'}' | b'>' => depth -= 1,
            b',' if depth == 0 => {
                parts.push(&fields[start..n]);
                start = n + 1;
            }
            _ => {}
        }
        n += 1;
    }
    parts.push(&fields[start..]);
    parts.retain(|part| !attributes(part).1.is_empty());
    parts
}

/// Fails with each error message of the workspace that prints its source.
pub fn check(root: &Path) -> Result<()> {
    let mut problems = Vec::new();
    let mut files = 0_usize;
    for dir in DIRS {
        for path in crate::drift::files_under(&root.join(dir), &["rs"])? {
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
        println!("chains: no error message in {files} files prints its cause twice");
        return Ok(());
    }
    for problem in &problems {
        eprintln!("{problem}");
    }
    bail!(
        "{} error messages print their source field, so `{{:#}}` prints the cause twice. Use \
         #[error(transparent)]. Or keep the cause in the message, remove #[from] and #[source], \
         rename a field called `source`, and write `From` by hand",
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
    fn an_attribute_in_a_comment_or_string_is_no_attribute() {
        let text = "// see #[error(\n\
            /// use `#[error(\"{0}\")]` with care\n\
            const S: &str = \"#[error(\";\n\
            enum E {\n    #[error(\"x: {0}\")]\n    A(#[from] Y),\n}\n";
        assert_eq!(doubled(text), vec!["5: 0".to_owned()]);
    }

    #[test]
    fn an_argument_after_the_format_string_counts() {
        let text = "enum E {\n\
            #[error(\"failed: {}\", .0)]\n    A(#[from] X),\n\
            #[error(\"failed: {e}\", e = .source)]\n    B { source: Y },\n\
            #[error(\"failed: {}\", .0.len())]\n    C(String),\n}\n";
        assert_eq!(
            doubled(text),
            vec!["2: 0".to_owned(), "4: source".to_owned()]
        );
    }

    #[test]
    fn raw_strings_are_read_as_strings() {
        let text = "enum E {\n\
            #[error(r#\"say \"{0}\"\"#)]\n    A(#[from] X),\n\
            #[error(r\"C:\\{0}\")]\n    B(#[from] Y),\n}\n";
        assert_eq!(doubled(text), vec!["2: 0".to_owned(), "4: 0".to_owned()]);
    }

    #[test]
    fn visibility_and_lifetimes_keep_the_field_name() {
        let text = "#[error(\"{inner} at {at}\")]\n\
            struct E<'a, T: Fn(u8) -> u8> {\n    #[source] pub(crate) inner: X,\n    \
            pub at: &'a T,\n}\n";
        assert_eq!(doubled(text), vec!["1: inner".to_owned()]);
    }

    #[test]
    fn a_doc_that_names_from_marks_no_source() {
        let text = "enum E {\n\
            #[error(\"x: {0}\")]\n    A(/// not #[from]\n String),\n\
            #[error(\"y: {0}\")]\n    #[deprecated]\n    B(#[from] Z),\n}\n";
        assert_eq!(doubled(text), vec!["5: 0".to_owned()]);
    }

    #[test]
    fn an_attribute_that_does_not_close_stops_no_scan() {
        let text = "#[error(\"open\"\n\
            enum E {\n    #[error(\"x: {0}\")]\n    A(#[from] Y),\n}\n";
        assert!(doubled(text).contains(&"3: 0".to_owned()));
    }

    #[test]
    fn no_error_of_the_workspace_prints_its_source_twice() {
        check(Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap()).unwrap();
    }
}
