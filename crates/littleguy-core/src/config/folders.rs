//! Places the folders that the config names (ADR
//! `folders-the-config-names`).

use std::path::{Path, PathBuf};

use super::{Config, ConfigError};

impl Config {
    /// Places `[skills] dir`, `[scripts] dir` and `[projects] dir` with
    /// [`crate::folder_path::place`]. `base` is the folder of the config
    /// file. `home` is `$HOME`. Call it once, when the config loads.
    ///
    /// # Errors
    ///
    /// Returns an error that names the key when a folder does not place.
    pub fn place_folders(
        &mut self,
        base: Option<&Path>,
        home: Option<&Path>,
    ) -> Result<(), ConfigError> {
        let place = |key: &'static str, dir: &mut Option<PathBuf>| -> Result<(), ConfigError> {
            if let Some(named) = dir.as_deref() {
                let placed = crate::folder_path::place(named, base, home)
                    .map_err(|reason| ConfigError::Folder { key, reason })?;
                *dir = Some(placed);
            }
            Ok(())
        };
        place("[skills] dir", &mut self.skills.dir)?;
        if let Some(scripts) = &mut self.scripts {
            place("[scripts] dir", &mut scripts.dir)?;
        }
        if let Some(projects) = &mut self.projects {
            place("[projects] dir", &mut projects.dir)?;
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
        let mut config = config("~/notes/skills", "~/notes/scripts", "~");
        config
            .place_folders(Some(Path::new("/etc/lg")), Some(Path::new("/home/qa")))
            .unwrap();
        assert_eq!(
            dirs(&config),
            [
                Some(PathBuf::from("/home/qa/notes/skills")),
                Some(PathBuf::from("/home/qa/notes/scripts")),
                Some(PathBuf::from("/home/qa")),
            ]
        );
    }

    #[test]
    fn relative_folders_start_at_the_config_folder() {
        let mut config = config("skills", "./scripts", "/srv/projects");
        config
            .place_folders(Some(Path::new("/etc/lg")), None)
            .unwrap();
        assert_eq!(
            dirs(&config),
            [
                Some(PathBuf::from("/etc/lg/skills")),
                Some(PathBuf::from("/etc/lg/./scripts")),
                Some(PathBuf::from("/srv/projects")),
            ]
        );
    }

    #[test]
    fn a_config_with_no_folder_places_nothing() {
        let mut config = Config::parse("owner = \"qa\"").unwrap();
        let before = config.clone();
        config
            .place_folders(Some(Path::new("/etc/lg")), None)
            .unwrap();
        assert_eq!(config, before);
    }

    #[test]
    fn a_folder_that_does_not_place_names_its_key() {
        let fails = |skills: &str, scripts: &str, projects: &str| {
            config(skills, scripts, projects)
                .place_folders(Some(Path::new("/etc/lg")), None)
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
