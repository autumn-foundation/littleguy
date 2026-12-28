//! One change to one section of a kept skill (ADR `a-kept-skill-improves`).
//!
//! A body has sections. A section is a heading line and the lines up to the
//! next heading. The lines before the first heading are the intro, with the
//! empty heading. A line inside a code fence is never a heading.
//!
//! The lines that littleguy writes for a script, from
//! `<!-- lg:script <name> -->` to `<!-- /lg:script <name> -->`, are a part
//! of their own. No change reaches them.
//!
//! [`apply`] keeps every other part byte for byte. So the owner reads one
//! small change, and the run knows which change helped.

use serde::{Deserialize, Serialize};

/// The text of a skill that a run may change. The name never changes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillText {
    /// The description, which the assistant reads to pick the skill.
    pub description: String,
    /// The body.
    pub body: String,
}

/// One change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "change", rename_all = "snake_case")]
pub enum Change {
    /// Another description.
    Description {
        /// The new description.
        text: String,
    },
    /// Another text under the same heading.
    Replace {
        /// The heading, or an empty text for the intro.
        #[serde(default)]
        heading: String,
        /// The new text, without the heading.
        text: String,
    },
    /// A new section.
    Add {
        /// The heading of the section before it. Without it, the new
        /// section comes last.
        #[serde(default)]
        after: Option<String>,
        /// Its heading.
        heading: String,
        /// Its text.
        text: String,
    },
    /// One section less.
    Remove {
        /// Its heading.
        heading: String,
    },
}

/// Some lines of a body that stay or go together.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Part<'a> {
    /// The words of its heading. `None` for the lines that no change
    /// reaches: those of a script, and those after them.
    heading: Option<&'a str>,
    /// The lines, each with its line end.
    lines: Vec<&'a str>,
}

/// The words of `line` as a heading, or `None` for another line.
fn heading_of(line: &str) -> Option<&str> {
    let line = line.trim_end();
    let level = line.bytes().take_while(|&byte| byte == b'#').count();
    let words = line.get(level..)?;
    ((1..=6).contains(&level) && words.starts_with([' ', '\t'])).then(|| words.trim())
}

/// The fence that `line` opens or closes, if it does: its sign and its
/// length.
fn fence_of(line: &str) -> Option<(char, usize)> {
    let line = line.trim_start();
    let sign = line
        .chars()
        .next()
        .filter(|sign| matches!(sign, '`' | '~'))?;
    let length = line.chars().take_while(|&found| found == sign).count();
    (length >= 3).then_some((sign, length))
}

/// The script that a line of `prefix` names, such as `<!-- lg:script `.
fn marked<'a>(line: &'a str, prefix: &str) -> Option<&'a str> {
    line.trim()
        .strip_prefix(prefix)?
        .strip_suffix("-->")
        .map(str::trim)
}

const OPEN: &str = "<!-- lg:script ";
const CLOSE: &str = "<!-- /lg:script ";

/// The line that closes the script block that opens at `at`: the marker
/// line itself when nothing closes it.
fn block_end(lines: &[&str], at: usize, name: &str) -> usize {
    lines
        .iter()
        .enumerate()
        .skip(at)
        .take_while(|(n, line)| *n == at || marked(line, OPEN).is_none())
        .find(|(_, line)| marked(line, CLOSE) == Some(name))
        .map_or(at, |(n, _)| n)
}

/// The parts of `body`. Their lines joined are `body` again.
fn parts(body: &str) -> Vec<Part<'_>> {
    let lines: Vec<&str> = body.split_inclusive('\n').collect();
    let mut found = vec![Part {
        heading: Some(""),
        lines: Vec::new(),
    }];
    let mut fence: Option<(char, usize)> = None;
    let mut at = 0;
    while let Some(&line) = lines.get(at) {
        let mark = fence_of(line);
        match (fence, mark) {
            (None, Some(_)) => fence = mark,
            (Some((sign, length)), Some((other, more))) if sign == other && more >= length => {
                fence = None;
            }
            _ => {}
        }
        let plain = fence.is_none() && mark.is_none();
        if let Some(name) = marked(line, OPEN).filter(|_| plain) {
            let end = block_end(&lines, at, name);
            found.push(Part {
                heading: None,
                lines: lines.get(at..=end).unwrap_or_default().to_vec(),
            });
            at = end + 1;
            continue;
        }
        if let Some(heading) = heading_of(line).filter(|_| plain) {
            found.push(Part {
                heading: Some(heading),
                lines: Vec::new(),
            });
        }
        if let Some(part) = found.last_mut() {
            part.lines.push(line);
        }
        at += 1;
    }
    found
}

/// The headings of `body` that a change can name, in their order. An intro
/// with text is the empty heading.
#[must_use]
pub fn headings(body: &str) -> Vec<&str> {
    parts(body)
        .into_iter()
        .filter(|part| part.lines.iter().any(|line| !line.trim().is_empty()))
        .filter_map(|part| part.heading)
        .collect()
}

/// The place of the one part with `heading`.
fn place(parts: &[Part<'_>], heading: &str) -> Result<usize, String> {
    let wanted = heading_of(heading).unwrap_or(heading).trim();
    let mut found = parts
        .iter()
        .enumerate()
        .filter(|(_, part)| part.heading == Some(wanted));
    match (found.next(), found.next()) {
        (Some((at, _)), None) => Ok(at),
        (Some(_), Some(_)) => Err(format!("two sections have the heading {wanted:?}")),
        (None, _) => Err(format!("no section has the heading {wanted:?}")),
    }
}

/// `text` as the lines under `heading`, or why it cannot be one section.
fn section<'a>(text: &'a str, heading: &str) -> Result<&'a str, String> {
    let mut text = text.trim();
    // A model often repeats the heading.
    if let Some((first, rest)) = text.split_once('\n')
        && !heading.is_empty()
        && heading_of(first) == Some(heading)
    {
        text = rest.trim();
    }
    if text.is_empty() {
        return Err(String::from("the text of the section is empty"));
    }
    if text
        .lines()
        .any(|line| marked(line, OPEN).is_some() || marked(line, CLOSE).is_some())
    {
        return Err(String::from("littleguy writes the lines of a script"));
    }
    if parts(text).len() > 1 {
        return Err(String::from(
            "the text has a heading of its own: a change is one section",
        ));
    }
    Ok(text)
}

/// `line` with a line end.
fn ended(line: &str) -> String {
    format!("{}\n", line.trim_end())
}

/// `base` with `change`.
///
/// # Errors
///
/// Returns why the change does not apply, for the model: it names no
/// section or two, it is more than one section, it reaches the lines of a
/// script, or it changes nothing.
pub fn apply(base: &SkillText, change: &Change) -> Result<SkillText, String> {
    let mut edited = base.clone();
    let parts = parts(&base.body);
    let mut texts: Vec<String> = parts.iter().map(|part| part.lines.concat()).collect();
    match change {
        Change::Description { text } => {
            if text.trim().is_empty() {
                return Err(String::from("the description is empty"));
            }
            text.trim().clone_into(&mut edited.description);
        }
        Change::Replace { heading, text } => {
            let at = place(&parts, heading)?;
            let part = &parts[at];
            let text = section(text, part.heading.unwrap_or_default())?;
            texts[at] = match part.heading {
                Some("") | None => format!("{text}\n\n"),
                Some(_) => format!("{}\n{text}\n\n", ended(part.lines[0])),
            };
        }
        Change::Add {
            after,
            heading,
            text,
        } => {
            let words = heading_of(heading).unwrap_or(heading).trim();
            if words.is_empty() || words.lines().count() != 1 {
                return Err(String::from("the new section needs a heading of one line"));
            }
            if place(&parts, words).is_ok() {
                return Err(format!("a section has the heading {words:?} already"));
            }
            let at = match after {
                Some(after) => {
                    // The scripts of a section stay right after it.
                    let own = place(&parts, after)? + 1;
                    let next = parts.iter().skip(own);
                    own + next.take_while(|part| part.heading.is_none()).count()
                }
                None => texts.len(),
            };
            let line = heading_of(heading)
                .map_or_else(|| format!("## {words}"), |_| heading.trim().to_owned());
            let text = section(text, words)?;
            if let Some(before) = at.checked_sub(1).and_then(|n| texts.get_mut(n))
                && !before.is_empty()
            {
                *before = format!("{}\n\n", before.trim_end());
            }
            texts.insert(at, format!("{line}\n\n{text}\n\n"));
        }
        Change::Remove { heading } => {
            texts[place(&parts, heading)?].clear();
        }
    }
    if !matches!(change, Change::Description { .. }) {
        texts.concat().trim().clone_into(&mut edited.body);
    }
    if edited.body.is_empty() {
        return Err(String::from("the change leaves no text"));
    }
    if edited.body.trim() == base.body.trim() && edited.description == base.description {
        return Err(String::from("the change changes nothing"));
    }
    Ok(edited)
}

#[cfg(test)]
mod tests;
