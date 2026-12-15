//! The default paths of the config, the database and the socket.
//!
//! They follow the XDG base directories, with `$HOME` as the fallback.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

/// The variable that holds the whole config as text (ADR 0056).
pub const CONFIG_TEXT_VAR: &str = "LG_CONFIG_TOML";

/// The file in the data folder that the text of [`CONFIG_TEXT_VAR`] goes to.
pub const ENV_CONFIG_FILE: &str = "lg.env.toml";

/// The environment that the defaults read.
#[derive(Debug, Clone, Default)]
pub struct Env {
    /// `$HOME`.
    pub home: Option<PathBuf>,
    /// `$XDG_CONFIG_HOME`.
    pub config_home: Option<PathBuf>,
    /// `$XDG_DATA_HOME`.
    pub data_home: Option<PathBuf>,
    /// `$LG_CONFIG_TOML`: the whole config as text (ADR 0056).
    pub config_text: Option<String>,
    /// `$USER`: the owner when the config names none.
    pub user: Option<String>,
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
            config_text: std::env::var(CONFIG_TEXT_VAR)
                .ok()
                .filter(|text| !text.trim().is_empty()),
            user: std::env::var("USER")
                .ok()
                .filter(|user| !user.trim().is_empty()),
        }
    }

    /// The config file that `explicit` or `$LG_CONFIG_TOML` names.
    ///
    /// A control plane such as zerg cannot write a file on the host. It
    /// can set the environment of the service. So `$LG_CONFIG_TOML` holds
    /// the whole config. The text must parse, so a bad config fails the
    /// start. It is written to [`ENV_CONFIG_FILE`] in the data folder, and
    /// that file then acts as `--config`. A reload reads that file, so a
    /// new config takes a restart with a new environment.
    ///
    /// # Errors
    ///
    /// Returns an error when both name a config, the text does not parse,
    /// or the file cannot be written.
    pub fn explicit_config(&self, explicit: Option<&Path>) -> Result<Option<PathBuf>> {
        let Some(text) = &self.config_text else {
            return Ok(explicit.map(Path::to_path_buf));
        };
        if explicit.is_some() {
            bail!("set `--config` (or `LG_CONFIG`) or `{CONFIG_TEXT_VAR}`, not both");
        }
        littleguy_core::Config::parse_with_owner(text, self.user.as_deref())
            .with_context(|| format!("the config in `{CONFIG_TEXT_VAR}`"))?;
        let dir = self.data()?;
        std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        let file = dir.join(ENV_CONFIG_FILE);
        // A rename replaces the file whole, so a reader never sees half.
        let next = dir.join(format!("{ENV_CONFIG_FILE}.next"));
        std::fs::write(&next, text).with_context(|| format!("writing {}", next.display()))?;
        std::fs::rename(&next, &file).with_context(|| format!("writing {}", file.display()))?;
        Ok(Some(file))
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

    /// `<data home>/littleguy`: the folder of the database, and of the
    /// file that the text of [`CONFIG_TEXT_VAR`] goes to.
    ///
    /// # Errors
    ///
    /// Returns an error when neither `XDG_DATA_HOME` nor `HOME` is set.
    pub fn data(&self) -> Result<PathBuf> {
        self.base(self.data_home.as_ref(), ".local/share")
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
        Ok(self.data()?.join("lg.db"))
    }

    /// `<data home>/littleguy/lg.sock`.
    ///
    /// # Errors
    ///
    /// Returns an error when neither `XDG_DATA_HOME` nor `HOME` is set.
    pub fn socket(&self) -> Result<PathBuf> {
        Ok(self.data()?.join("lg.sock"))
    }
}

/// `folder` as an absolute path, from the working folder. An empty folder,
/// the parent of `lg.toml`, is the working folder. So a relative config
/// folder never joins twice (ADR `folders-the-config-names`).
#[must_use]
pub fn absolute_folder(folder: &Path) -> PathBuf {
    let absolute = if folder.as_os_str().is_empty() {
        std::env::current_dir()
    } else {
        std::path::absolute(folder)
    };
    absolute.unwrap_or_else(|_| folder.to_path_buf())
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
    fn a_config_folder_becomes_absolute() {
        let cwd = std::env::current_dir().unwrap();
        assert_eq!(absolute_folder(Path::new("")), cwd);
        assert_eq!(absolute_folder(Path::new("conf")), cwd.join("conf"));
        assert_eq!(absolute_folder(Path::new("/etc/lg")), Path::new("/etc/lg"));
    }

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
            config_text: None,
            user: None,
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
    fn the_config_text_becomes_the_config_file() {
        let dir = tempfile::tempdir().unwrap();
        let env = Env {
            data_home: Some(dir.path().to_path_buf()),
            config_text: Some(String::from("owner = \"mark\"\n")),
            ..Env::default()
        };
        let file = env.explicit_config(None).unwrap().unwrap();
        assert_eq!(file, dir.path().join("littleguy").join(ENV_CONFIG_FILE));
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "owner = \"mark\"\n"
        );
        assert_eq!(
            littleguy_core::Config::load(&file).unwrap().owner.as_str(),
            "mark"
        );
        // A second start writes the new text over the old.
        let next = Env {
            config_text: Some(String::from("owner = \"ana\"\n")),
            ..env
        };
        next.explicit_config(None).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "owner = \"ana\"\n");
    }

    /// Issue 123: the text of `LG_CONFIG_TOML` can also name no owner.
    #[test]
    fn a_config_text_without_owner_takes_the_user() {
        let dir = tempfile::tempdir().unwrap();
        let env = Env {
            data_home: Some(dir.path().to_path_buf()),
            config_text: Some(String::from("system = \"hi\"\n")),
            user: Some(String::from("lg")),
            ..Env::default()
        };
        assert!(env.explicit_config(None).unwrap().is_some());
        let lost = Env { user: None, ..env };
        let error = format!("{:#}", lost.explicit_config(None).unwrap_err());
        assert!(error.contains("there is no owner"), "{error}");
    }

    #[test]
    fn a_bad_or_doubled_config_text_fails_the_start() {
        let dir = tempfile::tempdir().unwrap();
        let env = Env {
            data_home: Some(dir.path().to_path_buf()),
            config_text: Some(String::from("owner = \"mark\"\n")),
            ..Env::default()
        };
        let both = env.explicit_config(Some(Path::new("/etc/lg.toml")));
        assert!(both.unwrap_err().to_string().contains("not both"));
        let bad = Env {
            config_text: Some(String::from("owner = [")),
            ..env
        };
        let error = bad.explicit_config(None).unwrap_err();
        assert!(format!("{error:#}").contains(CONFIG_TEXT_VAR), "{error:#}");
        assert!(!dir.path().join("littleguy").join(ENV_CONFIG_FILE).exists());
        // Without the text, the explicit path stands.
        assert_eq!(
            Env::default()
                .explicit_config(Some(Path::new("/etc/lg.toml")))
                .unwrap(),
            Some(PathBuf::from("/etc/lg.toml"))
        );
        assert_eq!(Env::default().explicit_config(None).unwrap(), None);
    }

    #[test]
    fn no_home_is_an_error() {
        assert!(Env::default().db().is_err());
    }
}
