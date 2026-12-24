//! The default paths of the config, the database and the socket.
//!
//! They follow the XDG base directories, with `$HOME` as the fallback. On
//! Windows, `%APPDATA%` holds the config and `%LOCALAPPDATA%` the data,
//! unless an XDG variable is set.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use crate::system::{close, private_dir, private_file};

/// The variable that holds the whole config as text (ADR 0056).
pub const CONFIG_TEXT_VAR: &str = "LG_CONFIG_TOML";

/// The suffix of the file beside the database that holds the text of
/// [`CONFIG_TEXT_VAR`]. `lg.db` gets `lg.env.toml`.
const ENV_CONFIG_SUFFIX: &str = ".env.toml";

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

/// The first of the environment variables `names` that is set to a path.
/// An empty variable counts as unset.
fn first_var(names: &[&str]) -> Option<PathBuf> {
    names
        .iter()
        .filter_map(std::env::var_os)
        .find(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// The home folder of the user: `$HOME`, or `%USERPROFILE%` on Windows.
#[must_use]
pub fn home() -> Option<PathBuf> {
    first_var(if cfg!(windows) {
        &["HOME", "USERPROFILE"]
    } else {
        &["HOME"]
    })
}

impl Env {
    /// Reads the process environment. An empty variable counts as unset.
    #[must_use]
    pub fn from_process() -> Self {
        // Windows names each of these another way.
        let (config, data, user): (&[&str], &[&str], &str) = if cfg!(windows) {
            (
                &["XDG_CONFIG_HOME", "APPDATA"],
                &["XDG_DATA_HOME", "LOCALAPPDATA"],
                "USERNAME",
            )
        } else {
            (&["XDG_CONFIG_HOME"], &["XDG_DATA_HOME"], "USER")
        };
        Self {
            home: home(),
            config_home: first_var(config),
            data_home: first_var(data),
            config_text: std::env::var(CONFIG_TEXT_VAR)
                .ok()
                .filter(|text| !text.trim().is_empty()),
            user: std::env::var("USER")
                .or_else(|_| std::env::var(user))
                .ok()
                .filter(|user| !user.trim().is_empty()),
        }
    }

    /// The config in `$LG_CONFIG_TOML`, or `None` when it is unset.
    ///
    /// A control plane such as zerg cannot write a file on the host. It
    /// can set the environment of the service. So `$LG_CONFIG_TOML` holds
    /// the whole config. The text must parse, so a bad config fails the
    /// start. This function writes no file. Only the daemon that holds the
    /// database writes the text (see [`write_env_config`], issue #163).
    ///
    /// # Errors
    ///
    /// Returns an error when `explicit` and the text both name a config,
    /// or the text does not parse. `default_owner` is the owner when the
    /// text names none.
    pub fn text_config(
        &self,
        explicit: Option<&Path>,
        default_owner: Option<&str>,
    ) -> Result<Option<littleguy_core::Config>> {
        let Some(text) = &self.config_text else {
            return Ok(None);
        };
        if explicit.is_some() {
            bail!("set `--config` (or `LG_CONFIG`) or `{CONFIG_TEXT_VAR}`, not both");
        }
        let config = littleguy_core::Config::parse_with_owner(text, default_owner)
            .with_context(|| format!("the config in `{CONFIG_TEXT_VAR}`"))?;
        Ok(Some(config))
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

    /// `<data home>/littleguy`: the folder of the default database.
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

/// The file that holds the text of [`CONFIG_TEXT_VAR`] for the database
/// `db`. It is beside `db`, so each database has its own file.
///
/// The name is the name of `db` without `.db`, and then `.env.toml`. Only
/// `.db` goes, so `a.db` and `a.sqlite` get two files. A database `a` with
/// no extension shares the file of `a.db`: do not put both in one folder.
#[must_use]
pub fn env_config_file(db: &Path) -> PathBuf {
    let base = if db.extension().is_some_and(|ext| ext == "db") {
        db.with_extension("")
    } else {
        db.to_path_buf()
    };
    companion(&base, ENV_CONFIG_SUFFIX)
}

/// Writes `text` to `file`. A rename replaces the file whole, so a reader
/// never sees half. Only the daemon that holds the database calls this.
///
/// The file is private (mode 0600), because the config can hold the
/// system prompt. The temporary file is new: a link at its name does not
/// send the text to another file.
///
/// # Errors
///
/// Returns an error when the folder or the file cannot be written.
pub fn write_env_config(file: &Path, text: &str) -> Result<()> {
    use std::io::Write as _;
    if let Some(dir) = file.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        private_folder(dir)?;
    }
    let next = companion(file, ".next");
    // A stop between the create and the rename leaves the old file here.
    match std::fs::remove_file(&next) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            return Err(error).with_context(|| format!("removing {}", next.display()));
        }
        _ => {}
    }
    private_file(std::fs::OpenOptions::new().write(true).create_new(true))
        .open(&next)
        .and_then(|mut out| out.write_all(text.as_bytes()))
        .with_context(|| format!("writing {}", next.display()))?;
    std::fs::rename(&next, file).with_context(|| format!("writing {}", file.display()))?;
    Ok(())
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
/// stays could join a new file of the old name. The files keep the rows of
/// the owner, so they turn private as [`close_database`] says.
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
    close_database(&target)?;
    Ok(target)
}

/// Keeps each file that [`retire`] named `name` in the folder `home` to
/// the owner. A file that an older daemon retired can be open to others.
///
/// # Errors
///
/// Returns an error when a mode cannot be set.
#[cfg(feature = "durability")]
pub fn close_retired(home: &Path, name: &str) -> Result<()> {
    let mut file = home.join(name);
    let mut count = 1_u32;
    while file.exists() {
        close_database(&file)?;
        count = count.saturating_add(1);
        file = home.join(format!("{name}.{count}"));
    }
    Ok(())
}

/// Makes the folder `dir` that holds the files of the owner, with mode
/// 0700. Only the owner reads the turns that the socket guards, so other
/// users must not read them in the files either. A folder above `dir` that
/// is missing gets the usual mode. A folder that exists keeps its mode:
/// the owner may have made it for more than littleguy.
///
/// # Errors
///
/// Returns an error when a folder cannot be made.
pub fn private_folder(dir: &Path) -> Result<()> {
    if let Some(parent) = dir.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating {}", parent.display()))?;
    }
    match private_dir().create(dir) {
        Err(error) if error.kind() != std::io::ErrorKind::AlreadyExists => {
            Err(error).with_context(|| format!("creating {}", dir.display()))
        }
        _ => Ok(()),
    }
}

/// Keeps the folder `dir`, which only littleguy makes and fills, to the
/// owner: mode 0700. Its parent is made private, as the folder of the
/// database is. A missing `dir` stays missing: its store makes it, and a
/// move of the store may need it gone until the move settles. So call
/// this before the store opens, for the parent, and after, for `dir`. A
/// folder open to others loses the bits of the group and of other users.
///
/// # Errors
///
/// Returns an error when the parent cannot be made or a mode cannot be
/// set.
#[cfg(feature = "aletheia")]
pub fn private_store_folder(dir: &Path) -> Result<()> {
    if let Some(parent) = dir.parent().filter(|p| !p.as_os_str().is_empty()) {
        private_folder(parent)?;
    }
    close_folder(dir)
}

/// Takes the bits of the group and of other users from the folder `dir`,
/// which only littleguy fills. A missing folder and a link stay as they
/// are.
///
/// # Errors
///
/// Returns an error when the mode cannot be set.
#[cfg(any(feature = "aletheia", feature = "durability"))]
pub fn close_folder(dir: &Path) -> Result<()> {
    let Ok(meta) = std::fs::symlink_metadata(dir) else {
        return Ok(());
    };
    if meta.is_dir() {
        close(dir, &meta).with_context(|| format!("setting the mode of {}", dir.display()))?;
    }
    Ok(())
}

/// Keeps the SQLite file `db` and its `-wal` and `-shm` files to the
/// owner: mode 0600, before SQLite opens it. A new file starts with that
/// mode, and SQLite gives its log the mode of the file. A file that an
/// older daemon left open to others loses the bits of the group and of
/// other users. A folder that the owner made may let other users in, so
/// each file must keep them out itself.
///
/// # Errors
///
/// Returns an error when a file cannot be made or its mode cannot be set.
pub fn private_database(db: &Path) -> Result<()> {
    match private_file(std::fs::OpenOptions::new().write(true).create_new(true)).open(db) {
        Err(error) if error.kind() != std::io::ErrorKind::AlreadyExists => {
            return Err(error).with_context(|| format!("creating {}", db.display()));
        }
        _ => {}
    }
    close_database(db)
}

/// Takes the bits of the group and of other users from the SQLite file
/// `db` and its `-wal` and `-shm` files. A missing file stays missing, so
/// a store that makes or restores its own file can call this after it.
///
/// # Errors
///
/// Returns an error when a mode cannot be set.
pub fn close_database(db: &Path) -> Result<()> {
    for file in [
        db.to_path_buf(),
        companion(db, "-wal"),
        companion(db, "-shm"),
    ] {
        // A link keeps the mode of its file. The store that opens it
        // decides whether a link may stand there.
        let Ok(meta) = std::fs::symlink_metadata(&file) else {
            continue;
        };
        if meta.is_file() {
            close(&file, &meta)
                .with_context(|| format!("setting the mode of {}", file.display()))?;
        }
    }
    Ok(())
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

    /// The mode of `path`, without the kind of file.
    #[cfg(unix)]
    fn mode_of(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::symlink_metadata(path)
            .unwrap()
            .permissions()
            .mode()
            & 0o777
    }

    /// Sets the mode of `path`.
    #[cfg(unix)]
    fn set_mode(path: &Path, mode: u32) {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_new_data_folder_is_private_and_an_old_one_keeps_its_mode() {
        let root = tempfile::tempdir().unwrap();
        let new = root.path().join("share").join("littleguy");
        private_folder(&new).unwrap();
        assert_eq!(mode_of(&new), 0o700);
        // The folder of the owner keeps its mode, and a second call is fine.
        let old = root.path().join("mine");
        std::fs::create_dir(&old).unwrap();
        set_mode(&old, 0o755);
        private_folder(&old).unwrap();
        private_folder(&new).unwrap();
        assert_eq!(mode_of(&old), 0o755);
    }

    #[cfg(unix)]
    #[cfg(feature = "aletheia")]
    #[test]
    fn a_store_folder_turns_private() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        let store = data.join("memory.aletheia");
        // The store makes its folder, so a missing one stays missing.
        private_store_folder(&store).unwrap();
        assert_eq!(mode_of(&data), 0o700);
        assert!(!store.exists());
        std::fs::create_dir(&store).unwrap();
        set_mode(&store, 0o755);
        private_store_folder(&store).unwrap();
        assert_eq!(mode_of(&store), 0o700);
    }

    #[cfg(unix)]
    #[test]
    fn a_database_starts_private_and_an_open_one_turns_private() {
        let root = tempfile::tempdir().unwrap();
        let db = root.path().join("lg.db");
        private_database(&db).unwrap();
        assert_eq!(mode_of(&db), 0o600);
        assert_eq!(std::fs::read(&db).unwrap(), b"");
        std::fs::write(&db, "rows").unwrap();
        std::fs::write(companion(&db, "-wal"), "log").unwrap();
        for file in [db.clone(), companion(&db, "-wal")] {
            set_mode(&file, 0o664);
        }
        private_database(&db).unwrap();
        assert_eq!(mode_of(&db), 0o600);
        assert_eq!(mode_of(&companion(&db, "-wal")), 0o600);
        // The rows stay.
        assert_eq!(std::fs::read_to_string(&db).unwrap(), "rows");
    }

    #[cfg(unix)]
    #[test]
    fn a_link_at_the_database_keeps_the_mode_of_its_file() {
        let root = tempfile::tempdir().unwrap();
        let other = root.path().join("other.db");
        std::fs::write(&other, "theirs").unwrap();
        set_mode(&other, 0o644);
        let db = root.path().join("lg.db");
        std::os::unix::fs::symlink(&other, &db).unwrap();
        private_database(&db).unwrap();
        assert_eq!(mode_of(&other), 0o644);
    }

    #[test]
    fn a_config_folder_becomes_absolute() {
        let cwd = std::env::current_dir().unwrap();
        assert_eq!(absolute_folder(Path::new("")), cwd);
        assert_eq!(absolute_folder(Path::new("conf")), cwd.join("conf"));
        let absolute = cwd.join("etc");
        assert_eq!(absolute_folder(&absolute), absolute);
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
    fn the_config_text_is_read_in_memory() {
        let dir = tempfile::tempdir().unwrap();
        let env = Env {
            data_home: Some(dir.path().to_path_buf()),
            config_text: Some(String::from("owner = \"mark\"\n")),
            ..Env::default()
        };
        let config = env.text_config(None, None).unwrap().unwrap();
        assert_eq!(config.owner.as_str(), "mark");
        // A read writes no file (issue #163).
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn the_config_text_file_is_beside_the_database() {
        let env = Env {
            data_home: Some(PathBuf::from("/d")),
            ..Env::default()
        };
        // The default database keeps the old path.
        assert_eq!(
            env_config_file(&env.db().unwrap()),
            PathBuf::from("/d/littleguy/lg.env.toml")
        );
        // Two databases in one folder get two files.
        assert_eq!(
            env_config_file(Path::new("/a/one.db")),
            PathBuf::from("/a/one.env.toml")
        );
        assert_eq!(
            env_config_file(Path::new("/a/two.db")),
            PathBuf::from("/a/two.env.toml")
        );
        // Only `.db` goes, so `one.sqlite` does not share the file of
        // `one.db`.
        assert_eq!(
            env_config_file(Path::new("/a/one.sqlite")),
            PathBuf::from("/a/one.sqlite.env.toml")
        );
        assert_eq!(
            env_config_file(Path::new("/a/one.data.db")),
            PathBuf::from("/a/one.data.env.toml")
        );
    }

    #[test]
    fn a_write_replaces_the_config_text_file_whole() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("home").join("lg.env.toml");
        write_env_config(&file, "owner = \"mark\"\n").unwrap();
        assert_eq!(
            littleguy_core::Config::load(&file).unwrap().owner.as_str(),
            "mark"
        );
        write_env_config(&file, "owner = \"ana\"\n").unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "owner = \"ana\"\n");
        // The temporary file does not stay.
        assert_eq!(
            std::fs::read_dir(file.parent().unwrap()).unwrap().count(),
            1
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_write_is_private_and_follows_no_link() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("lg.env.toml");
        // A link at the temporary name must not send the text elsewhere.
        let victim = dir.path().join("victim");
        std::fs::write(&victim, "keep").unwrap();
        std::os::unix::fs::symlink(&victim, dir.path().join("lg.env.toml.next")).unwrap();
        write_env_config(&file, "owner = \"mark\"\n").unwrap();
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "keep");
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "owner = \"mark\"\n"
        );
        let mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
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
        let config = env.text_config(None, Some("lg")).unwrap().unwrap();
        assert_eq!(config.owner.as_str(), "lg");
        let error = format!("{:#}", env.text_config(None, None).unwrap_err());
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
        let both = env.text_config(Some(Path::new("/etc/lg.toml")), None);
        assert!(both.unwrap_err().to_string().contains("not both"));
        let bad = Env {
            config_text: Some(String::from("owner = [")),
            ..env
        };
        let error = bad.text_config(None, None).unwrap_err();
        assert!(format!("{error:#}").contains(CONFIG_TEXT_VAR), "{error:#}");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        // Without the text, there is no config of the environment.
        assert!(
            Env::default()
                .text_config(Some(Path::new("/etc/lg.toml")), None)
                .unwrap()
                .is_none()
        );
        assert!(Env::default().text_config(None, None).unwrap().is_none());
    }

    #[test]
    fn no_home_is_an_error() {
        assert!(Env::default().db().is_err());
    }
}
