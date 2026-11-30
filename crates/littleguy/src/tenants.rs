//! The owners of one `lg serve` (ADR 0048).
//!
//! The host config names its owner. Its `[fleet] tenants` names the config
//! file of each other owner. Each owner gets a home folder, a socket and a
//! daemon. The host owner keeps the folder of `lg.db` and the socket of
//! `lg`. Each other owner gets `tenants/<owner>/` beside them.
//!
//! A tenant config keeps to its tenant. It cannot name a part that the host
//! binds, and it runs with the `[fleet]` of the host. A tenant reads only
//! its own house keys and the variables of [`TENANT_ENV`].
//!
//! The host operator writes each tenant config. A tenant config can run
//! code and MCP servers as the user of `lg serve`, as the host config can.

use std::path::{Path, PathBuf};

use anyhow::Result;
#[cfg(feature = "fleet")]
use anyhow::{Context, bail};
use littleguy_core::Config;
#[cfg(feature = "fleet")]
use littleguy_core::tenant_name::{RULE, is_tenant_name};
#[cfg(feature = "fleet")]
use littleguy_core::{FleetConfig, OwnerName, UiConfig};

/// The folder of the tenant homes and sockets, beside those of the host.
#[cfg(feature = "fleet")]
pub const TENANTS_DIR: &str = "tenants";

/// The database name that anchors the home folder of an owner.
#[cfg(feature = "fleet")]
pub const HOME_DB: &str = "lg.db";

/// The variables of the environment that a tenant reads: the keys of the
/// models and of web search. Every other secret of a tenant is one of its
/// own sealed house keys.
#[cfg(feature = "fleet")]
pub const TENANT_ENV: &[&str] = &[
    "ANTHROPIC_API_KEY",
    "OPENAI_API_KEY",
    "OPENROUTER_API_KEY",
    crate::tools::SEARCH_KEY_ENV,
];

/// One owner of the host, and where its files live.
#[derive(Debug, Clone)]
pub struct Owner {
    /// The config of the owner. A tenant config holds the host fleet.
    pub config: Config,
    /// The config file that a reload reads.
    pub file: Option<PathBuf>,
    /// The database path. Its folder is the home of the owner.
    pub db: PathBuf,
    /// The socket of the owner.
    pub socket: PathBuf,
    /// Whether the owner is the host owner.
    pub host: bool,
}

/// The owners that `config` serves: the host owner first, then each tenant
/// of `[fleet] tenants`. `file` is the host config file, and a relative
/// tenant path starts at its folder.
///
/// # Errors
///
/// Returns an error when a tenant config does not load, breaks a tenant
/// rule, or names an owner twice.
#[cfg_attr(
    not(feature = "fleet"),
    expect(
        clippy::unnecessary_wraps,
        reason = "a build with `fleet` loads tenant configs here"
    )
)]
pub fn owners(
    config: &Config,
    file: Option<&Path>,
    db: &Path,
    socket: &Path,
) -> Result<Vec<Owner>> {
    let host = Owner {
        config: config.clone(),
        file: file.map(Path::to_path_buf),
        db: db.to_path_buf(),
        socket: socket.to_path_buf(),
        host: true,
    };
    #[cfg(feature = "fleet")]
    {
        tenant_owners(host, file, db, socket)
    }
    #[cfg(not(feature = "fleet"))]
    {
        // `features::check` refuses a `[fleet]` in this build.
        let _ = (file, db, socket);
        Ok(vec![host])
    }
}

/// The host owner and each tenant of its `[fleet]`.
#[cfg(feature = "fleet")]
fn tenant_owners(host: Owner, file: Option<&Path>, db: &Path, socket: &Path) -> Result<Vec<Owner>> {
    let Some(fleet) = host.config.fleet.clone() else {
        return Ok(vec![host]);
    };
    let mut owners = vec![host];
    for tenant in &fleet.tenants {
        let path = if tenant.is_absolute() {
            tenant.clone()
        } else {
            let base = file.and_then(Path::parent).with_context(|| {
                format!(
                    "the tenant config {} is relative, and no host config file names its folder",
                    tenant.display()
                )
            })?;
            base.join(tenant)
        };
        let loaded = Config::load(&path).with_context(|| format!("reading {}", path.display()))?;
        let loaded = as_tenant(loaded, &fleet)
            .with_context(|| format!("the tenant config {}", path.display()))?;
        let owner = loaded.owner.clone();
        if owners.iter().any(|known| known.config.owner == owner) {
            bail!("two tenants have the owner `{owner}`");
        }
        owners.push(Owner {
            db: home_of(db, &owner).join(HOME_DB),
            socket: socket_of(socket, &owner),
            config: loaded,
            file: Some(path),
            host: false,
        });
    }
    Ok(owners)
}

/// `config` as a tenant of `fleet`: it gets the fleet of the host, so its
/// stores live in its tenant database.
///
/// # Errors
///
/// Returns an error when the owner is no tenant name, or the config names
/// a part that the host binds: `[fleet]`, `[hooks]`, `[ui]` or
/// `[san_mateo]`.
#[cfg(feature = "fleet")]
pub fn as_tenant(mut config: Config, fleet: &FleetConfig) -> Result<Config> {
    let owner = config.owner.as_str();
    if !is_tenant_name(owner) {
        bail!("owner `{owner}` {RULE}");
    }
    let refused = [
        (config.fleet.is_some(), "[fleet]"),
        (config.hooks.is_some(), "[hooks]"),
        (config.ui != UiConfig::default(), "[ui]"),
        (config.san_mateo.is_some(), "[san_mateo]"),
    ];
    for (set, section) in refused {
        if set {
            bail!("{section} binds a part of the host, so a tenant config cannot set it");
        }
    }
    config.fleet = Some(FleetConfig {
        tenants: Vec::new(),
        ..fleet.clone()
    });
    Ok(config)
}

/// The owner that the `--tenant` flag names.
///
/// # Errors
///
/// Returns an error when the name is no tenant name, so a socket path
/// never leaves the tenant folder.
#[cfg(feature = "fleet")]
pub fn tenant_flag(name: &str) -> Result<OwnerName> {
    if !is_tenant_name(name) {
        bail!("--tenant `{name}` {RULE}");
    }
    Ok(OwnerName::new(name)?)
}

/// The marker that a runtime leaves at `db` when it moves into a fleet. It
/// holds the new path. A daemon without that fleet refuses to start on
/// `db`, so it never starts an empty runtime there.
#[must_use]
pub fn moved_marker(db: &Path) -> PathBuf {
    let mut name = db.as_os_str().to_os_string();
    name.push(".moved");
    PathBuf::from(name)
}

/// The home folder of the tenant `owner`, beside the host database `db`.
#[cfg(feature = "fleet")]
#[must_use]
pub fn home_of(db: &Path, owner: &OwnerName) -> PathBuf {
    db.parent()
        .unwrap_or_else(|| Path::new("."))
        .join(TENANTS_DIR)
        .join(owner.as_str())
}

/// The socket of the tenant `owner`, beside the host socket `socket`.
#[cfg(feature = "fleet")]
#[must_use]
pub fn socket_of(socket: &Path, owner: &OwnerName) -> PathBuf {
    socket
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(TENANTS_DIR)
        .join(format!("{owner}.sock"))
}

#[cfg(test)]
#[cfg(feature = "fleet")]
mod tests {
    use super::*;

    const HOST: &str =
        "owner = \"mark\"\n[fleet]\ntenants = [\"ana.toml\"]\n[fleet.replica]\npath = \"/r\"";

    fn write(dir: &Path, name: &str, text: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, text).unwrap();
        path
    }

    #[test]
    fn a_host_without_a_fleet_serves_its_owner_alone() {
        let config = Config::parse("owner = \"mark\"").unwrap();
        let owners = owners(
            &config,
            None,
            Path::new("/d/lg.db"),
            Path::new("/d/lg.sock"),
        )
        .unwrap();
        assert_eq!(owners.len(), 1);
        assert!(owners[0].host);
        assert_eq!(owners[0].db, Path::new("/d/lg.db"));
        assert_eq!(owners[0].socket, Path::new("/d/lg.sock"));
    }

    #[test]
    fn each_tenant_gets_a_home_a_socket_and_the_host_fleet() {
        let dir = tempfile::tempdir().unwrap();
        let file = write(dir.path(), "lg.toml", HOST);
        write(
            dir.path(),
            "ana.toml",
            "owner = \"ana\"\nsystem = \"Be brief.\"",
        );
        let config = Config::load(&file).unwrap();
        let owners = owners(
            &config,
            Some(&file),
            Path::new("/d/lg.db"),
            Path::new("/s/lg.sock"),
        )
        .unwrap();
        assert_eq!(owners.len(), 2);
        let ana = &owners[1];
        assert!(!ana.host);
        assert_eq!(ana.config.owner.as_str(), "ana");
        assert_eq!(ana.config.system, "Be brief.");
        assert_eq!(ana.db, Path::new("/d/tenants/ana/lg.db"));
        assert_eq!(ana.socket, Path::new("/s/tenants/ana.sock"));
        assert_eq!(
            ana.file.as_deref(),
            Some(dir.path().join("ana.toml").as_path())
        );
        let fleet = ana.config.fleet.as_ref().unwrap();
        assert!(fleet.tenants.is_empty(), "a tenant names no tenants");
        assert_eq!(fleet.replica, config.fleet.as_ref().unwrap().replica);
    }

    #[test]
    fn a_tenant_cannot_bind_a_part_of_the_host() {
        let host = Config::parse(HOST).unwrap();
        let fleet = host.fleet.as_ref().unwrap();
        for bad in [
            "[fleet.replica]\npath = \"/r\"",
            "[hooks]",
            "[ui]\nbind = \"127.0.0.1:9\"",
            "[san_mateo]",
        ] {
            let config = Config::parse(&format!("owner = \"ana\"\n{bad}")).unwrap();
            let error = as_tenant(config, fleet).unwrap_err().to_string();
            assert!(error.contains("binds a part of the host"), "{bad}: {error}");
        }
        let error = as_tenant(Config::parse("owner = \"Ana\"").unwrap(), fleet)
            .unwrap_err()
            .to_string();
        assert!(error.contains("not a tenant name"), "{error}");
    }

    #[test]
    fn two_owners_with_one_name_fail() {
        let dir = tempfile::tempdir().unwrap();
        let file = write(dir.path(), "lg.toml", HOST);
        write(dir.path(), "ana.toml", "owner = \"mark\"");
        let config = Config::load(&file).unwrap();
        let error = owners(
            &config,
            Some(&file),
            Path::new("/d/lg.db"),
            Path::new("/d/lg.sock"),
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("two tenants"), "{error}");
    }

    #[test]
    fn a_missing_tenant_config_names_its_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = write(dir.path(), "lg.toml", HOST);
        let config = Config::load(&file).unwrap();
        let error = owners(
            &config,
            Some(&file),
            Path::new("/d/lg.db"),
            Path::new("/d/lg.sock"),
        )
        .unwrap_err();
        assert!(format!("{error:#}").contains("ana.toml"), "{error:#}");
    }

    #[test]
    fn an_absolute_tenant_path_needs_no_host_file() {
        let dir = tempfile::tempdir().unwrap();
        let ana = write(dir.path(), "ana.toml", "owner = \"ana\"");
        let host = format!(
            "owner = \"mark\"\n[fleet]\ntenants = [\"{}\"]\n[fleet.replica]\npath = \"/r\"",
            ana.display()
        );
        let config = Config::parse(&host).unwrap();
        let owners = owners(
            &config,
            None,
            Path::new("/d/lg.db"),
            Path::new("/d/lg.sock"),
        )
        .unwrap();
        assert_eq!(owners[1].file.as_deref(), Some(ana.as_path()));
        // A relative path needs the folder of a host file.
        let error = owners_of_relative();
        assert!(error.contains("no host config file"), "{error}");
    }

    fn owners_of_relative() -> String {
        let config = Config::parse(HOST).unwrap();
        owners(
            &config,
            None,
            Path::new("/d/lg.db"),
            Path::new("/d/lg.sock"),
        )
        .unwrap_err()
        .to_string()
    }

    #[test]
    fn the_tenant_flag_takes_only_a_tenant_name() {
        assert_eq!(tenant_flag("ana").unwrap().as_str(), "ana");
        for bad in ["../x", "a/b", "Ana", "", "a.b", "-a"] {
            let error = tenant_flag(bad).unwrap_err().to_string();
            assert!(error.contains("not a tenant name"), "{bad}: {error}");
        }
    }

    #[test]
    fn the_marker_sits_beside_the_database() {
        assert_eq!(
            moved_marker(Path::new("/d/lg.db")),
            Path::new("/d/lg.db.moved")
        );
    }
}
