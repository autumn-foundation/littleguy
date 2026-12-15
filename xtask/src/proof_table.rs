//! The proof table of `formal/verus/README.md`.
//!
//! The table has one row for each proof module. A proof with no row is a
//! proof that a reader cannot find. A row with a wrong kernel sends the
//! reader to the wrong code. `cargo xtask mirror` and a test run `check`,
//! so CI refuses a table that drifts from the proofs.
//!
//! The rows are in the order of their module names. So each new row has
//! one correct place.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::path::Path;

use smop::prelude::*;

/// The page that holds the table, from the repository root.
const README: &str = "formal/verus/README.md";
/// The folder of the proofs, from the repository root.
const SRC: &str = "formal/verus/src";
/// The crate root that declares each proof module.
const LIB: &str = "lib.rs";
/// The start of a row of the table.
const ROW: &str = "| `src/";

/// One row of the table.
#[derive(Debug, PartialEq, Eq)]
struct Row {
    /// The line of the row, from 1.
    line: usize,
    /// The proof module that the row names.
    module: String,
    /// The kernel files in the `Mirrors` column.
    kernels: BTreeSet<String>,
}

/// The modules that `lib` declares with `pub mod`.
fn modules(lib: &str) -> BTreeSet<String> {
    lib.lines()
        .filter_map(|line| line.trim().strip_prefix("pub mod "))
        .filter_map(|rest| rest.strip_suffix(';'))
        .map(|name| name.trim().to_string())
        .collect()
}

/// The words of `cell` between backticks.
fn quoted(cell: &str) -> impl Iterator<Item = &str> {
    cell.split('`').skip(1).step_by(2)
}

/// The cells of a row: proof, mirrors and property.
const CELLS: usize = 3;

/// The row on line `number` of the table, or `None` when `line` has not
/// [`CELLS`] cells or its first cell names no `src/<name>.rs` file.
///
/// A `|` inside a cell splits the cell, also in a code span. So a row with
/// more cells is a broken row.
fn row(number: usize, line: &str) -> Option<Row> {
    let cells: Vec<&str> = line.split('|').collect();
    if cells.len() != CELLS + 2 {
        return None;
    }
    let module = quoted(cells[1])
        .next()?
        .strip_prefix("src/")?
        .strip_suffix(".rs")?
        .to_string();
    let kernels = quoted(cells[2])
        .filter(|word| Path::new(word).extension() == Some(OsStr::new("rs")))
        .map(str::to_string)
        .collect();
    Some(Row {
        line: number,
        module,
        kernels,
    })
}

/// The rows of the table in `readme`, in order. A broken row is an error
/// that names its line.
fn rows(readme: &str) -> Vec<Result<Row, String>> {
    readme
        .lines()
        .enumerate()
        .filter(|(_, line)| line.starts_with(ROW))
        .map(|(index, line)| {
            row(index + 1, line).ok_or_else(|| {
                format!(
                    "{README}:{}: a row needs {CELLS} cells and a `src/<name>.rs` proof",
                    index + 1
                )
            })
        })
        .collect()
}

/// The kernel files that the `// mirror:` lines of `proof` name.
fn kernels(proof: &str) -> BTreeSet<String> {
    proof
        .lines()
        .filter_map(|line| line.trim().strip_prefix("// mirror:"))
        .filter_map(|rest| rest.split_whitespace().next())
        .map(str::to_string)
        .collect()
}

/// Each place where the table and the proofs disagree.
///
/// `proofs` maps the name of each proof file, with no `.rs`, to its text.
fn problems(lib: &str, readme: &str, proofs: &BTreeMap<String, String>) -> Vec<String> {
    let modules = modules(lib);
    let mut problems = Vec::new();
    let mut table = Vec::new();
    for row in rows(readme) {
        match row {
            Ok(row) => table.push(row),
            Err(problem) => problems.push(problem),
        }
    }
    for name in proofs.keys().filter(|name| !modules.contains(*name)) {
        problems.push(format!(
            "src/{name}.rs is not a pub mod of src/{LIB}, so Verus never checks it"
        ));
    }
    let listed: BTreeSet<&str> = table.iter().map(|row| row.module.as_str()).collect();
    for name in modules
        .iter()
        .filter(|name| !listed.contains(name.as_str()))
    {
        problems.push(format!("{README} has no row for src/{name}.rs"));
    }
    let mut seen = BTreeSet::new();
    let mut last: Option<&str> = None;
    for row in &table {
        let at = format!("{README}:{}", row.line);
        let name = &row.module;
        if !seen.insert(name.as_str()) {
            problems.push(format!("{at}: src/{name}.rs has a second row"));
        }
        if last.is_some_and(|before| before > name.as_str()) {
            problems.push(format!("{at}: the row of src/{name}.rs is out of order"));
        }
        last = Some(name);
        let Some(text) = proofs.get(name) else {
            problems.push(format!("{at}: src/{name}.rs is not a proof module"));
            continue;
        };
        let named = kernels(text);
        if row.kernels != named {
            problems.push(format!(
                "{at}: the row of src/{name}.rs mirrors {:?}, but its // mirror: lines name {named:?}",
                row.kernels
            ));
        }
    }
    problems
}

/// Checks that the proof table lists each proof module once, in order,
/// with the kernels that the proof mirrors.
pub fn check(root: &Path) -> Result<()> {
    let src = root.join(SRC);
    let lib = fs::read_string(src.join(LIB))?;
    let readme = fs::read_string(root.join(README))?;
    let mut proofs = BTreeMap::new();
    for entry in std::fs::read_dir(&src).with_context(|| format!("reading {}", src.display()))? {
        let path = entry?.path();
        if path.extension() != Some(OsStr::new("rs")) || path.file_name() == Some(OsStr::new(LIB)) {
            continue;
        }
        let Some(name) = path.file_stem().and_then(OsStr::to_str) else {
            continue;
        };
        proofs.insert(name.to_string(), fs::read_string(&path)?);
    }
    let problems = problems(&lib, &readme, &proofs);
    if problems.is_empty() {
        println!("{README} lists each of the {} proofs", proofs.len());
        return Ok(());
    }
    for problem in &problems {
        eprintln!("{problem}");
    }
    bail!("{} problems in the proof table", problems.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIB_TEXT: &str = "use vstd::prelude::*;\n\npub mod addr;\npub mod route;\n";
    const HEADER: &str = "| Proof | Mirrors | Property |\n|---|---|---|\n";
    const ADDR: &str = "| `src/addr.rs` `f` | `crates/c/src/addr.rs` `f` | P |\n";
    const ROUTE: &str = "| `src/route.rs` `decide` | `crates/c/src/route.rs` | P |\n";

    fn proofs() -> BTreeMap<String, String> {
        [
            ("addr", "// mirror: crates/c/src/addr.rs f\n"),
            ("route", "// mirror: crates/c/src/route.rs decide\n"),
        ]
        .into_iter()
        .map(|(name, text)| (name.to_string(), text.to_string()))
        .collect()
    }

    fn table(rows: &[&str]) -> String {
        format!("# Verus proofs\n\n{HEADER}{}\nThe end.\n", rows.concat())
    }

    #[test]
    fn a_pub_mod_is_a_module() {
        let found: Vec<String> = modules(LIB_TEXT).into_iter().collect();
        assert_eq!(found, ["addr", "route"]);
    }

    #[test]
    fn a_row_names_its_module_and_its_kernels() {
        let found = rows(&table(&[ADDR]));
        assert_eq!(
            found,
            [Ok(Row {
                line: 5,
                module: "addr".to_string(),
                kernels: BTreeSet::from(["crates/c/src/addr.rs".to_string()]),
            })]
        );
    }

    #[test]
    fn a_proof_names_each_kernel_once() {
        let text = "// mirror: crates/c/src/a.rs f\nfn f() {}\n// mirror: crates/c/src/a.rs g\n// mirror: crates/c/src/b.rs h\n";
        let found: Vec<String> = kernels(text).into_iter().collect();
        assert_eq!(found, ["crates/c/src/a.rs", "crates/c/src/b.rs"]);
    }

    #[test]
    fn a_whole_table_has_no_problem() {
        let found = problems(LIB_TEXT, &table(&[ADDR, ROUTE]), &proofs());
        assert_eq!(found, Vec::<String>::new());
    }

    #[test]
    fn each_drift_is_a_problem() {
        let other = "| `src/other.rs` `g` | `crates/c/src/other.rs` | P |\n";
        let moved = "| `src/route.rs` `decide` | `crates/c/src/old.rs` | P |\n";
        let piped = "| `src/route.rs` `decide` | `crates/c/src/route.rs` | a `x|y` key |\n";
        let mut loose = proofs();
        loose.insert("loose".to_string(), String::new());
        let cases = [
            (table(&[ADDR]), proofs(), "has no row for src/route.rs"),
            (table(&[ROUTE, ADDR]), proofs(), "out of order"),
            (table(&[ADDR, ADDR, ROUTE]), proofs(), "has a second row"),
            (
                table(&[ADDR, other, ROUTE]),
                proofs(),
                "is not a proof module",
            ),
            (table(&[ADDR, moved]), proofs(), "// mirror: lines name"),
            (
                table(&[ADDR, ROUTE]),
                loose,
                "src/loose.rs is not a pub mod",
            ),
            (table(&[ADDR, piped]), proofs(), "a row needs 3 cells"),
        ];
        for (readme, proofs, want) in cases {
            let found = problems(LIB_TEXT, &readme, &proofs);
            assert!(
                found.iter().any(|problem| problem.contains(want)),
                "{want}: {found:?}"
            );
        }
    }

    #[test]
    fn the_readme_lists_every_proof() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let result = check(&root);
        assert!(result.is_ok(), "{result:?}");
    }
}
