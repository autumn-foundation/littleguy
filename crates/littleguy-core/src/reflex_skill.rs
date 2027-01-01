//! The reflexes that a skill brings (ADR `a-reflex-answers-a-move`).
//!
//! They stand in the body of its `SKILL.md`, in one fenced block:
//!
//! ````markdown
//! ```reflexes
//! [[reflex]]
//! name = "linker-fails"
//! when = { move = "fails", command = "cargo *", output = "linking with .* failed" }
//! ```
//! ````
//!
//! The body is what the vet, the evals, a merge and a share read. So each of
//! them covers the reflexes too, and a change of one is a change of the
//! skill.
//!
//! With no `then`, the reflex names its skill. A skill can also `say` a
//! fixed text. It never asks a tool: that would send the words of the
//! assistant out with nobody there.

use serde::Deserialize;

use crate::reflex_rules::{RawAim, RawReflex, RawThen, RawWhen, Reflex, reflexes};

/// The word after the fence of the block.
pub const FENCE: &str = "reflexes";

/// The most reflexes of one skill.
pub const MAX_PER_SKILL: usize = 4;

/// The block as TOML.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Block {
    #[serde(default)]
    reflex: Vec<RawOwn>,
}

/// One reflex of a skill.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawOwn {
    name: String,
    when: RawWhen,
    then: Option<RawThen>,
    expect: Option<RawAim>,
    expect_none: Option<RawAim>,
}

/// The reflexes in `body`, the body of the skill `skill`. Each one has the
/// name `<skill>/<name>`, so two skills can use one name.
///
/// # Errors
///
/// Returns why the block is not valid, for the author of the skill.
pub fn of_skill(skill: &str, body: &str) -> Result<Vec<Reflex>, String> {
    let fail = |reason: &str| format!("its `{FENCE}` block: {reason}");
    let Some(block) = block(body).map_err(fail)? else {
        return Ok(Vec::new());
    };
    let raw: Block = toml::from_str(&block).map_err(|error| fail(error.message()))?;
    if raw.reflex.is_empty() {
        return Err(fail("it holds no `[[reflex]]`"));
    }
    if raw.reflex.len() > MAX_PER_SKILL {
        return Err(fail(&format!(
            "a skill brings at most {MAX_PER_SKILL} reflexes"
        )));
    }
    let rules = raw
        .reflex
        .into_iter()
        .map(|own| {
            let then = match own.then {
                None => RawThen::skill(skill),
                Some(then) if then.only_says() => then,
                Some(_) => {
                    return Err(fail(&format!(
                        "{:?}: `then` takes only `say` in a skill. Leave `then` out, and the \
                         reflex names the skill",
                        own.name
                    )));
                }
            };
            Ok(RawReflex::new(
                own.name,
                own.when,
                then,
                own.expect,
                own.expect_none,
            ))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut rules = reflexes(rules).map_err(|reason| fail(&reason))?;
    for rule in &mut rules {
        rule.name = format!("{skill}/{}", rule.name);
    }
    Ok(rules)
}

/// The text of the block of `body`. A block inside another fence is an
/// example, and does not count.
fn block(body: &str) -> Result<Option<String>, &'static str> {
    /// A fence that is open: its character, its length, and whether it is
    /// the block.
    struct Open {
        mark: char,
        length: usize,
        ours: bool,
    }
    let mut open: Option<Open> = None;
    let mut found: Option<String> = None;
    for line in body.lines() {
        let fence = fence(line);
        match (&open, fence) {
            (None, Some((mark, length, info))) => {
                let ours = info == FENCE;
                if ours && found.is_some() {
                    return Err("a skill has one such block");
                }
                if ours {
                    found = Some(String::new());
                }
                open = Some(Open { mark, length, ours });
            }
            (Some(now), Some((mark, length, ""))) if mark == now.mark && length >= now.length => {
                open = None;
            }
            (Some(Open { ours: true, .. }), _) => {
                if let Some(text) = &mut found {
                    text.push_str(line);
                    text.push('\n');
                }
            }
            _ => {}
        }
    }
    if open.is_some_and(|open| open.ours) {
        return Err("its fence does not close");
    }
    Ok(found)
}

/// The fence of `line`: its character, its length and the word after it.
fn fence(line: &str) -> Option<(char, usize, &str)> {
    let text = line.trim_start_matches(' ');
    if line.len() - text.len() > 3 {
        return None;
    }
    let mark = text.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let rest = text.trim_start_matches(mark);
    let length = text.len() - rest.len();
    (length >= 3).then(|| (mark, length, rest.trim()))
}

#[cfg(test)]
mod tests;
