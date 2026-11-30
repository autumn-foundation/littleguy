//! The default paths of the config, the database and the socket.
//!
//! They follow the XDG base directories, with `$HOME` as the fallback.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

/// The environment that the defaults read.
#[derive(Debug, Clone, Default)]
pub struct Env {
    /// `$HOME`.
    pub home: Option<PathBuf>,
    /// `$XDG_CONFIG_HOME`.
    pub config_home: Option<PathBuf>,
    /// `$XDG_DATA_HOME`.
    pub data_home: Option<PathBuf>,
}

impl Env {
    /// Reads the process environment. An empty variable counts as unset.
    #[must_use]
    pub fn from_process() -> Self {
        let var = |name: &str| {
            std::env::var_os(name)
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
        };
        Self {
            home: var("HOME"),
            config_home: var("XDG_CONFIG_HOME"),
            data_home: var("XDG_DATA_HOME"),
        }
    }

    fn base(&self, xdg: Option<&PathBuf>, fallback: &str) -> Result<PathBuf> {
        if let Some(dir) = xdg {
            return Ok(dir.join("littleguy"));
        }
        let Some(home) = &self.home else {
            bail!("set HOME, or pass the path explicitly");
        };
        Ok(home.join(fallback).join("littleguy"))
    }

    /// `<config home>/littleguy/lg.toml`.
    ///
    /// # Errors
    ///
    /// Returns an error when neither `XDG_CONFIG_HOME` nor `HOME` is set.
    pub fn config(&self) -> Result<PathBuf> {
        Ok(self
            .base(self.config_home.as_ref(), ".config")?
            .join("lg.toml"))
    }

    /// `<data home>/littleguy/lg.db`.
    ///
    /// # Errors
    ///
    /// Returns an error when neither `XDG_DATA_HOME` nor `HOME` is set.
    pub fn db(&self) -> Result<PathBuf> {
        Ok(self
            .base(self.data_home.as_ref(), ".local/share")?
            .join("lg.db"))
    }

    /// `<data home>/littleguy/lg.sock`.
    ///
    /// # Errors
    ///
    /// Returns an error when neither `XDG_DATA_HOME` nor `HOME` is set.
    pub fn socket(&self) -> Result<PathBuf> {
        Ok(self
            .base(self.data_home.as_ref(), ".local/share")?
            .join("lg.sock"))
    }
}

/// Renames the SQLite file at `old` to `name` in the same folder, and
/// returns the new path. When a file has the name `name`, it takes the
/// first free name of `name.2`, `name.3` and so on. So it never replaces a
/// file.
///
/// The `-wal` and `-shm` files of `old` move with it. A WAL file that
/// stays could join a new file of the old name.
///
/// # Errors
///
/// Returns an error when the rename fails.
pub fn retire(old: &Path, name: &str) -> Result<PathBuf> {
    let mut target = old.with_file_name(name);
    let mut count = 1_u32;
    while target
        .try_exists()
        .with_context(|| format!("reading {}", target.display()))?
    {
        count = count
            .checked_add(1)
            .context("no free name for the old file")?;
        target = old.with_file_name(format!("{name}.{count}"));
    }
    std::fs::rename(old, &target).with_context(|| format!("renaming {}", old.display()))?;
    for suffix in ["-wal", "-shm"] {
        let side = companion(old, suffix);
        if side.try_exists().unwrap_or(false) {
            std::fs::rename(&side, companion(&target, suffix))
                .with_context(|| format!("renaming {}", side.display()))?;
        }
    }
    Ok(target)
}

/// The file beside `path` whose name is the name of `path` and `suffix`.
fn companion(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retire_never_replaces_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str| dir.path().join(name);
        for round in ["one", "two", "three"] {
            std::fs::write(file("memory.db"), round).unwrap();
            retire(&file("memory.db"), "memory.db.imported").unwrap();
        }
        assert!(!file("memory.db").exists());
        let text = |name: &str| std::fs::read_to_string(file(name)).unwrap();
        assert_eq!(text("memory.db.imported"), "one");
        assert_eq!(text("memory.db.imported.2"), "two");
        assert_eq!(text("memory.db.imported.3"), "three");
        assert!(retire(&file("none.db"), "none.db.imported").is_err());

        // The WAL and the shared memory file move with the database.
        for side in ["memory.db", "memory.db-wal", "memory.db-shm"] {
            std::fs::write(file(side), side).unwrap();
        }
        let target = retire(&file("memory.db"), "memory.db.imported").unwrap();
        assert_eq!(target, file("memory.db.imported.4"));
        assert!(!file("memory.db-wal").exists());
        assert!(!file("memory.db-shm").exists());
        assert_eq!(text("memory.db.imported.4-wal"), "memory.db-wal");
        assert_eq!(text("memory.db.imported.4-shm"), "memory.db-shm");
    }

    #[test]
    fn xdg_wins_over_home() {
        let env = Env {
            home: Some(PathBuf::from("/h")),
            config_home: Some(PathBuf::from("/c")),
            data_home: Some(PathBuf::from("/d")),
        };
        assert_eq!(env.config().unwrap(), PathBuf::from("/c/littleguy/lg.toml"));
        assert_eq!(env.db().unwrap(), PathBuf::from("/d/littleguy/lg.db"));
        assert_eq!(env.socket().unwrap(), PathBuf::from("/d/littleguy/lg.sock"));
    }

    #[test]
    fn home_is_the_fallback() {
        let env = Env {
            home: Some(PathBuf::from("/h")),
            ..Env::default()
        };
        assert_eq!(
            env.config().unwrap(),
            PathBuf::from("/h/.config/littleguy/lg.toml")
        );
        assert_eq!(
            env.db().unwrap(),
            PathBuf::from("/h/.local/share/littleguy/lg.db")
        );
    }

    #[test]
    fn no_home_is_an_error() {
        assert!(Env::default().db().is_err());
    }
}
