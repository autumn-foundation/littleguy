//! The proof table of `formal/verus/README.md`.
//!
//! The table has one row for each proof module. A proof with no row is a
//! proof that a reader cannot find. A row with a wrong kernel or a wrong
//! function sends the reader to the wrong code. `cargo xtask mirror`,
//! `cargo xtask ci` and a test run `check`, so CI refuses a table that
//! drifts from the proofs.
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
/// The cells of a row: proof, mirrors and property.
const CELLS: usize = 3;
/// The start of the first cell of a row.
const FIRST: &str = "`src/";
/// The start and the end of a code block.
const FENCE: &str = "```";
/// The start of a line that names the kernel of a mirror.
const MIRROR: &str = "// mirror:";

/// One row of the table.
#[derive(Debug, PartialEq, Eq)]
struct Row {
    /// The line of the row, from 1.
    line: usize,
    /// The proof module that the row names.
    module: String,
    /// The functions in the `Proof` column.
    functions: Vec<String>,
    /// The kernel files in the `Mirrors` column.
    kernels: BTreeSet<String>,
    /// The mirror keys in the `Mirrors` column.
    keys: Vec<String>,
}

/// The modules that `lib` declares, with or without `pub`.
fn modules(lib: &str) -> BTreeSet<String> {
    lib.lines()
        .filter_map(|line| {
            let code = line.split("//").next().unwrap_or("");
            let words: Vec<&str> = code.split_whitespace().collect();
            match words.as_slice() {
                [scope @ .., "mod", name] if scope.iter().all(|w| w.starts_with("pub")) => {
                    name.strip_suffix(';').filter(|name| !name.is_empty())
                }
                _ => None,
            }
        })
        .map(str::to_string)
        .collect()
}

/// The words of `cell` between backticks.
fn quoted(cell: &str) -> impl Iterator<Item = &str> {
    cell.split('`').skip(1).step_by(2)
}

/// True when `word` names a Rust file.
fn is_file(word: &str) -> bool {
    Path::new(word).extension() == Some(OsStr::new("rs"))
}

/// The cells of a table line. The outer `|` of the line are optional, and
/// `\|` is a `|` inside a cell.
fn cells(line: &str) -> Vec<String> {
    let line = line.trim();
    let line = line.strip_prefix('|').unwrap_or(line);
    let line = line.strip_suffix('|').unwrap_or(line);
    let mut cells = Vec::new();
    let mut cell = String::new();
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' && chars.peek() == Some(&'|') {
            chars.next();
            cell.push('|');
        } else if c == '|' {
            cells.push(std::mem::take(&mut cell));
        } else {
            cell.push(c);
        }
    }
    cells.push(cell);
    cells
}

/// The row on line `number`, or `None` when the row has not [`CELLS`]
/// cells or its first cell names no `src/<name>.rs` file.
fn row(number: usize, line: &str) -> Option<Row> {
    let cells = cells(line);
    if cells.len() != CELLS {
        return None;
    }
    let mut proof = quoted(&cells[0]);
    let module = proof
        .next()?
        .strip_prefix("src/")?
        .strip_suffix(".rs")?
        .to_string();
    let (kernels, keys): (Vec<&str>, Vec<&str>) = quoted(&cells[1]).partition(|word| is_file(word));
    Some(Row {
        line: number,
        module,
        functions: proof.map(str::to_string).collect(),
        kernels: kernels.into_iter().map(str::to_string).collect(),
        keys: keys.into_iter().map(str::to_string).collect(),
    })
}

/// The rows of the table in `readme`, in order. A row is a line outside a
/// code block whose first cell starts with `` `src/ ``. A broken row is an
/// error that names its line.
fn rows(readme: &str) -> Vec<Result<Row, String>> {
    let mut rows = Vec::new();
    let mut fenced = false;
    for (index, line) in readme.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.starts_with(FENCE) {
            fenced = !fenced;
            continue;
        }
        let is_row = trimmed
            .strip_prefix('|')
            .is_some_and(|rest| rest.trim_start().starts_with(FIRST));
        if fenced || !is_row {
            continue;
        }
        let number = index + 1;
        rows.push(row(number, line).ok_or_else(|| {
            format!("{README}:{number}: a row needs {CELLS} cells and a `src/<name>.rs` proof")
        }));
    }
    rows
}

/// The kernel files and the mirror keys that the `// mirror:` lines of
/// `proof` name.
fn mirrors(proof: &str) -> (BTreeSet<String>, BTreeSet<String>) {
    let mut kernels = BTreeSet::new();
    let mut keys = BTreeSet::new();
    for rest in proof
        .lines()
        .filter_map(|line| line.trim().strip_prefix(MIRROR))
    {
        let mut words = rest.split_whitespace();
        kernels.extend(words.next().map(str::to_string));
        keys.extend(words.next().map(str::to_string));
    }
    (kernels, keys)
}

/// True when `proof` defines a function named `name`.
fn defines(proof: &str, name: &str) -> bool {
    ['(', '<']
        .iter()
        .any(|open| proof.contains(&format!("fn {name}{open}")))
}

/// The problems of one row against the text of its proof.
fn row_problems(at: &str, row: &Row, proof: &str) -> Vec<String> {
    let name = &row.module;
    let (kernels, keys) = mirrors(proof);
    let mut problems = Vec::new();
    if row.kernels != kernels {
        problems.push(format!(
            "{at}: the row of {SRC}/{name}.rs mirrors {:?}, but its // mirror: lines name {kernels:?}",
            row.kernels
        ));
    }
    for key in row.keys.iter().filter(|key| !keys.contains(*key)) {
        problems.push(format!(
            "{at}: no // mirror: line of {SRC}/{name}.rs names `{key}`"
        ));
    }
    for function in row.functions.iter().filter(|f| !defines(proof, f)) {
        problems.push(format!("{at}: {SRC}/{name}.rs defines no fn `{function}`"));
    }
    problems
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
            "{SRC}/{name}.rs is not a mod of {SRC}/{LIB}, so Verus never checks it"
        ));
    }
    let listed: BTreeSet<&str> = table.iter().map(|row| row.module.as_str()).collect();
    for name in modules
        .iter()
        .filter(|name| !listed.contains(name.as_str()))
    {
        problems.push(format!("{README} has no row for {SRC}/{name}.rs"));
    }
    let mut seen = BTreeSet::new();
    let mut last: Option<&str> = None;
    for row in &table {
        let at = format!("{README}:{}", row.line);
        let name = &row.module;
        if !seen.insert(name.as_str()) {
            problems.push(format!("{at}: {SRC}/{name}.rs has a second row"));
        }
        if last.is_some_and(|before| before > name.as_str()) {
            problems.push(format!("{at}: the row of {SRC}/{name}.rs is out of order"));
        }
        last = Some(name);
        match proofs.get(name) {
            Some(proof) => problems.extend(row_problems(&at, row, proof)),
            None => problems.push(format!("{at}: {SRC}/{name}.rs is not a proof file")),
        }
    }
    problems
}

/// Checks that the proof table lists each proof module once, in order,
/// with the functions and the kernels of the proof.
pub fn check(root: &Path) -> Result<()> {
    let src = root.join(SRC);
    let lib = fs::read_string(src.join(LIB))?;
    let readme = fs::read_string(root.join(README))?;
    let mut proofs = BTreeMap::new();
    for entry in std::fs::read_dir(&src).with_context(|| format!("reading {}", src.display()))? {
        let path = entry?.path();
        if !is_file(&path.to_string_lossy()) || path.file_name() == Some(OsStr::new(LIB)) {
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
            ("addr", "// mirror: crates/c/src/addr.rs f\npub fn f() {}\n"),
            (
                "route",
                "// mirror: crates/c/src/route.rs decide\nfn decide<T>(t: T) {}\n",
            ),
        ]
        .into_iter()
        .map(|(name, text)| (name.to_string(), text.to_string()))
        .collect()
    }

    fn table(rows: &[&str]) -> String {
        format!("# Verus proofs\n\n{HEADER}{}\nThe end.\n", rows.concat())
    }

    #[test]
    fn a_mod_line_is_a_module() {
        let lib =
            "pub mod a;\npub mod b; // note\npub(crate) mod c;\nmod d;\n// pub mod e;\nuse f;\n";
        let found: Vec<String> = modules(lib).into_iter().collect();
        assert_eq!(found, ["a", "b", "c", "d"]);
    }

    #[test]
    fn a_row_names_its_module_functions_and_kernels() {
        let found = rows(&table(&[ADDR]));
        assert_eq!(
            found,
            [Ok(Row {
                line: 5,
                module: "addr".to_string(),
                functions: vec!["f".to_string()],
                kernels: BTreeSet::from(["crates/c/src/addr.rs".to_string()]),
                keys: vec!["f".to_string()],
            })]
        );
    }

    #[test]
    fn a_cell_may_hold_an_escaped_bar() {
        assert_eq!(cells("|a|`x\\|y`|c"), ["a", "`x|y`", "c"]);
        assert_eq!(cells("| a | b | c |\r"), [" a ", " b ", " c "]);
    }

    #[test]
    fn a_tight_row_is_a_row_and_a_fenced_row_is_not() {
        let tight = "|`src/addr.rs` `f`|`crates/c/src/addr.rs` `f`|P|\n";
        let fenced = "```\n| `src/zed.rs` | `crates/c/src/zed.rs` | P |\n```\n";
        let found = rows(&format!("{tight}{fenced}"));
        assert_eq!(found.len(), 1);
        assert!(matches!(&found[0], Ok(row) if row.module == "addr"));
    }

    #[test]
    fn a_proof_names_each_kernel_and_key_once() {
        let text = "// mirror: crates/c/src/a.rs f\nfn f() {}\n// mirror: crates/c/src/a.rs g\n// mirror: crates/c/src/b.rs h\n";
        let (kernels, keys) = mirrors(text);
        assert_eq!(
            kernels.into_iter().collect::<Vec<_>>(),
            ["crates/c/src/a.rs", "crates/c/src/b.rs"]
        );
        assert_eq!(keys.into_iter().collect::<Vec<_>>(), ["f", "g", "h"]);
    }

    #[test]
    fn a_whole_table_has_no_problem() {
        let found = problems(LIB_TEXT, &table(&[ADDR, ROUTE]), &proofs());
        assert_eq!(found, Vec::<String>::new());
    }

    #[test]
    fn each_drift_is_one_problem() {
        let other = "| `src/other.rs` `g` | `crates/c/src/other.rs` | P |\n";
        let moved = "| `src/route.rs` `decide` | `crates/c/src/old.rs` | P |\n";
        let renamed = "| `src/route.rs` `pick` | `crates/c/src/route.rs` `pick` | P |\n";
        let piped = "| `src/route.rs` `decide` | `crates/c/src/route.rs` | a `x|y` key |\n";
        let mut loose = proofs();
        loose.insert("loose".to_string(), String::new());
        let cases = [
            (table(&[ADDR]), proofs(), vec!["has no row for"]),
            (table(&[ROUTE, ADDR]), proofs(), vec!["out of order"]),
            (table(&[ADDR, ADDR, ROUTE]), proofs(), vec!["a second row"]),
            (
                table(&[ADDR, other, ROUTE]),
                proofs(),
                vec!["is not a proof file"],
            ),
            (
                table(&[ADDR, moved]),
                proofs(),
                vec!["// mirror: lines name"],
            ),
            (
                table(&[ADDR, renamed]),
                proofs(),
                vec!["names `pick`", "defines no fn `pick`"],
            ),
            (table(&[ADDR, ROUTE]), loose, vec!["loose.rs is not a mod"]),
            (
                table(&[ADDR, piped]),
                proofs(),
                vec!["a row needs 3 cells", "has no row for"],
            ),
        ];
        for (readme, proofs, want) in cases {
            let found = problems(LIB_TEXT, &readme, &proofs);
            assert_eq!(found.len(), want.len(), "{want:?}: {found:?}");
            for (problem, want) in found.iter().zip(&want) {
                assert!(problem.contains(want), "{want}: {found:?}");
            }
        }
    }

    #[test]
    fn the_readme_lists_every_proof() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let result = check(&root);
        assert!(result.is_ok(), "{result:?}");
    }
}
