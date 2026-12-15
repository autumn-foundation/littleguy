//! The bullet labels of `README.md`.
//!
//! An item of a list can start with a bold label, such as `- **Cancel.**`.
//! A reader scans the labels to find an item. Two items of one list with
//! the same label hide the second item. `cargo xtask labels`,
//! `cargo xtask ci` and a test run `check`, so CI refuses a list that
//! repeats a label.
//!
//! The check reads the items that start a line with `- ` or `* `. A list
//! ends at the first line that is not such an item, not blank and not
//! indented. Labels match with case and a last `.` or `:` ignored. The
//! check skips code blocks, numbered lists and nested lists.

use std::collections::BTreeMap;
use std::path::Path;

use smop::prelude::*;

/// The page that the check reads, from the repository root.
const README: &str = "README.md";
/// The marks that start an item.
const ITEMS: [&str; 2] = ["- ", "* "];
/// The start and the end of a code block.
const FENCE: &str = "```";
/// The marks around a bold label.
const BOLD: &str = "**";

/// The label of an item line, or `None` when the line is not an item with
/// a bold label.
fn label(line: &str) -> Option<&str> {
    let rest = ITEMS.iter().find_map(|item| line.strip_prefix(item))?;
    let (label, _) = rest.strip_prefix(BOLD)?.split_once(BOLD)?;
    Some(label)
}

/// The form of `label` that two labels share when they match.
fn key(label: &str) -> String {
    label
        .trim()
        .trim_end_matches(['.', ':'])
        .trim_end()
        .to_lowercase()
}

/// True when `line` keeps the list open: an item, a blank line or an
/// indented line.
fn in_list(line: &str) -> bool {
    line.trim().is_empty()
        || line.starts_with([' ', '\t'])
        || ITEMS.iter().any(|item| line.starts_with(item))
}

/// Each item of `text` whose label an earlier item of its list has, as
/// `(line, label, first line)`. Lines count from 1.
fn repeats(text: &str) -> Vec<(usize, String, usize)> {
    let mut found = Vec::new();
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    let mut fenced = false;
    for (index, line) in text.lines().enumerate() {
        let number = index + 1;
        if line.trim_start().starts_with(FENCE) {
            fenced = !fenced;
            seen.clear();
            continue;
        }
        if fenced {
            continue;
        }
        if !in_list(line) {
            seen.clear();
            continue;
        }
        let Some(label) = label(line) else {
            continue;
        };
        if let Some(first) = seen.get(&key(label)) {
            found.push((number, label.to_string(), *first));
        } else {
            seen.insert(key(label), number);
        }
    }
    found
}

/// Checks that no list of `README.md` repeats a bullet label.
pub fn check(root: &Path) -> Result<()> {
    let text = fs::read_string(root.join(README))?;
    let found = repeats(&text);
    if found.is_empty() {
        println!("{README}: no list repeats a bullet label");
        return Ok(());
    }
    for (line, label, first) in &found {
        eprintln!("{README}:{line}: the label **{label}** is also at line {first}");
    }
    bail!("{} bullet labels repeat in {README}", found.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_label_twice_in_one_list_is_a_repeat() {
        let text =
            "Intro.\n\n- **Text.** One.\n  more.\n\n- **Cancel.** Two.\n- **Text.** Three.\n";
        assert_eq!(repeats(text), [(7, "Text.".to_string(), 3)]);
    }

    #[test]
    fn a_label_in_another_list_is_no_repeat() {
        let text = "- **Text.** One.\n\nA paragraph.\n\n- **Text.** Two.\n";
        assert_eq!(repeats(text), []);
    }

    #[test]
    fn an_item_with_no_label_keeps_the_list() {
        let text = "- **Text.** One.\n- plain item\n- **Text.** Two.\n";
        assert_eq!(repeats(text), [(3, "Text.".to_string(), 1)]);
    }

    #[test]
    fn case_and_a_last_stop_do_not_hide_a_repeat() {
        let text = "- **Commands.** One.\n* **commands** Two.\n\tmore.\r\n- **Commands:** Three.\n";
        assert_eq!(
            repeats(text),
            [
                (2, "commands".to_string(), 1),
                (4, "Commands:".to_string(), 1)
            ]
        );
    }

    #[test]
    fn a_code_block_is_not_a_list() {
        let text = "```md\n- **Text.** One.\n- **Text.** Two.\n```\n";
        assert_eq!(repeats(text), []);
    }

    #[test]
    fn an_open_label_is_no_label() {
        assert_eq!(label("- **Text. One."), None);
        assert_eq!(label("- Text."), None);
        assert_eq!(label("* **Text.** One."), Some("Text."));
    }

    #[test]
    fn the_readme_repeats_no_bullet_label() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let result = check(&root);
        assert!(result.is_ok(), "{result:?}");
    }
}
