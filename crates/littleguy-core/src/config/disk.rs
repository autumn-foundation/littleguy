//! The `[disk]` section (ADR `old-builds-leave-the-disk`).
//!
//! A coding assistant builds Rust, and each `target` folder grows without
//! bound. The build sweep of `lg serve` removes old builds and makes room
//! when the disk runs low. Each key is optional, and a config with no
//! section sweeps with the defaults.

use std::path::PathBuf;

use schemars::JsonSchema;
use serde::Deserialize;

use super::ConfigError;

/// The days after which an unused build goes, when the config names none.
pub const DEFAULT_STALE_DAYS: u32 = 7;

/// The free percent of the disk under which a sweep makes room.
pub const DEFAULT_LOW_FREE_PERCENT: u8 = 15;

/// The free percent of the disk that a sweep for room aims at.
pub const DEFAULT_GOAL_FREE_PERCENT: u8 = 25;

/// The most days that `stale_days` may name: one year.
pub const MAX_STALE_DAYS: u32 = 366;

/// The most folders that `roots` may name.
pub const MAX_DISK_ROOTS: usize = 16;

/// The build sweep and the disk report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskConfig {
    /// Whether the hourly sweep runs. The report and a sweep that the
    /// owner asks for work either way.
    pub sweep: bool,
    /// The days after which a build that nobody used goes.
    pub stale_days: u32,
    /// The free percent under which a sweep removes the least recently used
    /// builds as well.
    pub low_free_percent: u8,
    /// The free percent at which a sweep for room stops.
    pub goal_free_percent: u8,
    /// More folders to search for builds, beside the project checkouts. A
    /// relative folder is relative to the folder of the config file.
    pub roots: Vec<PathBuf>,
    /// The cargo home whose caches a sweep for room may clear. `None`
    /// takes `CARGO_HOME`, then `~/.cargo`.
    pub cargo_home: Option<PathBuf>,
}

impl Default for DiskConfig {
    fn default() -> Self {
        Self {
            sweep: true,
            stale_days: DEFAULT_STALE_DAYS,
            low_free_percent: DEFAULT_LOW_FREE_PERCENT,
            goal_free_percent: DEFAULT_GOAL_FREE_PERCENT,
            roots: Vec::new(),
            cargo_home: None,
        }
    }
}

/// The `[disk]` section as the file holds it: the build sweep of `lg
/// serve`, which removes old Rust builds and makes room on a full disk.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct RawDisk {
    /// Whether the hourly sweep runs. The disk report and a sweep that the
    /// owner asks for work either way.
    sweep: Option<bool>,
    /// The days after which a build folder that nobody used goes, from 1
    /// to 366.
    #[schemars(range(min = 1, max = MAX_STALE_DAYS))]
    stale_days: Option<u32>,
    /// The free percent of the disk under which a sweep also removes the
    /// least recently used builds, from 1 to 90.
    #[schemars(range(min = 1, max = 90))]
    low_free_percent: Option<u8>,
    /// The free percent at which that sweep stops, from `low_free_percent`
    /// to 95.
    #[schemars(range(min = 1, max = 95))]
    goal_free_percent: Option<u8>,
    /// More folders to search for Rust builds, beside the project
    /// checkouts. A relative folder is relative to the config file.
    #[serde(default)]
    roots: Vec<PathBuf>,
    /// The cargo home whose extracted sources a sweep for room may clear.
    /// Empty takes `CARGO_HOME`, then `~/.cargo`.
    cargo_home: Option<PathBuf>,
}

/// Checks the disk section.
pub(super) fn disk(raw: RawDisk) -> Result<DiskConfig, ConfigError> {
    let stale_days = raw.stale_days.unwrap_or(DEFAULT_STALE_DAYS);
    if !(1..=MAX_STALE_DAYS).contains(&stale_days) {
        return Err(ConfigError::Disk(format!(
            "stale_days is {stale_days}, not from 1 to {MAX_STALE_DAYS}"
        )));
    }
    let low = raw.low_free_percent.unwrap_or(DEFAULT_LOW_FREE_PERCENT);
    if !(1..=90).contains(&low) {
        return Err(ConfigError::Disk(format!(
            "low_free_percent is {low}, not from 1 to 90"
        )));
    }
    let goal = raw
        .goal_free_percent
        .unwrap_or_else(|| DEFAULT_GOAL_FREE_PERCENT.max(low));
    if !(low..=95).contains(&goal) {
        return Err(ConfigError::Disk(format!(
            "goal_free_percent is {goal}, not from low_free_percent ({low}) to 95"
        )));
    }
    if raw.roots.len() > MAX_DISK_ROOTS {
        return Err(ConfigError::Disk(format!(
            "roots names {} folders, more than {MAX_DISK_ROOTS}",
            raw.roots.len()
        )));
    }
    if raw.roots.iter().any(|root| root.as_os_str().is_empty()) {
        return Err(ConfigError::Disk(String::from(
            "roots names an empty folder",
        )));
    }
    Ok(DiskConfig {
        sweep: raw.sweep.unwrap_or(true),
        stale_days,
        low_free_percent: low,
        goal_free_percent: goal,
        roots: raw.roots,
        cargo_home: raw.cargo_home.filter(|home| !home.as_os_str().is_empty()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Result<crate::Config, ConfigError> {
        crate::Config::parse(&format!("owner = \"mark\"\n{text}"))
    }

    #[test]
    fn a_config_with_no_section_has_none() {
        assert_eq!(parse("").unwrap().disk, None);
    }

    #[test]
    fn an_empty_section_takes_the_defaults() {
        assert_eq!(parse("[disk]\n").unwrap().disk, Some(DiskConfig::default()));
    }

    #[test]
    fn each_key_parses() {
        let disk = parse(
            "[disk]\nsweep = false\nstale_days = 3\nlow_free_percent = 10\n\
             goal_free_percent = 30\nroots = [\"builds\", \"/srv/rust\"]\n\
             cargo_home = \"/opt/cargo\"\n",
        )
        .unwrap()
        .disk
        .unwrap();
        assert_eq!(
            disk,
            DiskConfig {
                sweep: false,
                stale_days: 3,
                low_free_percent: 10,
                goal_free_percent: 30,
                roots: vec![PathBuf::from("builds"), PathBuf::from("/srv/rust")],
                cargo_home: Some(PathBuf::from("/opt/cargo")),
            }
        );
    }

    #[test]
    fn a_high_floor_raises_the_default_goal() {
        let disk = parse("[disk]\nlow_free_percent = 40\n")
            .unwrap()
            .disk
            .unwrap();
        assert_eq!(disk.goal_free_percent, 40);
    }

    #[test]
    fn each_bad_value_fails_with_its_key() {
        for (text, key) in [
            ("stale_days = 0", "stale_days"),
            ("stale_days = 400", "stale_days"),
            ("low_free_percent = 0", "low_free_percent"),
            ("low_free_percent = 91", "low_free_percent"),
            (
                "low_free_percent = 20\ngoal_free_percent = 10",
                "goal_free_percent",
            ),
            ("goal_free_percent = 96", "goal_free_percent"),
            ("roots = [\"\"]", "empty folder"),
        ] {
            let error = parse(&format!("[disk]\n{text}\n")).unwrap_err().to_string();
            assert!(error.contains(key), "{text}: {error}");
        }
    }

    #[test]
    fn too_many_roots_fail() {
        let roots: Vec<String> = (0..=MAX_DISK_ROOTS).map(|n| format!("\"r{n}\"")).collect();
        let error = parse(&format!("[disk]\nroots = [{}]\n", roots.join(", ")))
            .unwrap_err()
            .to_string();
        assert!(error.contains("more than"), "{error}");
    }

    #[test]
    fn an_empty_cargo_home_takes_the_default() {
        let disk = parse("[disk]\ncargo_home = \"\"\n").unwrap().disk.unwrap();
        assert_eq!(disk.cargo_home, None);
    }
}
