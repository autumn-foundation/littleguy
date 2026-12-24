//! Expands the folders and the catalog file that the config names (ADR
//! `folders-the-config-names`).

use std::path::{Path, PathBuf};

use super::{Config, ConfigError};

impl Config {
    /// Expands `[skills] dir`, `[scripts] dir`, `[projects] dir` and
    /// `[san_mateo] catalog` with [`crate::folder_path::expand`]. `base` is
    /// the folder of the config file. `home` is `$HOME`. Call it once, when
    /// the config loads.
    ///
    /// # Errors
    ///
    /// Returns an error that names the key when a path is not valid.
    pub fn expand_folders(
        &mut self,
        base: Option<&Path>,
        home: Option<&Path>,
    ) -> Result<(), ConfigError> {
        let expand = |key: &'static str, dir: &mut Option<PathBuf>| -> Result<(), ConfigError> {
            if let Some(named) = dir.as_deref() {
                let expanded = crate::folder_path::expand(named, base, home)
                    .map_err(|reason| ConfigError::Folder { key, reason })?;
                *dir = Some(expanded);
            }
            Ok(())
        };
        expand("[skills] dir", &mut self.skills.dir)?;
        if let Some(scripts) = &mut self.scripts {
            expand("[scripts] dir", &mut scripts.dir)?;
        }
        if let Some(projects) = &mut self.projects {
            expand("[projects] dir", &mut projects.dir)?;
        }
        if let Some(san_mateo) = &mut self.san_mateo {
            expand("[san_mateo] catalog", &mut san_mateo.catalog)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::folder_path::FolderError;

    const REMOTE: &str = "[san_mateo]\nremote = { url = \"https://zerg.fly.dev/sm\", \
                          bearer_env = \"ZERG_MCP_TOKEN\" }\n\
                          [[san_mateo.integration]]\nkey = \"github\"\nprovider = \"github\"\n";

    fn config(skills: &str, scripts: &str, projects: &str) -> Config {
        Config::parse(&format!(
            "owner = \"qa\"\n{REMOTE}[sandbox]\nbackend = \"process\"\n\
             [scripts]\ndir = \"{scripts}\"\n[skills]\ndir = \"{skills}\"\n\
             [projects]\ndir = \"{projects}\"\n"
        ))
        .unwrap()
    }

    fn dirs(config: &Config) -> [Option<PathBuf>; 3] {
        [
            config.skills.dir.clone(),
            config.scripts.as_ref().and_then(|s| s.dir.clone()),
            config.projects.as_ref().and_then(|p| p.dir.clone()),
        ]
    }

    #[test]
    fn the_readme_folders_go_to_the_home_folder() {
        let mut config = config("~/notes/skills", "~/notes/scripts", "~/code");
        config
            .expand_folders(Some(Path::new("/etc/lg")), Some(Path::new("/home/qa")))
            .unwrap();
        assert_eq!(
            dirs(&config),
            [
                Some(PathBuf::from("/home/qa/notes/skills")),
                Some(PathBuf::from("/home/qa/notes/scripts")),
                Some(PathBuf::from("/home/qa/code")),
            ]
        );
    }

    #[test]
    fn relative_folders_start_at_the_config_folder() {
        let mut config = config("skills", "./scripts", "/srv/projects");
        config
            .expand_folders(Some(Path::new("/etc/lg")), None)
            .unwrap();
        assert_eq!(
            dirs(&config),
            [
                Some(PathBuf::from("/etc/lg/skills")),
                Some(PathBuf::from("/etc/lg/scripts")),
                Some(PathBuf::from("/srv/projects")),
            ]
        );
    }

    /// Issue 591: the catalog started at the working folder of `lg serve`.
    #[test]
    fn the_san_mateo_catalog_expands_as_a_folder_does() {
        let expanded = |catalog: &str| {
            let text = format!("owner = \"qa\"\n[san_mateo]\ncatalog = \"{catalog}\"\n");
            let mut config = Config::parse(&text).unwrap();
            config
                .expand_folders(Some(Path::new("/etc/lg")), Some(Path::new("/home/qa")))
                .map(|()| config.san_mateo.unwrap().catalog.unwrap())
        };
        for (named, full) in [
            ("providers.toml", "/etc/lg/providers.toml"),
            ("~/lg/providers.yaml", "/home/qa/lg/providers.yaml"),
            ("/srv/providers.yaml", "/srv/providers.yaml"),
        ] {
            assert_eq!(expanded(named).unwrap(), Path::new(full), "{named}");
        }
        assert_eq!(
            expanded("~bob/providers.yaml").unwrap_err().to_string(),
            "[san_mateo] catalog names the home folder of another user: only `~` and `~/` expand"
        );
    }

    #[test]
    fn a_config_with_no_folder_expands_nothing() {
        for text in [
            String::from("owner = \"qa\""),
            format!(
                "owner = \"qa\"\n{REMOTE}[sandbox]\nbackend = \"process\"\n\
                 [scripts]\n[skills]\n[projects]\n"
            ),
        ] {
            let mut config = Config::parse(&text).unwrap();
            let before = config.clone();
            config
                .expand_folders(Some(Path::new("/etc/lg")), None)
                .unwrap();
            assert_eq!(config, before);
        }
    }

    #[test]
    fn with_no_config_folder_a_relative_folder_stays_relative() {
        let mut config = config("skills", "scripts", "projects");
        config.expand_folders(None, None).unwrap();
        assert_eq!(
            dirs(&config),
            [
                Some(PathBuf::from("skills")),
                Some(PathBuf::from("scripts")),
                Some(PathBuf::from("projects")),
            ]
        );
    }

    #[test]
    fn a_folder_that_does_not_place_names_its_key() {
        let fails = |skills: &str, scripts: &str, projects: &str| {
            config(skills, scripts, projects)
                .expand_folders(Some(Path::new("/etc/lg")), None)
                .unwrap_err()
        };
        let error = fails("~/s", "/x", "/y");
        assert!(matches!(
            error,
            ConfigError::Folder {
                key: "[skills] dir",
                reason: FolderError::NoHome
            }
        ));
        assert_eq!(
            error.to_string(),
            "[skills] dir starts with `~`, but HOME is not set"
        );
        assert!(matches!(
            fails("/x", "~bob/s", "/y"),
            ConfigError::Folder {
                key: "[scripts] dir",
                reason: FolderError::OtherHome
            }
        ));
        assert!(matches!(
            fails("/x", "/y", ""),
            ConfigError::Folder {
                key: "[projects] dir",
                reason: FolderError::Empty
            }
        ));
    }
}
