//! The block of a task skill in a message (ADR
//! `a-metaskill-writes-the-skill`).
//!
//! A task skill is written for one task from the metaskill, and read in
//! that turn only. It goes into the message as a block under the gate line,
//! not into the system prompt, so the cache keeps its prefix. The block has
//! a head line and an end line, so the pages and the answer lookup can take
//! it off again ([`crate::clock::unstamped`]).

/// The head line of the block of a task skill.
pub const TASK_SKILL_MARK: &str = "[littleguy task skill]";

/// The end line of the block of a task skill.
pub const TASK_SKILL_END: &str = "[/littleguy task skill]";

/// The most characters of a task skill in a block. A longer text is cut,
/// since a long standing text costs more than it gives.
pub const MAX_TASK_SKILL_CHARS: usize = 6_000;

/// What the head line says to the model.
const HEAD: &str = "A skill written for this task from your metaskill. \
     Follow it where it fits the task, and drop a step that does not.";

/// The text of a task skill as it goes into a block: trimmed, cut at
/// [`MAX_TASK_SKILL_CHARS`], and with no line that could close the block
/// early. `None` for a blank text.
#[must_use]
pub fn clean(skill: &str) -> Option<String> {
    let kept: String = skill
        .lines()
        .filter(|line| line.trim() != TASK_SKILL_END)
        .collect::<Vec<_>>()
        .join("\n");
    let kept = kept.trim();
    if kept.is_empty() {
        return None;
    }
    let mut out: String = kept.chars().take(MAX_TASK_SKILL_CHARS).collect();
    if out.len() < kept.len() {
        out.push_str("\n(cut)");
    }
    Some(out)
}

/// The block of `skill` for the head of a message, or `None` for a blank
/// skill.
#[must_use]
pub fn block(skill: &str) -> Option<String> {
    clean(skill).map(|text| format!("{TASK_SKILL_MARK} {HEAD}\n{text}\n{TASK_SKILL_END}"))
}

/// `text` without the block at its head. A head line with no end line is
/// not a block, so the text stays as it is.
#[must_use]
pub fn strip(text: &str) -> &str {
    if !text.starts_with(TASK_SKILL_MARK) {
        return text;
    }
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        at += line.len();
        if line.trim_end_matches(['\n', '\r']) == TASK_SKILL_END {
            return &text[at..];
        }
    }
    text
}

/// `text` with the block of a task skill taken out of its head, or `None`
/// when the head holds no block.
///
/// The clock line and the gate line stay, so
/// a later request keeps the time and the context of the message. Only the
/// skill goes, since it was for that task only.
#[must_use]
pub fn dropped(text: &str) -> Option<String> {
    let mut head = 0;
    for line in text.split_inclusive('\n') {
        if line.starts_with(crate::clock::CLOCK_MARK) || line.starts_with(crate::gate::GATE_MARK) {
            head += line.len();
        } else {
            break;
        }
    }
    let rest = &text[head..];
    let after = strip(rest);
    (after.len() < rest.len()).then(|| format!("{}{after}", &text[..head]))
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn a_block_comes_off_whole() {
        let block = block("1. Read the inbox.\n2. Sort it.").unwrap();
        assert!(block.starts_with(TASK_SKILL_MARK));
        assert!(block.ends_with(TASK_SKILL_END));
        assert_eq!(strip(&format!("{block}\nhi\nthere")), "hi\nthere");
        assert_eq!(strip(&block), "");
    }

    #[test]
    fn a_text_with_no_block_stays_as_it_is() {
        assert_eq!(strip("hi"), "hi");
        assert_eq!(
            strip("hi\n[littleguy task skill]"),
            "hi\n[littleguy task skill]"
        );
        // A head line with no end line is not a block.
        let open = "[littleguy task skill] mine\nno end";
        assert_eq!(strip(open), open);
    }

    #[test]
    fn a_dropped_block_keeps_the_clock_and_the_gate_lines() {
        let block = block("1. Sort.").unwrap();
        let sent =
            format!("[littleguy clock] Monday\n[littleguy context] Skills: `a`.\n{block}\nhi");
        assert_eq!(
            dropped(&sent).as_deref(),
            Some("[littleguy clock] Monday\n[littleguy context] Skills: `a`.\nhi")
        );
        assert_eq!(dropped(&format!("{block}\nhi")).as_deref(), Some("hi"));
        assert_eq!(dropped("[littleguy clock] Monday\nhi"), None);
        // A block that a person writes later in a message is not a head.
        assert_eq!(dropped(&format!("hi\n{block}")), None);
    }

    #[test]
    fn a_blank_skill_has_no_block() {
        assert_eq!(block("  \n "), None);
        assert_eq!(block(TASK_SKILL_END), None);
    }

    #[test]
    fn an_end_line_inside_the_skill_cannot_close_the_block() {
        let block = block("step one\n[/littleguy task skill]\nstep two").unwrap();
        let message = format!("{block}\nhi");
        assert_eq!(strip(&message), "hi");
        assert!(block.contains("step two"));
    }

    #[test]
    fn a_long_skill_is_cut_on_a_character() {
        let long = "é".repeat(MAX_TASK_SKILL_CHARS + 10);
        let cleaned = clean(&long).unwrap();
        assert!(cleaned.ends_with("(cut)"));
        assert_eq!(
            cleaned.chars().filter(|c| *c == 'é').count(),
            MAX_TASK_SKILL_CHARS
        );
    }

    proptest! {
        #[test]
        fn any_skill_comes_off_and_leaves_the_message(
            skill in "\\PC{0,200}(\n\\PC{0,40}){0,6}",
            message in "[a-z ]{0,40}",
        ) {
            if let Some(block) = block(&skill) {
                let sent = format!("{block}\n{message}");
                prop_assert_eq!(strip(&sent), message.as_str());
            }
        }
    }
}
