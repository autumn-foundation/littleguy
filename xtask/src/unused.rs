//! `cargo xtask unused-deps`: the dependencies that no shipped code uses.
//!
//! A `[dependencies]` entry that only a test uses belongs in
//! `[dev-dependencies]`, and an entry that nothing uses belongs nowhere.
//! The compiler knows both: the lint `unused_crate_dependencies` names each
//! crate that a target links and never uses. So the check needs no tool
//! beyond clippy, and it cannot miss a use that a text search would miss.
//!
//! The command builds only the library and the binaries, with no test, so
//! a use in a test does not count. The lint looks at one target at a time,
//! and the targets of a package share one manifest. So a dependency fails
//! the check only when every target of its package leaves it unused.
//!
//! Every feature is on, so an optional dependency counts as used when any
//! feature uses it. The check sees only the code of the platform that it
//! runs on.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde_json::Value;
use smop::prelude::*;

/// The lint that finds them.
const LINT: &str = "unused_crate_dependencies";

/// The crates that each manifest names and no target of it uses.
type Unused = BTreeMap<String, BTreeSet<String>>;

/// The part of the workspace to check.
#[derive(Debug, Clone, Copy)]
pub enum Scope<'a> {
    /// Every member but this one.
    Without(&'a str),
    /// This member alone.
    Only(&'a str),
}

/// The cargo arguments of the check.
fn args(scope: Scope<'_>) -> Vec<&str> {
    let mut args = vec!["clippy"];
    match scope {
        Scope::Without(member) => args.extend(["--workspace", "--exclude", member]),
        Scope::Only(member) => args.extend(["-p", member]),
    }
    args.extend(["--lib", "--bins", "--all-features", "--locked"]);
    args.extend(["--message-format", "json"]);
    args.extend(["--", "-W", LINT]);
    args
}

/// The crate name in the text of the lint, between its first backticks.
fn crate_name(message: &str) -> Option<&str> {
    message.split('`').nth(1)
}

/// Reads the messages that cargo prints, one JSON object per line.
fn parse(messages: &str) -> Result<Unused> {
    // For each manifest, each target with the crates that it leaves unused.
    let mut targets: BTreeMap<String, BTreeMap<String, BTreeSet<String>>> = BTreeMap::new();
    for line in messages.lines().filter(|line| line.starts_with('{')) {
        let value: Value = serde_json::from_str(line).context("cargo printed a broken message")?;
        let reason = value["reason"].as_str();
        if !matches!(reason, Some("compiler-artifact" | "compiler-message")) {
            continue;
        }
        let kind = value["target"]["kind"][0].as_str().unwrap_or_default();
        let (Some(manifest), Some(target)) = (
            value["manifest_path"].as_str(),
            value["target"]["name"].as_str(),
        ) else {
            continue;
        };
        if kind == "custom-build" {
            continue;
        }
        let unused = targets
            .entry(manifest.to_owned())
            .or_default()
            .entry(format!("{kind} {target}"))
            .or_default();
        if value["message"]["code"]["code"].as_str() == Some(LINT) {
            let text = value["message"]["message"].as_str().unwrap_or_default();
            let name = crate_name(text).with_context(|| format!("no crate name in: {text}"))?;
            unused.insert(name.to_owned());
        }
    }
    Ok(targets
        .into_iter()
        .filter_map(|(manifest, targets)| {
            let unused = targets.into_values().reduce(|a, b| &a & &b)?;
            (!unused.is_empty()).then_some((manifest, unused))
        })
        .collect())
}

/// The errors of a build that failed, as the compiler renders them.
fn errors(messages: &str) -> String {
    messages
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|value| value["message"]["level"].as_str() == Some("error"))
        .filter_map(|value| value["message"]["rendered"].as_str().map(str::to_owned))
        .collect()
}

/// Checks that shipped code uses each dependency of the members in `scope`.
pub fn check(root: &Path, scope: Scope<'_>) -> Result<()> {
    let built = sh::cargo()
        .args(args(scope))
        .dir(root)
        .echo()
        .output_raw()?;
    let messages = String::from_utf8_lossy(&built.stdout);
    if !built.status.success() {
        eprint!(
            "{}{}",
            String::from_utf8_lossy(&built.stderr),
            errors(&messages)
        );
        bail!("the build of the dependency check failed");
    }
    let unused = parse(&messages)?;
    let count: usize = unused.values().map(BTreeSet::len).sum();
    println!("unused dependencies {count}");
    if count == 0 {
        return Ok(());
    }
    for (manifest, crates) in &unused {
        let manifest = Path::new(manifest);
        let manifest = manifest.strip_prefix(root).unwrap_or(manifest).display();
        for name in crates {
            println!("  {manifest}: {name}");
        }
    }
    bail!(
        "no shipped code uses these dependencies: remove each one, or move it \
         to [dev-dependencies] when a test uses it"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn artifact(manifest: &str, kind: &str, name: &str) -> String {
        serde_json::json!({
            "reason": "compiler-artifact",
            "manifest_path": manifest,
            "target": {"kind": [kind], "name": name},
        })
        .to_string()
    }

    fn message(manifest: &str, kind: &str, name: &str, code: &str, text: &str) -> String {
        serde_json::json!({
            "reason": "compiler-message",
            "manifest_path": manifest,
            "target": {"kind": [kind], "name": name},
            "message": {"level": "warning", "code": {"code": code}, "message": text, "rendered": text},
        })
        .to_string()
    }

    fn unused(manifest: &str, kind: &str, name: &str, dep: &str) -> String {
        let text = format!("extern crate `{dep}` is unused in crate `{name}`");
        message(manifest, kind, name, LINT, &text)
    }

    #[test]
    fn a_crate_that_no_target_uses_is_unused() {
        let lines = [
            unused("/a/Cargo.toml", "lib", "a", "chrono"),
            artifact("/a/Cargo.toml", "lib", "a"),
        ];
        let found = parse(&lines.join("\n")).unwrap();
        assert_eq!(found.len(), 1);
        assert!(found["/a/Cargo.toml"].contains("chrono"));
    }

    #[test]
    fn a_crate_that_one_target_uses_is_used() {
        let lines = [
            unused("/a/Cargo.toml", "lib", "a", "clap"),
            unused("/a/Cargo.toml", "lib", "a", "tempfile"),
            artifact("/a/Cargo.toml", "lib", "a"),
            unused("/a/Cargo.toml", "bin", "a", "tempfile"),
            artifact("/a/Cargo.toml", "bin", "a"),
        ];
        let found = parse(&lines.join("\n")).unwrap();
        assert_eq!(found["/a/Cargo.toml"], BTreeSet::from(["tempfile".into()]));
    }

    #[test]
    fn a_target_with_no_warning_uses_every_crate() {
        let lines = [
            unused("/a/Cargo.toml", "lib", "a", "clap"),
            artifact("/a/Cargo.toml", "lib", "a"),
            artifact("/a/Cargo.toml", "bin", "a"),
        ];
        assert_eq!(parse(&lines.join("\n")).unwrap(), Unused::new());
    }

    #[test]
    fn a_build_script_and_another_lint_do_not_count() {
        let lines = [
            "not a message".to_owned(),
            r#"{"reason":"build-finished","success":true}"#.to_owned(),
            message(
                "/a/Cargo.toml",
                "lib",
                "a",
                "dead_code",
                "`x` is never used",
            ),
            unused("/a/Cargo.toml", "lib", "a", "chrono"),
            artifact("/a/Cargo.toml", "lib", "a"),
            artifact("/a/Cargo.toml", "custom-build", "build-script-build"),
        ];
        let found = parse(&lines.join("\n")).unwrap();
        assert_eq!(found["/a/Cargo.toml"], BTreeSet::from(["chrono".into()]));
    }

    #[test]
    fn a_broken_message_fails() {
        assert!(parse("{\"reason\":").is_err());
    }

    #[test]
    fn the_check_builds_no_test_and_every_feature() {
        for scope in [Scope::Without("brain"), Scope::Only("brain")] {
            let args = args(scope);
            assert!(args.contains(&"--lib") && args.contains(&"--bins"));
            assert!(args.contains(&"--all-features") && args.contains(&"--locked"));
            assert!(!args.contains(&"--all-targets"));
        }
        assert!(
            args(Scope::Without("brain"))
                .windows(2)
                .any(|pair| pair == ["--exclude", "brain"])
        );
    }
}
