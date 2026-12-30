//! The replica of `cargo xtask profile daemon --durable`: the owner has
//! `[durability]`, and the daemon ships its files to a folder.
//!
//! The memory ships as a whole backup (ADR `aletheiadb-memory-is-durable`).
//! The fleet asks for one every 30 seconds, also when nothing changed. So
//! the summary prints the cost of one ship, and `--idle` adds ships with no
//! change.

use std::path::Path;

/// The cargo feature of `lg` that ships to a replica. It is not a default
/// feature.
pub const FEATURE: &str = "durability";

/// The hash of the files and the upload of the changed ones. It runs once
/// for each ship, so its calls count the ships. Only the memory ships as
/// whole files, so no other fleet calls it.
const SHIP: &str = ">>::ship_blocking ";

/// The parts of one ship of the memory, each with its label and its
/// function.
const PARTS: [(&str, &str); 2] = [
    (
        "memory backup",
        "autumn_plugin_aletheiadb::fleet::refresh_snapshot ",
    ),
    ("memory hash and upload", SHIP),
];

/// The config section of a daemon whose replica is `folder`.
pub fn section(folder: &Path) -> String {
    format!(
        "\n[durability]\n[durability.replica]\npath = \"{}\"\n",
        folder.display()
    )
}

/// The lines of the summary on the ships of the memory. A ship of a memory
/// that did not change may take no backup, so each line divides its cost by
/// all the ships.
pub fn lines(tree: &str) -> Vec<String> {
    let Some((_, ships)) = super::per_call(tree, SHIP) else {
        return Vec::new();
    };
    PARTS
        .iter()
        .map(|(label, name)| {
            let (cost, calls) = super::per_call(tree, name).unwrap_or_default();
            format!(
                "{label}: {calls} calls in {ships} ships, {} instructions per ship",
                cost / ships
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lines_divide_a_backup_by_the_ships() {
        let ship = format!(
            " 600 ( 6.00%)  < /src/core.rs:poll (3x) [/lg]
 600 ( 6.00%)  *  /src/generations.rs:<Fleet<Engine{SHIP}[/lg]
"
        );
        let backup = format!(
            " 900 ( 9.00%)  < /src/fleet.rs:snapshot (1x) [/lg]
 900 ( 9.00%)  *  /src/fleet.rs:{}[/lg]
",
            PARTS[0].1
        );
        let hash = "memory hash and upload: 3 calls in 3 ships, 200 instructions per ship";
        assert_eq!(
            lines(&format!(
                "{ship}
{backup}"
            )),
            [
                "memory backup: 1 calls in 3 ships, 300 instructions per ship",
                hash
            ]
        );
        assert_eq!(
            lines(&ship),
            [
                "memory backup: 0 calls in 3 ships, 0 instructions per ship",
                hash
            ]
        );
        assert_eq!(lines(&backup), [] as [String; 0]);
    }

    #[test]
    fn the_section_names_the_folder() {
        assert_eq!(
            section(Path::new("/home/p/replica")),
            "\n[durability]\n[durability.replica]\npath = \"/home/p/replica\"\n"
        );
    }
}
