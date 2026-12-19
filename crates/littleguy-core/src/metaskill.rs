//! The check of a metaskill text (ADR `a-metaskill-writes-the-skill`).
//!
//! A metaskill is a short guide in six sections with fixed headings. The
//! model writes a fresh skill for each task from it. So the guide must hold
//! for every task: it never names a file, a column, a path or a person.
//! [`parse`] reads the six sections and refuses a text that names a path
//! or a file, or that has a section over [`MAX_SECTION_CHARS`]. A rule
//! cannot find every name of a column or a person, so those stay with the
//! owner and the eval gate.

use std::sync::LazyLock;

use regex::Regex;

/// The headings of the six sections, in their order.
pub const SECTIONS: [&str; 6] = [
    "Read the task",
    "Choose tools and sources",
    "Write the procedure",
    "Check the result",
    "Find what went wrong",
    "Repair once",
];

/// The most characters in the body of one section.
pub const MAX_SECTION_CHARS: usize = 1500;

/// One section of a metaskill.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    /// Its heading, one of [`SECTIONS`].
    pub heading: &'static str,
    /// Its text, trimmed.
    pub body: String,
}

/// The rules that find a path or a file name within one line.
static PATHS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        // An absolute path, a home path or a drive path.
        r#"(?:^|[\s"'=(\[`])/[A-Za-z0-9_.-]"#,
        r"~/|\$HOME\b|%USERPROFILE%|\b[A-Za-z]:\\",
        // A relative path that starts from here or from above.
        r#"(?:^|[\s"'=(\[`])\.\.?/"#,
        // A path of folders, or a folder and a file.
        r"\b[\w.-]+/[\w.-]+/[\w.-]+|\b[\w-]+/[\w-]+\.[A-Za-z0-9]{1,5}\b",
        // A file name with a known extension.
        r"\b[\w-]+\.(?:rs|py|ipynb|js|mjs|ts|tsx|jsx|go|java|kt|rb|php|c|h|cc|cpp|hpp|cs|swift|md|toml|json|jsonl|ya?ml|xml|csv|tsv|txt|sh|bash|ps1|sql|db|sqlite|xlsx?|parquet|html?|css|lock|log|env|ini|cfg|conf|pdf|docx?|pptx?)\b",
    ]
    .into_iter()
    .filter_map(|rule| Regex::new(rule).ok())
    .collect()
});

/// Reads the six sections of `text`, or names every problem of it.
///
/// A title line `# ...` may come first. Then each heading of [`SECTIONS`]
/// comes once, in its order, as a `## ` line. A deeper heading belongs to
/// its section. Each section has text, of at most [`MAX_SECTION_CHARS`]
/// characters. No line names a path or a file.
///
/// # Errors
///
/// Returns each problem, one sentence each, in the order of the text.
pub fn parse(text: &str) -> Result<Vec<Section>, Vec<String>> {
    let mut problems = Vec::new();
    let mut found: Vec<(String, Vec<&str>)> = Vec::new();
    // Only the first line with text may be the title.
    let mut title_may_come = true;
    for (index, line) in text.lines().enumerate() {
        let number = index + 1;
        if let Some(matched) = names_a_path(line) {
            problems.push(format!(
                "line {number} names a path or a file ({matched:?}): the metaskill must hold for every task"
            ));
        }
        if let Some(heading) = line.strip_prefix("## ") {
            found.push((heading.trim().to_owned(), Vec::new()));
        } else if let Some((_, body)) = found.last_mut() {
            body.push(line);
        } else if !line.trim().is_empty() {
            let title = title_may_come && line.starts_with("# ");
            if !title {
                problems.push(format!(
                    "line {number} comes before the first section: only a `# ` title may"
                ));
            }
        }
        if !line.trim().is_empty() {
            title_may_come = false;
        }
    }
    let headings: Vec<&str> = found.iter().map(|(heading, _)| heading.as_str()).collect();
    if headings != SECTIONS {
        problems.push(format!(
            "the sections must be, in order: {}. They are: {}",
            SECTIONS.join(", "),
            if headings.is_empty() {
                String::from("none")
            } else {
                headings.join(", ")
            }
        ));
    }
    let mut sections = Vec::with_capacity(SECTIONS.len());
    for ((heading, lines), wanted) in found.iter().zip(SECTIONS) {
        let body = lines.join("\n").trim().to_owned();
        let chars = body.chars().count();
        if heading.as_str() != wanted {
            continue;
        }
        if body.is_empty() {
            problems.push(format!("the section {wanted:?} is empty"));
        } else if chars > MAX_SECTION_CHARS {
            problems.push(format!(
                "the section {wanted:?} has {chars} characters, over {MAX_SECTION_CHARS}"
            ));
        }
        sections.push(Section {
            heading: wanted,
            body,
        });
    }
    if problems.is_empty() {
        Ok(sections)
    } else {
        Err(problems)
    }
}

/// The text of `sections` under the title `# Metaskill`. [`parse`] reads
/// it back as the same sections.
#[must_use]
pub fn render(sections: &[Section]) -> String {
    let mut out = String::from("# Metaskill\n");
    for section in sections {
        out.push_str("\n## ");
        out.push_str(section.heading);
        out.push_str("\n\n");
        out.push_str(&section.body);
        out.push('\n');
    }
    out
}

/// The heading of [`SECTIONS`] that `name` names, in any case and with any
/// space around it.
#[must_use]
pub fn heading(name: &str) -> Option<&'static str> {
    let name = name.trim();
    SECTIONS
        .into_iter()
        .find(|heading| heading.eq_ignore_ascii_case(name))
}

/// `text` with the body of the section `heading` replaced by `body`.
///
/// The title becomes `# Metaskill`, and each other section keeps its body.
/// An edit changes one section only, so the text and the new body must
/// each pass the check.
///
/// # Errors
///
/// Returns each problem of the text before the edit, or of the text after
/// it.
pub fn with_section(text: &str, heading: &str, body: &str) -> Result<String, Vec<String>> {
    let mut sections = parse(text)?;
    let Some(section) = sections
        .iter_mut()
        .find(|section| section.heading == heading)
    else {
        return Err(vec![format!(
            "{heading:?} is not a section: the sections are {}",
            SECTIONS.join(", ")
        )]);
    };
    body.trim().clone_into(&mut section.body);
    let edited = render(&sections);
    parse(&edited)?;
    Ok(edited)
}

/// The word of `line` that holds the first path or file name, when it
/// names one.
fn names_a_path(line: &str) -> Option<&str> {
    let found = PATHS.iter().find_map(|rule| rule.find(line))?;
    // The match can start on the space before the path, so the word is
    // the one that holds its last character. Each offset stays on a
    // character boundary, since a path or a space can be more than one
    // byte.
    let last = line[..found.end()]
        .char_indices()
        .next_back()
        .map_or(0, |(at, _)| at);
    let start = line[..last]
        .char_indices()
        .rev()
        .find(|(_, ch)| ch.is_whitespace())
        .map_or(0, |(at, space)| at + space.len_utf8());
    let end = line[last..]
        .find(char::is_whitespace)
        .map_or(line.len(), |space| last + space);
    Some(&line[start..end])
}

#[cfg(test)]
mod tests;
