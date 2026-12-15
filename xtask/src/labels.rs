//! The bullet labels of `README.md`.
//!
//! An item of a list can start with a bold label, such as `- **Cancel.**`.
//! A reader scans the labels to find an item. Two items of one list with
//! the same label hide the second item. `cargo xtask ci` and a test run
//! `check`, so CI refuses a list that repeats a label.
//!
//! A list ends at the first line that is not an item, not blank and not
//! indented.

use std::collections::BTreeMap;
use std::path::Path;

use smop::prelude::*;

/// The page that the check reads, from the repository root.
const README: &str = "README.md";
/// The start of an item with a bold label.
const ITEM: &str = "- **";

/// Each item of `text` whose label an earlier item of its list has, as
/// `(line, label, first line)`. Lines count from 1.
fn repeats(text: &str) -> Vec<(usize, String, usize)> {
    let mut found = Vec::new();
    let mut seen: BTreeMap<&str, usize> = BTreeMap::new();
    for (index, line) in text.lines().enumerate() {
        let number = index + 1;
        if let Some(rest) = line.strip_prefix(ITEM) {
            let Some(label) = rest.split("**").next() else {
                continue;
            };
            if let Some(first) = seen.get(label) {
                found.push((number, label.to_string(), *first));
            } else {
                seen.insert(label, number);
            }
        } else if !line.trim().is_empty() && !line.starts_with(' ') && !line.starts_with("- ") {
            seen.clear();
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
        assert!(repeats(text).is_empty());
    }

    #[test]
    fn an_item_with_no_label_keeps_the_list() {
        let text = "- **Text.** One.\n- plain item\n- **Text.** Two.\n";
        assert_eq!(repeats(text), [(3, "Text.".to_string(), 1)]);
    }

    #[test]
    fn the_readme_repeats_no_bullet_label() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let result = check(&root);
        assert!(result.is_ok(), "{result:?}");
    }
}
