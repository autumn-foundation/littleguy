//! The names of code in a search pattern.

/// The words before the name in a definition. A name after one is a name
/// even when it is a plain word, such as `fn pick`.
const DEFINES: [&str; 14] = [
    "fn",
    "struct",
    "enum",
    "trait",
    "impl",
    "mod",
    "type",
    "def",
    "class",
    "interface",
    "function",
    "func",
    "const",
    "static",
];

/// The other words of a language, which name nothing.
const WORDS: [&str; 15] = [
    "pub", "crate", "self", "Self", "super", "async", "await", "let", "mut", "use", "return",
    "unsafe", "export", "for", "where",
];

/// The fewest and the most bytes of a name.
const NAME_BYTES: std::ops::RangeInclusive<usize> = 3..=128;

/// The names of code that `pattern` looks for: at most one for each part
/// between two `|`.
pub fn in_pattern(pattern: &str) -> Vec<String> {
    pattern
        .replace("\\|", "|")
        .split('|')
        .filter_map(name)
        .collect()
}

/// The one name of code in `part`, or `None` when it holds none, or other
/// words too.
fn name(part: &str) -> Option<String> {
    let mut defined = false;
    let mut found: Option<String> = None;
    for word in words(part) {
        if DEFINES.contains(&word.as_str()) {
            defined = true;
        } else if !WORDS.contains(&word.as_str()) && found.replace(word).is_some() {
            // Two words are text, such as `connection refused`.
            return None;
        }
    }
    found.filter(|name| {
        let starts = !name.starts_with(|c: char| c.is_ascii_digit());
        starts && NAME_BYTES.contains(&name.len()) && (defined || looks_like_code(name))
    })
}

/// The words of `part`, with the paths in one piece and no part of the
/// pattern language.
fn words(part: &str) -> Vec<String> {
    let mut text = String::with_capacity(part.len());
    let mut chars = part.chars();
    while let Some(c) = chars.next() {
        match c {
            // `\b`, `\s`, `\w` and `\(` are no letters of a name.
            '\\' => {
                chars.next();
                text.push(' ');
            }
            '[' => {
                chars.by_ref().find(|c| *c == ']');
                text.push(' ');
            }
            c if c.is_ascii_alphanumeric() || matches!(c, '_' | ':') => text.push(c),
            // Any other letter keeps the word from being a name.
            c if c.is_alphanumeric() => text.push_str(" ? "),
            // A dot between two words, such as in a file name, keeps both.
            _ => text.push(' '),
        }
    }
    text.split_whitespace()
        .map(|word| {
            word.split("::")
                .map(|segment| segment.trim_matches(':'))
                .filter(|segment| !matches!(*segment, "" | "crate" | "self" | "super"))
                .collect::<Vec<_>>()
                .join("::")
        })
        .filter(|word| !word.is_empty())
        .collect()
}

/// Whether `word` has the shape of a name of code: `snake_case`,
/// `CamelCase` or a path.
fn looks_like_code(word: &str) -> bool {
    let inner = word.trim_matches('_');
    let letters = inner.contains(|c: char| c.is_ascii_alphabetic());
    let hump = inner
        .as_bytes()
        .windows(2)
        .any(|pair| pair[0].is_ascii_lowercase() && pair[1].is_ascii_uppercase());
    letters && !word.contains("::::") && (inner.contains('_') || hump || is_path(word))
}

/// Whether `word` is a path, such as `gate::pick`, and not text with a
/// colon.
fn is_path(word: &str) -> bool {
    word.contains("::")
}
