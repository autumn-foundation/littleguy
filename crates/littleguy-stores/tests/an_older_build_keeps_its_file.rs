//! Each upgrade of the store file only adds to it (ADR
//! `an-older-build-opens-no-newer-file`).
//!
//! `schema-49.sql` is a file of version 49. The tests open it with this
//! build, which upgrades it, and compare the two shapes. The statements of
//! an older build then still fit a newer file. So a later version can let
//! that build open it. The fixture stays as it is when the schema grows, so
//! a new version edits nothing here.
//!
//! The tests read the shape only. They do not see an upgrade that rewrites
//! rows, or an old row that gets a new meaning.

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::path::Path;

use littleguy_stores::SqliteStores;
use rusqlite::Connection;

/// A store file of version 49.
const BASELINE: &str = include_str!("schema-49.sql");

/// What a write must know about one column.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Column {
    kind: String,
    not_null: bool,
    default: Option<String>,
    key: i64,
}

impl Column {
    /// Whether an `INSERT` that does not name this column fails.
    const fn is_required(&self) -> bool {
        self.not_null && self.default.is_none()
    }
}

/// The columns of one table, and the columns of each of its unique indexes.
/// An index on an expression has `None` for that part.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Table {
    columns: BTreeMap<String, Column>,
    unique: BTreeSet<Vec<Option<String>>>,
}

type Shape = BTreeMap<String, Table>;

/// The shape of the tables in the file at `path`.
fn shape(path: &Path) -> Result<Shape, Box<dyn Error>> {
    let conn = Connection::open(path)?;
    let names = conn
        .prepare(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
        )?
        .query_map([], |row| row.get(0))?
        .collect::<Result<Vec<String>, _>>()?;
    let mut shape = Shape::new();
    for name in names {
        let columns = conn
            .prepare("SELECT name, type, \"notnull\", dflt_value, pk FROM pragma_table_info(?1)")?
            .query_map([&name], |row| {
                let column = Column {
                    kind: row.get(1)?,
                    not_null: row.get(2)?,
                    default: row.get(3)?,
                    key: row.get(4)?,
                };
                Ok((row.get(0)?, column))
            })?
            .collect::<Result<_, _>>()?;
        let indexes = conn
            .prepare("SELECT name FROM pragma_index_list(?1) WHERE \"unique\"")?
            .query_map([&name], |row| row.get(0))?
            .collect::<Result<Vec<String>, _>>()?;
        let mut unique = BTreeSet::new();
        for index in indexes {
            unique.insert(
                conn.prepare("SELECT name FROM pragma_index_info(?1)")?
                    .query_map([&index], |row| row.get(0))?
                    .collect::<Result<_, _>>()?,
            );
        }
        shape.insert(name, Table { columns, unique });
    }
    Ok(shape)
}

/// What in `new` breaks a statement that was written for `old`.
fn breaks(old: &Shape, new: &Shape) -> Vec<String> {
    let mut found = Vec::new();
    for (name, before) in old {
        let Some(after) = new.get(name) else {
            found.push(format!("the table {name} is gone"));
            continue;
        };
        for (column, was) in &before.columns {
            match after.columns.get(column) {
                None => found.push(format!("the column {name}.{column} is gone")),
                Some(is) if is != was => {
                    found.push(format!("the column {name}.{column} changed"));
                }
                Some(_) => {}
            }
        }
        for (column, is) in &after.columns {
            if is.is_required() && !before.columns.contains_key(column) {
                found.push(format!("the new column {name}.{column} has no default"));
            }
        }
        // An older build leaves a new column at NULL, and a unique index
        // takes each NULL as its own value. So an index with such a column
        // refuses no row of that build.
        for index in after.unique.difference(&before.unique) {
            let free = index.iter().flatten().any(|column| {
                !before.columns.contains_key(column)
                    && after
                        .columns
                        .get(column)
                        .is_some_and(|is| !is.not_null && is.default.is_none())
            });
            if !free {
                found.push(format!("{name} has a new unique index on {index:?}"));
            }
        }
        for index in before.unique.difference(&after.unique) {
            found.push(format!("{name} lost its unique index on {index:?}"));
        }
    }
    found
}

/// The shape of version 49, of that file after this build opened it, and
/// of a new file of this build.
fn shapes() -> Result<[Shape; 3], Box<dyn Error>> {
    let dir = tempfile::tempdir()?;
    let old = dir.path().join("old.db");
    Connection::open(&old)?.execute_batch(BASELINE)?;
    let before = shape(&old)?;
    drop(SqliteStores::open(&old)?);
    let fresh = dir.path().join("fresh.db");
    drop(SqliteStores::open(&fresh)?);
    Ok([before, shape(&old)?, shape(&fresh)?])
}

#[test]
fn an_upgrade_only_adds_to_the_file() {
    let [before, after, _] = shapes().unwrap();
    assert!(before.len() > 60, "the fixture holds the whole schema");
    let found = breaks(&before, &after);
    assert!(
        found.is_empty(),
        "a build of version 49 cannot use the file after this upgrade: {found:#?}\n\
         Add a new table or a new column with a default instead (ADR \
         an-older-build-opens-no-newer-file)."
    );
}

#[test]
fn an_upgraded_file_has_the_shape_of_a_new_one() {
    let [_, after, fresh] = shapes().unwrap();
    for (name, table) in &fresh {
        assert_eq!(
            after.get(name),
            Some(table),
            "{name}: put each new column in ADDED_COLUMNS too"
        );
    }
}

/// The breaks of `change` on a small table.
fn breaks_of(change: &str) -> Result<Vec<String>, Box<dyn Error>> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("t.db");
    let conn = Connection::open(&path)?;
    conn.execute_batch(
        "CREATE TABLE t (id INTEGER PRIMARY KEY, a TEXT, b TEXT); CREATE UNIQUE INDEX t_b ON t (b);",
    )?;
    let before = shape(&path)?;
    conn.execute_batch(change)?;
    Ok(breaks(&before, &shape(&path)?))
}

#[test]
fn the_check_names_each_kind_of_break() {
    for (change, says) in [
        ("DROP TABLE t", "is gone"),
        ("ALTER TABLE t DROP COLUMN a", "t.a is gone"),
        ("ALTER TABLE t RENAME COLUMN a TO c", "t.a is gone"),
        (
            "DROP TABLE t; CREATE TABLE t (id INTEGER PRIMARY KEY, a INTEGER, b TEXT UNIQUE)",
            "t.a changed",
        ),
        (
            "DROP TABLE t; CREATE TABLE t (id INTEGER PRIMARY KEY, a TEXT, b TEXT UNIQUE, c TEXT NOT NULL)",
            "t.c has no default",
        ),
        ("CREATE UNIQUE INDEX t_a ON t (a)", "new unique index"),
        (
            "ALTER TABLE t ADD COLUMN c TEXT DEFAULT ''; CREATE UNIQUE INDEX t_c ON t (c)",
            "new unique index",
        ),
        ("DROP INDEX t_b", "lost its unique index"),
    ] {
        let found = breaks_of(change).unwrap();
        assert_eq!(found.len(), 1, "{change}: {found:?}");
        assert!(found[0].contains(says), "{change}: {found:?}");
    }
}

#[test]
fn the_check_passes_each_kind_of_growth() {
    for change in [
        "CREATE TABLE u (id INTEGER PRIMARY KEY, a TEXT NOT NULL)",
        "ALTER TABLE t ADD COLUMN c TEXT",
        "ALTER TABLE t ADD COLUMN c INTEGER NOT NULL DEFAULT 0",
        "CREATE INDEX t_a ON t (a)",
        "ALTER TABLE t ADD COLUMN c TEXT; CREATE UNIQUE INDEX t_c ON t (c)",
    ] {
        assert_eq!(breaks_of(change).unwrap(), Vec::<String>::new(), "{change}");
    }
}
