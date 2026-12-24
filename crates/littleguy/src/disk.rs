//! The disk report and the build sweep (ADR `old-builds-leave-the-disk`).
//!
//! A coding assistant builds Rust in its project checkouts, and each
//! `target` folder grows without bound. On a Sprite with a 100 GB disk, a
//! few projects fill it. A full disk fails every build, and then the
//! stores of `lg serve`.
//!
//! [`sweep::Disk`] measures each build folder and each cargo cache once an
//! hour. It removes a build that nobody used for `[disk] stale_days`.
//! When the free space falls under `low_free_percent`, it also removes
//! the least recently used builds until the disk reaches
//! `goal_free_percent`. It never removes a folder that a build holds.
//! `littleguy_core::build_sweep` decides each folder, and Verus proves the
//! decision.
//!
//! The owner reads the report through the `disk` request, and asks for a
//! sweep through `disk_sweep`. zerg shows both on the agent page. This
//! module holds the wire types, which every build has. The sweep itself
//! needs the feature `disk`.

#[cfg(feature = "disk")]
pub mod sweep;

use serde::{Deserialize, Serialize};

/// What a sweep that the owner asks for removes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SweepScope {
    /// The rules of the hourly sweep: old builds, and room on a low disk.
    #[default]
    Stale,
    /// Every build that no build holds now, as well.
    Idle,
}

/// What a folder holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FolderKind {
    /// A cargo `target` folder.
    Build,
    /// A cargo cache that cargo makes again with no network, such as
    /// `registry/src`.
    Cache,
}

/// One folder that a sweep may remove.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Folder {
    /// The path of the folder.
    pub path: String,
    /// What the folder holds.
    pub kind: FolderKind,
    /// The bytes that its files take on the disk.
    pub bytes: u64,
    /// The last time that a file of the folder was read or written, in
    /// milliseconds since the epoch.
    pub last_used_ms: i64,
    /// Whether a build held the folder at the sample.
    pub busy: bool,
}

/// One folder that a sweep removed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Removed {
    /// The path of the folder.
    pub path: String,
    /// What the folder held.
    pub kind: FolderKind,
    /// The bytes that it took.
    pub bytes: u64,
    /// Why it went: `stale`, `short` or `asked`.
    pub why: String,
}

/// What one sweep did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SweepReport {
    /// When it started, in milliseconds since the epoch.
    pub started_ms: i64,
    /// When it ended.
    pub ended_ms: i64,
    /// What the owner asked for, or `None` for the hourly sweep.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked: Option<SweepScope>,
    /// The bytes that the removed folders took.
    pub freed_bytes: u64,
    /// The folders that it removed, oldest first.
    #[serde(default)]
    pub removed: Vec<Removed>,
    /// The folders that it kept because a build held them.
    pub kept_busy: u32,
    /// The removals that failed.
    #[serde(default)]
    pub errors: Vec<String>,
}

/// The rules of the sweep, as the config sets them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SweepRules {
    /// Whether the hourly sweep runs.
    pub sweep: bool,
    /// The days after which an unused build goes.
    pub stale_days: u32,
    /// The free percent under which a sweep makes room.
    pub low_free_percent: u8,
    /// The free percent at which it stops.
    pub goal_free_percent: u8,
}

/// Capacity of the temporary directory when it lives on another device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TempDisk {
    /// The daemon's temporary directory.
    pub path: String,
    /// Total filesystem bytes.
    pub total_bytes: u64,
    /// Bytes available to the daemon.
    pub free_bytes: u64,
    /// Available inodes, absent when the filesystem reports no inode limit.
    pub free_inodes: Option<u64>,
}

/// The disk of the assistant: its space, its build folders and its sweeps.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiskHealth {
    /// The folder whose file system the space describes.
    pub path: String,
    /// The bytes of the file system.
    pub total_bytes: u64,
    /// The bytes free to `lg`.
    pub free_bytes: u64,
    /// When live capacity was read, in Unix milliseconds (not the folder scan).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_ms: Option<i64>,
    /// Available inodes if the filesystem reports an inode limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub free_inodes: Option<u64>,
    /// A distinct readable temporary filesystem, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temp: Option<TempDisk>,
    /// When the folders were last measured, or `None` before the first
    /// measure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sampled_ms: Option<i64>,
    /// The folders, largest first.
    #[serde(default)]
    pub folders: Vec<Folder>,
    /// The rules of the sweep.
    pub rules: SweepRules,
    /// The last sweep, or `None` before the first one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_sweep: Option<SweepReport>,
    /// Whether a sweep runs now.
    pub running: bool,
}

/// The health as text, for `lg disk`.
#[must_use]
pub fn render(health: &DiskHealth) -> String {
    use std::fmt::Write as _;
    let size = crate::memory_health::size;
    let mut out = String::new();
    let _ = writeln!(
        out,
        "disk at {}: {} free of {}",
        health.path,
        size(health.free_bytes),
        size(health.total_bytes)
    );
    if let Some(n) = health.free_inodes {
        let _ = writeln!(out, "  {n} inodes available");
    }
    if let Some(temp) = &health.temp {
        let _ = writeln!(
            out,
            "temp at {}: {} free of {}",
            temp.path,
            size(temp.free_bytes),
            size(temp.total_bytes)
        );
        if let Some(n) = temp.free_inodes {
            let _ = writeln!(out, "  {n} inodes available");
        }
    }
    let rules = &health.rules;
    let _ = writeln!(
        out,
        "sweep {}: builds go after {} days unused; under {}% free, the oldest go until {}% is free",
        if rules.sweep { "on" } else { "off" },
        rules.stale_days,
        rules.low_free_percent,
        rules.goal_free_percent
    );
    if health.sampled_ms.is_none() {
        out.push_str("no measure yet\n");
    }
    for folder in &health.folders {
        let _ = writeln!(
            out,
            "  {} {} ({}){}",
            size(folder.bytes),
            folder.path,
            match folder.kind {
                FolderKind::Build => "build",
                FolderKind::Cache => "cargo cache",
            },
            if folder.busy { ", building" } else { "" }
        );
    }
    if health.running {
        out.push_str("a sweep runs now\n");
    }
    if let Some(last) = &health.last_sweep {
        let _ = writeln!(
            out,
            "last sweep: freed {} in {} folders, kept {} busy{}",
            size(last.freed_bytes),
            last.removed.len(),
            last.kept_busy,
            if last.errors.is_empty() {
                String::new()
            } else {
                format!(", {} errors", last.errors.len())
            }
        );
        for error in &last.errors {
            let _ = writeln!(out, "  error: {error}");
        }
    }
    out.trim_end().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn health() -> DiskHealth {
        DiskHealth {
            path: String::from("/home/sprite"),
            total_bytes: 100 << 30,
            free_bytes: 10 << 30,
            observed_ms: None,
            free_inodes: None,
            temp: None,
            sampled_ms: Some(1),
            folders: vec![Folder {
                path: String::from("/home/sprite/projects/app/target"),
                kind: FolderKind::Build,
                bytes: 30 << 30,
                last_used_ms: 1,
                busy: true,
            }],
            rules: SweepRules {
                sweep: true,
                stale_days: 7,
                low_free_percent: 15,
                goal_free_percent: 25,
            },
            last_sweep: Some(SweepReport {
                freed_bytes: 2 << 30,
                errors: vec![String::from("denied")],
                ..SweepReport::default()
            }),
            running: false,
        }
    }

    #[test]
    fn the_text_names_the_space_the_folders_and_the_last_sweep() {
        let text = render(&health());
        assert!(text.contains("10.0 GiB free of 100.0 GiB"), "{text}");
        assert!(text.contains("30.0 GiB /home/sprite/projects/app/target (build), building"));
        assert!(text.contains("last sweep: freed 2.0 GiB in 0 folders, kept 0 busy, 1 errors"));
        assert!(text.contains("error: denied"));
    }

    #[test]
    fn live_capacity_is_separate_from_the_folder_scan() {
        let mut report = health();
        report.observed_ms = Some(42);
        report.free_inodes = Some(123);
        report.temp = Some(TempDisk {
            path: "/tmp".into(),
            total_bytes: 2 << 30,
            free_bytes: 1 << 30,
            free_inodes: Some(0),
        });
        let text = render(&report);
        assert!(text.contains("123 inodes available"));
        assert!(text.contains("temp at /tmp: 1.0 GiB free of 2.0 GiB\n  0 inodes available"));
        let wire = serde_json::to_value(&report).unwrap();
        assert_eq!(wire["observed_ms"], 42);
        assert_eq!(wire["sampled_ms"], 1);
        assert_eq!(serde_json::from_value::<DiskHealth>(wire).unwrap(), report);
    }

    #[test]
    fn the_health_keeps_its_shape_on_the_wire() {
        let value = serde_json::to_value(health()).unwrap();
        assert_eq!(value["folders"][0]["kind"], "build");
        assert_eq!(value["rules"]["low_free_percent"], 15);
        let back: DiskHealth = serde_json::from_value(value).unwrap();
        assert_eq!(back, health());
        assert_eq!(
            serde_json::to_value(SweepScope::Idle).unwrap(),
            serde_json::json!("idle")
        );
    }
}
