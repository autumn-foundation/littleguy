//! The disk requests of the owner and the settings of the build sweep (ADR
//! `old-builds-leave-the-disk`).
//!
//! The daemon keeps one [`Disk`] for its life. Each publish of a view gives
//! it the settings of the newest config, so a reload or a move of the
//! checkouts reaches the next pass.

#[cfg(feature = "disk")]
use std::path::{Path, PathBuf};
#[cfg(feature = "disk")]
use std::sync::Arc;

use crate::protocol::{Request, Response};

#[cfg(feature = "disk")]
use crate::disk::sweep::{Disk, Settings};

/// The cargo home: `CARGO_HOME`, then `~/.cargo`, when the folder exists.
#[cfg(feature = "disk")]
fn default_cargo_home() -> Option<PathBuf> {
    std::env::var_os("CARGO_HOME")
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|home| !home.is_empty())
                .map(|home| PathBuf::from(home).join(".cargo"))
        })
        .filter(|home| home.is_dir())
}

/// `path` from `base` when it is relative.
#[cfg(feature = "disk")]
fn from_base(base: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        base.join(path)
    }
}

/// The settings of the sweep for `config`.
///
/// - `base` is the folder of the config file.
/// - `projects` is the folder of the checkouts, when the config has
///   projects.
/// - `db` is the database of the owner. The report describes its disk.
#[cfg(feature = "disk")]
#[must_use]
pub fn settings(
    config: &littleguy_core::Config,
    base: &Path,
    projects: Option<PathBuf>,
    db: &Path,
) -> Settings {
    let section = config.disk.clone().unwrap_or_default();
    let mut roots: Vec<PathBuf> = projects.into_iter().collect();
    roots.extend(section.roots.iter().map(|root| from_base(base, root)));
    let cargo_home = section
        .cargo_home
        .as_deref()
        .map(|home| from_base(base, home))
        .or_else(default_cargo_home);
    let disk_path = db
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .map_or_else(|| base.to_path_buf(), Path::to_path_buf);
    Settings {
        config: section,
        roots,
        cargo_home,
        disk_path,
    }
}

/// The answer to a disk request: the report, after an ask for a sweep
/// when the request asks for one.
#[cfg(feature = "disk")]
pub fn answer(disk: Option<&Arc<Disk>>, request: &Request) -> Response {
    let Some(disk) = disk else {
        return Response::Error {
            message: String::from("the build sweep has not started yet"),
        };
    };
    if let Request::DiskSweep { scope } = request {
        disk.ask(*scope);
    }
    match disk.health() {
        Ok(health) => Response::Disk {
            disk: Box::new(health),
        },
        Err(error) => Response::Error {
            message: format!("the disk cannot be read: {error}"),
        },
    }
}

/// The answer to a disk request, in a build without the sweep.
#[cfg(not(feature = "disk"))]
pub fn answer(request: &Request) -> Response {
    let _ = request;
    Response::Off {
        message: crate::features::missing("the disk report and the build sweep", "disk"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "disk")]
    #[test]
    fn a_relative_folder_comes_from_the_base() {
        assert_eq!(
            from_base(Path::new("/srv/lg"), Path::new("builds")),
            PathBuf::from("/srv/lg/builds")
        );
        assert_eq!(
            from_base(Path::new("/srv/lg"), Path::new("/opt/rust")),
            PathBuf::from("/opt/rust")
        );
    }

    #[cfg(feature = "disk")]
    #[test]
    fn the_settings_join_the_checkouts_and_the_roots() {
        let config = littleguy_core::Config::parse(
            "owner = \"mark\"\n[disk]\nroots = [\"builds\"]\ncargo_home = \"cargo\"\n",
        )
        .unwrap();
        let settings = settings(
            &config,
            Path::new("/srv/lg"),
            Some(PathBuf::from("/srv/lg/projects")),
            Path::new("/srv/lg/data/mark.db"),
        );
        assert_eq!(
            settings.roots,
            [
                PathBuf::from("/srv/lg/projects"),
                PathBuf::from("/srv/lg/builds")
            ]
        );
        assert_eq!(settings.cargo_home, Some(PathBuf::from("/srv/lg/cargo")));
        assert_eq!(settings.disk_path, PathBuf::from("/srv/lg/data"));
        assert!(settings.config.sweep, "the sweep is on by default");
    }

    /// The config folder, not the folder of the config file, is the base
    /// of a relative root. For `LG_CONFIG_TOML`, the file is beside the
    /// database, and the folder is the data folder (issue #163).
    #[cfg(feature = "disk")]
    #[test]
    fn a_relative_root_starts_at_the_config_folder() {
        let dir = tempfile::tempdir().unwrap();
        let config =
            littleguy_core::Config::parse("owner = \"mark\"\n[disk]\nroots = [\"builds\"]\n")
                .unwrap();
        let home = dir.path().join("home");
        let data = dir.path().join("data");
        let daemon = super::super::Daemon::open(
            &home.join("lg.db"),
            &config,
            std::sync::Arc::new(littleguy_models::OfflineModel::new()),
            1000,
            false,
        )
        .unwrap()
        .with_config_file(home.join("lg.env.toml"), None);
        // Without a config folder, the folder of the file is the base.
        assert!(daemon.disk_settings().roots.contains(&home.join("builds")));
        let daemon = daemon.with_config_dir(data.clone());
        let roots = daemon.disk_settings().roots;
        assert!(roots.contains(&data.join("builds")), "{roots:?}");
        assert!(!roots.contains(&home.join("builds")), "{roots:?}");
    }

    #[cfg(feature = "disk")]
    #[test]
    fn a_daemon_before_its_sweep_says_so() {
        let Response::Error { message } = answer(None, &Request::Disk) else {
            panic!("an error");
        };
        assert!(message.contains("not started"), "{message}");
    }

    #[cfg(feature = "disk")]
    #[test]
    fn a_sweep_request_asks_and_answers_the_report() {
        let dir = tempfile::tempdir().unwrap();
        let config = littleguy_core::Config::parse("owner = \"mark\"\n").unwrap();
        let disk = Disk::new(settings(
            &config,
            dir.path(),
            None,
            &dir.path().join("x.db"),
        ));
        let Response::Disk { disk: health } = answer(
            Some(&disk),
            &Request::DiskSweep {
                scope: crate::disk::SweepScope::Idle,
            },
        ) else {
            panic!("a report");
        };
        assert!(health.running);
        assert!(health.total_bytes > 0);
    }

    #[cfg(not(feature = "disk"))]
    #[test]
    fn a_build_without_the_sweep_says_it_is_off() {
        assert!(matches!(answer(&Request::Disk), Response::Off { .. }));
    }
}
