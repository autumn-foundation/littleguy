//! The `owner` key. The caller gives the default owner. A config that
//! names no owner uses it. `lg` gives `$USER`. `lg run` gives `lg` when
//! there is no `$USER` (issue 123).

use crate::ids::OwnerName;

use super::ConfigError;

/// The owner of a config: the `named` one, else `default`.
///
/// This function reads `default` only when the config names no owner. So
/// a bad `$USER` cannot fail a config that names its owner. A `durable`
/// config must name its owner: the owner names its tenant files, its
/// replica and its slot, so the owner must not change with `$USER`.
///
/// # Errors
///
/// - The owner that applies is not a valid name.
/// - The config names no owner, and there is no `default`.
/// - The config names no owner, and it is `durable`.
pub(super) fn owner(
    named: Option<String>,
    default: Option<&str>,
    durable: bool,
) -> Result<OwnerName, ConfigError> {
    match (named, default) {
        (Some(named), _) => Ok(OwnerName::new(named)?),
        (None, _) if durable => Err(ConfigError::Durability(String::from(
            "a config with [durability] must name its `owner`, \
             so that the tenant does not change with USER",
        ))),
        (None, Some(user)) => OwnerName::new(user).map_err(|reason| ConfigError::BadUser {
            user: user.to_owned(),
            reason,
        }),
        (None, None) => Err(ConfigError::NoOwner),
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use crate::Config;

    use super::*;
    use crate::ids::is_reserved_device;

    #[test]
    fn a_config_without_owner_takes_the_default_owner() {
        let config = Config::parse_with_owner("system = \"hi\"", Some("snag")).unwrap();
        assert_eq!(config.owner.as_str(), "snag");
        assert_eq!(config.system, "hi");
    }

    #[test]
    fn a_named_owner_wins_over_the_default_owner() {
        let config = Config::parse_with_owner("owner = \"mark\"", Some("snag")).unwrap();
        assert_eq!(config.owner.as_str(), "mark");
        // The config names an owner. So the bad default has no effect.
        let config = Config::parse_with_owner("owner = \"mark\"", Some("")).unwrap();
        assert_eq!(config.owner.as_str(), "mark");
    }

    #[test]
    fn no_owner_and_no_default_is_an_error_that_gives_the_fix() {
        let error = Config::parse("system = \"hi\"").unwrap_err();
        assert!(matches!(error, ConfigError::NoOwner), "{error:?}");
        let text = error.to_string();
        assert!(text.contains("there is no owner"), "{text}");
        assert!(text.contains("`owner = \"<name>\"`"), "{text}");
        assert!(text.contains("start lg with USER set"), "{text}");
    }

    #[test]
    fn a_bad_default_owner_is_an_error_that_names_user() {
        let error = Config::parse_with_owner("", Some("a b")).unwrap_err();
        assert!(matches!(error, ConfigError::BadUser { .. }), "{error:?}");
        let text = error.to_string();
        assert!(text.contains("USER `a b`"), "{text}");
        assert!(text.contains("`owner = \"<name>\"`"), "{text}");
    }

    /// The owner names the tenant files, the replica and the slot of a
    /// durable config. So the owner must not change with USER.
    #[test]
    fn a_durable_config_must_name_its_owner() {
        let text = "[durability.replica]\npath = \"/r\"";
        let error = Config::parse_with_owner(text, Some("mark")).unwrap_err();
        assert!(matches!(error, ConfigError::Durability(_)), "{error:?}");
        assert!(
            error.to_string().contains("must name its `owner`"),
            "{error}"
        );
        let named = format!("owner = \"mark\"\n{text}");
        let config = Config::parse_with_owner(&named, Some("snag")).unwrap();
        assert_eq!(config.owner.as_str(), "mark");
    }

    #[test]
    fn a_file_without_owner_loads_with_the_default_owner() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("lg.toml");
        std::fs::write(&file, "window = 3\n").unwrap();
        let config = Config::load_with_owner(&file, Some("snag")).unwrap();
        assert_eq!(config.owner.as_str(), "snag");
        assert_eq!(config.window, 3);
        assert!(matches!(Config::load(&file), Err(ConfigError::NoOwner)));
    }

    proptest! {
        /// The named owner always wins. With no named owner, the default
        /// applies. The other keys are the same in the two cases.
        #[test]
        fn the_owner_is_the_named_one_else_the_default(
            named in "[a-z][a-z0-9_-]{0,15}",
            default in "[!-~]{1,128}",
        ) {
            // No owner takes a name that Windows reserves, such as `prn`.
            prop_assume!(!is_reserved_device(&named) && !is_reserved_device(&default));
            let text = format!("owner = \"{named}\"");
            let with = Config::parse_with_owner(&text, Some(&default)).unwrap();
            let named = OwnerName::new(named).unwrap();
            prop_assert_eq!(with, Config::for_owner(named));
            let without = Config::parse_with_owner("", Some(&default)).unwrap();
            let default = OwnerName::new(default).unwrap();
            prop_assert_eq!(without, Config::for_owner(default));
        }
    }
}
