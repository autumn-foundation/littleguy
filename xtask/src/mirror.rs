//! `cargo xtask mirror`: check that each Verus mirror body matches the Rust
//! kernel that it claims to mirror.
//!
//! Each `// mirror: <path> <key>` line names the kernel file that holds the
//! body; the mirror file need not have the same name. A body that the two
//! files share sits between `// mirror-begin <key>` and `// mirror-end <key>`.
//! Verus proves the mirror, and the doc comment of each kernel says the
//! mirror is the kernel -- but until this command nothing compared the two.
//! A change to a kernel left the proof true of a body that no longer ships,
//! and `cargo xtask verus` still passed.
//!
//! A block with no key after `mirror-begin` is keyed by the empty string, so
//! an unkeyed pair matches its own counterpart.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use smop::prelude::*;

const MIRRORS: &str = "formal/verus/src";

/// The markers around a shared body.
const BEGIN: &str = "// mirror-begin";
const END: &str = "// mirror-end";

/// The words of `line` before its `//` comment.
///
/// A `//` inside a string literal would cut the line short. No mirror body
/// holds one, and a body that did would be compared wrongly rather than
/// passed wrongly: the two sides are cut the same way.
fn words_of(line: &str) -> impl Iterator<Item = &str> {
    line.split("//").next().unwrap_or("").split_whitespace()
}

/// The bodies between the markers of `text`, as their words joined by one
/// space.
///
/// Two bodies match when their words match, so indentation, a comment and a
/// line break make no difference. A block that is opened and never closed is
/// not a body, so it cannot match.
#[must_use]
pub fn bodies(text: &str) -> BTreeMap<String, String> {
    let mut bodies = BTreeMap::new();
    let mut open: Option<(String, Vec<&str>)> = None;
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix(BEGIN) {
            let key = rest.split_whitespace().next().unwrap_or("");
            open = Some((key.to_string(), Vec::new()));
            continue;
        }
        if trimmed.starts_with(END) {
            if let Some((key, body)) = open.take() {
                bodies.insert(key, body.join(" "));
            }
            continue;
        }
        if let Some((_, body)) = open.as_mut() {
            body.extend(words_of(line));
        }
    }
    bodies
}

/// The kernel path named by the mirror's `// mirror:` lines.
fn kernel_of(text: &str) -> Option<&str> {
    text.lines().find_map(|line| {
        line.trim()
            .strip_prefix("// mirror:")
            .and_then(|rest| rest.split_whitespace().next())
    })
}

/// The `.rs` files of `dir`, in order, or `None` when it cannot be read.
fn rust_files(dir: &Path) -> Option<Vec<PathBuf>> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .filter_map(std::result::Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == OsStr::new("rs")))
        .collect();
    files.sort();
    Some(files)
}

/// The text of `path`, or `None` when it cannot be read.
fn text_of(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

/// Checks every mirror body against the kernel that it mirrors.
pub fn check(root: &Path) -> Result<()> {
    let mirrors = root.join(MIRRORS);
    let Some(files) = rust_files(&mirrors) else {
        bail!("cannot read {}", mirrors.display());
    };
    let mut checked = 0_usize;
    let mut compared = 0_usize;
    for mirror in files {
        let Some(file_name) = mirror.file_name() else {
            continue;
        };
        if file_name == OsStr::new("lib.rs") {
            continue;
        }
        let Some(mirror_text) = text_of(&mirror) else {
            bail!("cannot read {}", mirror.display());
        };
        let mirrored = bodies(&mirror_text);
        if mirrored.is_empty() {
            continue;
        }
        let Some(kernel) = kernel_of(&mirror_text) else {
            bail!("{} names no kernel in a // mirror: line", mirror.display());
        };
        let kernel = root.join(kernel);
        let Some(kernel_text) = text_of(&kernel) else {
            bail!(
                "{} mirrors {}, which is missing",
                mirror.display(),
                kernel.display()
            );
        };
        let shipped = bodies(&kernel_text);
        for (key, want) in &mirrored {
            let shown = if key.is_empty() { "(unkeyed)" } else { key };
            if !shipped.contains_key(key) {
                bail!("{} has no mirror-begin {shown}", kernel.display());
            }
            if shipped.get(key) != Some(want) {
                bail!(
                    "{} no longer matches {} at {shown}",
                    kernel.display(),
                    mirror.display()
                );
            }
            checked += 1;
        }
        compared += 1;
    }
    if checked == 0 {
        bail!(
            "no mirror body under {}: the markers are gone",
            mirrors.display()
        );
    }
    println!("{checked} mirror bodies match, in {compared} files");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_body_is_the_words_between_its_markers() {
        let text = "fn f() {\n    // mirror-begin g\n    a  ||  b\n    // mirror-end g\n}\n";
        assert_eq!(bodies(text).get("g").map(String::as_str), Some("a || b"));
    }

    #[test]
    fn indentation_and_a_comment_do_not_change_a_body() {
        let left = "// mirror-begin g\n  (97 <= b && b <= 122) || b == 45\n// mirror-end g\n";
        let right = "    // mirror-begin g\n        (97 <= b && b <= 122) || b == 45 // the letters\n    // mirror-end g\n";
        assert_eq!(bodies(left), bodies(right));
    }

    #[test]
    fn a_changed_body_is_a_different_body() {
        let left = "// mirror-begin g\nb == 45\n// mirror-end g\n";
        let right = "// mirror-begin g\nb == 46\n// mirror-end g\n";
        assert_ne!(bodies(left), bodies(right));
    }

    #[test]
    fn an_unkeyed_block_is_keyed_by_the_empty_string() {
        let text = "// mirror-begin\nif !enabled {\n// mirror-end\n";
        assert_eq!(
            bodies(text).get("").map(String::as_str),
            Some("if !enabled {")
        );
    }

    #[test]
    fn a_mirror_can_live_under_another_name() {
        let text = "// mirror: crates/littleguy-core/src/conflict.rs needs_call\n";
        assert_eq!(
            kernel_of(text),
            Some("crates/littleguy-core/src/conflict.rs")
        );
    }

    #[test]
    fn the_repository_mirrors_match() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let result = check(&root);
        assert!(result.is_ok(), "{result:?}");
    }

    #[test]
    fn a_changed_repository_body_fails_the_check() {
        let root = tempfile::tempdir().expect("temporary repository");
        let mirror_dir = root.path().join("formal/verus/src");
        let kernel_dir = root.path().join("crates/littleguy-core/src");
        std::fs::create_dir_all(&mirror_dir).expect("mirror directory");
        std::fs::create_dir_all(&kernel_dir).expect("kernel directory");
        let mirror = "// mirror: crates/littleguy-core/src/conflict.rs needs_call\n\
                      // mirror-begin needs_call\nover_floor > 0\n// mirror-end needs_call\n";
        let kernel = "// mirror-begin needs_call\nover_floor > 1\n// mirror-end needs_call\n";
        std::fs::write(mirror_dir.join("conflict_gate.rs"), mirror).expect("mirror");
        std::fs::write(kernel_dir.join("conflict.rs"), kernel).expect("kernel");

        let error = check(root.path()).expect_err("the drift must fail");
        assert!(error.to_string().contains("no longer matches"));
    }

    #[test]
    fn an_unclosed_block_is_not_a_body() {
        assert!(bodies("// mirror-begin g\nb == 45\n").is_empty());
    }
}
