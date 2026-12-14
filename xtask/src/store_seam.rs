//! The store seam: only `littleguy-stores` builds a SQL driver into `lg`.
//!
//! ADR `postgres-mode-waits-for-a-second-writer` defers Postgres mode. The
//! cost of that mode later is the SQL that it must port. Today every
//! statement of littleguy lives in one crate, so a port touches one crate
//! and the engine runtime. This check keeps it so. It reads the manifest
//! of each workspace member, and it fails when a crate other than
//! `littleguy-stores` takes a SQL driver as a normal or build dependency.
//!
//! A dev dependency passes. A test opens a database file to look at what
//! the daemon wrote, and no test code ships in `lg`.
//!
//! The engine backend, `autumn-harvest-sqlite`, is not a driver here. It
//! is the second seam of the ADR, and it runs no SQL of littleguy.
//!
//! `check` runs in `cargo xtask ci` and in a test.

use std::path::Path;

use smop::prelude::*;

/// The one crate that may build a SQL driver.
const STORES: &str = "littleguy-stores";

/// The crates that run SQL against a database. A rename through `package`
/// counts by the name of the package.
const DRIVERS: &[&str] = &[
    "rusqlite",
    "libsqlite3-sys",
    "sqlite",
    "sqlx",
    "diesel",
    "postgres",
    "tokio-postgres",
    "deadpool-postgres",
    "deadpool-sqlite",
    "r2d2_sqlite",
    "r2d2_postgres",
];

/// The dependency tables whose crates ship in the build.
const SHIPPED: &[&str] = &["dependencies", "build-dependencies"];

/// The package name of a dependency entry: its `package` key, or its key.
fn package_of<'a>(key: &'a str, entry: &'a toml::Value) -> &'a str {
    entry
        .get("package")
        .and_then(toml::Value::as_str)
        .unwrap_or(key)
}

/// The drivers in one dependency table, each with the name of its table.
fn drivers_in(table: Option<&toml::Value>, label: &str, found: &mut Vec<String>) {
    let Some(entries) = table.and_then(toml::Value::as_table) else {
        return;
    };
    for (key, entry) in entries {
        let package = package_of(key, entry);
        if DRIVERS.contains(&package) {
            found.push(format!("{package} in [{label}]"));
        }
    }
}

/// Each SQL driver that the manifest `text` ships, with its table. The
/// tables of each `[target.<cfg>]` count too.
pub fn shipped_drivers(text: &str) -> Result<Vec<String>> {
    let manifest: toml::Value = toml::from_str(text)?;
    let mut found = Vec::new();
    for table in SHIPPED {
        drivers_in(manifest.get(*table), table, &mut found);
    }
    if let Some(targets) = manifest.get("target").and_then(toml::Value::as_table) {
        for (cfg, target) in targets {
            for table in SHIPPED {
                drivers_in(
                    target.get(*table),
                    &format!("target.{cfg}.{table}"),
                    &mut found,
                );
            }
        }
    }
    Ok(found)
}

/// The member directories of the workspace manifest `text`.
fn members(text: &str) -> Result<Vec<String>> {
    let manifest: toml::Value = toml::from_str(text)?;
    let Some(list) = manifest
        .get("workspace")
        .and_then(|workspace| workspace.get("members"))
        .and_then(toml::Value::as_array)
    else {
        bail!("the workspace manifest lists no members");
    };
    Ok(list
        .iter()
        .filter_map(toml::Value::as_str)
        .map(str::to_owned)
        .collect())
}

/// The problems of one member: each driver it ships, unless it is the
/// stores crate.
pub fn problems_of(member: &str, text: &str) -> Result<Vec<String>> {
    let name = Path::new(member)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(member);
    if name == STORES {
        return Ok(Vec::new());
    }
    Ok(shipped_drivers(text)?
        .into_iter()
        .map(|driver| {
            format!(
                "{member}/Cargo.toml: {driver}. Only {STORES} runs SQL; \
                 move the statements there or make it a dev dependency"
            )
        })
        .collect())
}

/// Fails with each SQL driver that a crate other than the stores ships.
pub fn check(root: &Path) -> Result<()> {
    let workspace = std::fs::read_to_string(root.join("Cargo.toml"))?;
    let members = members(&workspace)?;
    let mut problems = Vec::new();
    for member in &members {
        let text = std::fs::read_to_string(root.join(member).join("Cargo.toml"))?;
        problems.extend(problems_of(member, &text)?);
    }
    if problems.is_empty() {
        println!(
            "store seam: of {} crates, only {STORES} ships a SQL driver",
            members.len()
        );
        return Ok(());
    }
    for problem in &problems {
        eprintln!("{problem}");
    }
    bail!(
        "{} SQL drivers ship outside {STORES} (ADR postgres-mode-waits-for-a-second-writer)",
        problems.len()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_driver_in_dependencies_is_found_with_its_table() {
        let found = shipped_drivers(
            "[dependencies]\nrusqlite = \"0.42\"\nserde = \"1\"\n\
             [build-dependencies]\nsqlx = { version = \"0.8\" }\n",
        )
        .unwrap();
        assert_eq!(
            found,
            vec![
                "rusqlite in [dependencies]".to_owned(),
                "sqlx in [build-dependencies]".to_owned()
            ]
        );
    }

    #[test]
    fn a_dev_dependency_ships_nothing() {
        let found = shipped_drivers("[dev-dependencies]\nrusqlite = \"0.42\"\n").unwrap();
        assert_eq!(found, Vec::<String>::new());
    }

    #[test]
    fn a_renamed_or_target_driver_is_found() {
        let found = shipped_drivers(
            "[dependencies]\ndb = { package = \"tokio-postgres\", version = \"0.7\" }\n\
             [target.'cfg(unix)'.dependencies]\ndiesel = \"2\"\n",
        )
        .unwrap();
        assert_eq!(
            found,
            vec![
                "tokio-postgres in [dependencies]".to_owned(),
                "diesel in [target.cfg(unix).dependencies]".to_owned()
            ]
        );
    }

    #[test]
    fn the_stores_may_ship_a_driver_and_no_other_crate_may() {
        let manifest = "[dependencies]\nrusqlite = { workspace = true }\n";
        assert_eq!(
            problems_of("crates/littleguy-stores", manifest).unwrap(),
            Vec::<String>::new()
        );
        let problems = problems_of("crates/littleguy", manifest).unwrap();
        assert_eq!(problems.len(), 1);
        assert!(problems[0].starts_with("crates/littleguy/Cargo.toml: rusqlite in [dependencies]"));
    }

    #[test]
    fn the_members_come_from_the_workspace_manifest() {
        let list = members("[workspace]\nmembers = [\"crates/a\", \"xtask\"]\n").unwrap();
        assert_eq!(list, vec!["crates/a".to_owned(), "xtask".to_owned()]);
        assert!(members("[package]\nname = \"x\"\n").is_err());
    }

    #[test]
    fn only_the_stores_ship_a_sql_driver() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap_or_else(|| Path::new("."));
        check(root).unwrap();
    }
}
