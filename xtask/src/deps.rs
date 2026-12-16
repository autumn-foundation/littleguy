//! `cargo xtask deps`: the dependency ledger, read from `Cargo.lock`.
//!
//! The lockfile is the graph that CI builds, since every cargo call of
//! `cargo xtask` passes `--locked`. So the counts here rerun the same on
//! any checkout, with no tool beyond this crate. The command reports the
//! packages, where each comes from, and each crate that the graph holds
//! at more than one version. `cargo tree -i <name>@<version>` then names
//! what pulls each copy.
//!
//! A change to the graph states these counts before and after it.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use smop::prelude::*;

/// Where a locked package comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// A member of this workspace: the lockfile gives it no source.
    Workspace,
    /// A registry, such as crates.io.
    Registry,
    /// A git repository.
    Git,
    /// Any other source, such as a local registry.
    Other,
}

impl Source {
    fn of(source: Option<&str>) -> Self {
        match source {
            None => Self::Workspace,
            Some(s) if s.starts_with("registry+") || s.starts_with("sparse+") => Self::Registry,
            Some(s) if s.starts_with("git+") => Self::Git,
            Some(_) => Self::Other,
        }
    }
}

/// One `[[package]]` of the lockfile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Package {
    /// The crate name.
    pub name: String,
    /// The locked version.
    pub version: String,
    /// Where it comes from.
    pub source: Source,
}

/// The counts of a lockfile.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Ledger {
    /// Every locked package.
    pub packages: usize,
    /// The members of this workspace.
    pub workspace: usize,
    /// The packages from a registry.
    pub registry: usize,
    /// The packages from git.
    pub git: usize,
    /// Each crate name locked at more than one version, with its versions
    /// in lockfile order.
    pub duplicates: BTreeMap<String, Vec<String>>,
}

impl Ledger {
    /// The extra copies: a crate at three versions counts two.
    #[must_use]
    pub fn extra_copies(&self) -> usize {
        self.duplicates.values().map(|v| v.len() - 1).sum()
    }
}

/// Reads the packages of a lockfile.
pub fn parse(lock: &str) -> Result<Vec<Package>> {
    let value: toml::Table = toml::from_str(lock).context("Cargo.lock is not TOML")?;
    let Some(packages) = value.get("package").and_then(toml::Value::as_array) else {
        return Ok(Vec::new());
    };
    packages
        .iter()
        .map(|package| {
            let field = |key: &str| package.get(key).and_then(toml::Value::as_str);
            Ok(Package {
                name: field("name").context("a package has no name")?.to_owned(),
                version: field("version")
                    .context("a package has no version")?
                    .to_owned(),
                source: Source::of(field("source")),
            })
        })
        .collect()
}

/// Counts the packages.
#[must_use]
pub fn ledger(packages: &[Package]) -> Ledger {
    let mut ledger = Ledger {
        packages: packages.len(),
        ..Ledger::default()
    };
    let mut versions: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for package in packages {
        match package.source {
            Source::Workspace => ledger.workspace += 1,
            Source::Registry => ledger.registry += 1,
            Source::Git => ledger.git += 1,
            Source::Other => {}
        }
        versions
            .entry(&package.name)
            .or_default()
            .push(package.version.clone());
    }
    ledger.duplicates = versions
        .into_iter()
        .filter(|(_, v)| v.len() > 1)
        .map(|(name, v)| (name.to_owned(), v))
        .collect();
    ledger
}

/// The report that `cargo xtask deps` prints.
#[must_use]
pub fn render(ledger: &Ledger) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "packages   {}", ledger.packages);
    let _ = writeln!(out, "workspace  {}", ledger.workspace);
    let _ = writeln!(out, "registry   {}", ledger.registry);
    let _ = writeln!(out, "git        {}", ledger.git);
    let _ = writeln!(
        out,
        "duplicates {} crates, {} extra copies",
        ledger.duplicates.len(),
        ledger.extra_copies()
    );
    for (name, versions) in &ledger.duplicates {
        let _ = writeln!(out, "  {name} {}", versions.join(", "));
    }
    out
}

/// Prints the ledger of the lockfile at `root`.
pub fn print(root: &Path) -> Result<()> {
    let lock = fs::read_string(root.join("Cargo.lock"))?;
    print!("{}", render(&ledger(&parse(&lock)?)));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOCK: &str = r#"
version = 4

[[package]]
name = "app"
version = "0.1.0"
dependencies = ["rand 0.8.5", "rand 0.9.0"]

[[package]]
name = "rand"
version = "0.8.5"
source = "registry+https://github.com/rust-lang/crates.io-index"

[[package]]
name = "rand"
version = "0.9.0"
source = "registry+https://github.com/rust-lang/crates.io-index"

[[package]]
name = "rand"
version = "0.10.0"
source = "sparse+https://index.crates.io/"

[[package]]
name = "forked"
version = "1.0.0"
source = "git+https://example.com/forked?rev=abc#abc123"
"#;

    #[test]
    fn it_counts_each_source() {
        let ledger = ledger(&parse(LOCK).unwrap());
        assert_eq!(ledger.packages, 5);
        assert_eq!(ledger.workspace, 1);
        assert_eq!(ledger.registry, 3);
        assert_eq!(ledger.git, 1);
    }

    #[test]
    fn a_crate_at_three_versions_is_two_extra_copies() {
        let ledger = ledger(&parse(LOCK).unwrap());
        assert_eq!(ledger.duplicates.len(), 1);
        assert_eq!(ledger.duplicates["rand"], vec!["0.8.5", "0.9.0", "0.10.0"]);
        assert_eq!(ledger.extra_copies(), 2);
    }

    #[test]
    fn a_lockfile_with_no_packages_is_empty() {
        let ledger = ledger(&parse("version = 4\n").unwrap());
        assert_eq!(ledger, Ledger::default());
        assert!(render(&ledger).contains("duplicates 0 crates, 0 extra copies"));
    }

    #[test]
    fn a_package_without_a_version_fails() {
        assert!(parse("[[package]]\nname = \"x\"\n").is_err());
    }

    #[test]
    fn the_report_lists_each_duplicate() {
        let report = render(&ledger(&parse(LOCK).unwrap()));
        assert!(report.contains("packages   5"));
        assert!(report.contains("  rand 0.8.5, 0.9.0, 0.10.0"));
    }

    #[test]
    fn the_committed_lockfile_parses() {
        let lock = std::fs::read_to_string(crate::repo_root().join("Cargo.lock")).unwrap();
        let ledger = ledger(&parse(&lock).unwrap());
        assert!(ledger.workspace >= 8, "every member is locked");
    }
}
