//! The `[permissions]` section: what the owner grants to the runs that no
//! person watches (ADR `one-permission-model`).
//!
//! It replaces `[tools] tick_writes` and `[tools.tick_calls]`. Both still
//! load, with a note that the daemon logs at start, so an old config
//! starts.

use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::Deserialize;

use super::{ConfigError, RawTools, TickWrites};
use crate::permissions::{PermissionsConfig, Unattended};

/// The `[permissions]` section as the file holds it.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct RawPermissions {
    /// What a heartbeat, a brief, a wake or another run that no person
    /// watches may do beyond read and keep notes: "workspace" changes the
    /// files of its workspace, "code" runs code even outside a project. A
    /// project with `unattended = true` lets those runs code in it, code
    /// included.
    unattended: Option<Vec<Unattended>>,
    /// More tools that an unattended run may call, as the model names
    /// them, such as `board__board_post`. A call that always asks, such as
    /// a mail, still waits for the owner.
    tools: Option<Vec<String>>,
    /// Optional daily caps on the unattended calls of a tool, such as
    /// `board__board_post = 10`. There is no cap unless the owner sets one.
    caps: Option<BTreeMap<String, u32>>,
}

/// The note for an old key that still loads.
fn retired(old: &str, new: &str) -> String {
    format!("{old} is retired: write {new} (ADR one-permission-model)")
}

/// Checks `[permissions]`, with the old keys of `[tools]` folded in. Each
/// old key adds a note to `notes`.
///
/// # Errors
///
/// Returns an error for a name that cannot be a tool name, a cap out of
/// range, a cap on a tool that no grant names, and `workspace` with the
/// file tools off.
pub(super) fn permissions(
    raw: Option<RawPermissions>,
    tools: &RawTools,
    files: bool,
    notes: &mut Vec<String>,
) -> Result<PermissionsConfig, ConfigError> {
    let raw = raw.unwrap_or_default();
    let unattended: BTreeSet<Unattended> = raw.unattended.unwrap_or_default().into_iter().collect();
    let mut workspace = unattended.contains(&Unattended::Workspace);
    if let Some(writes) = tools.tick_writes {
        notes.push(retired(
            "[tools] tick_writes",
            "[permissions] unattended = [\"workspace\"]",
        ));
        workspace |= writes == TickWrites::Workspace;
    }
    let mut names: BTreeSet<String> = raw.tools.unwrap_or_default().into_iter().collect();
    let mut caps = raw.caps.unwrap_or_default();
    if let Some(old) = &tools.tick_calls {
        notes.push(retired(
            "[tools.tick_calls]",
            "[permissions] tools, and [permissions.caps] for a cap you want",
        ));
        for (name, cap) in old {
            names.insert(name.clone());
            caps.entry(name.clone()).or_insert(*cap);
        }
    }
    // With no file tools, nothing on a run can change the workspace. The
    // grant would then promise what it cannot keep.
    if workspace && !files {
        return Err(ConfigError::TickWritesNoFiles);
    }
    if let Some(bad) = names
        .iter()
        .find(|name| !crate::catalog::is_tool_name(name))
    {
        return Err(ConfigError::TickCallName(bad.clone()));
    }
    for (name, cap) in &caps {
        if !(1..=crate::tick_calls::MAX_TICK_CALLS).contains(cap) {
            return Err(ConfigError::TickCallCap(name.clone()));
        }
        // A cap limits a grant. On a tool that no grant names, it would
        // promise a call that never runs. `open_pr` takes its grant from a
        // project.
        if !names.contains(name) && name != crate::permissions::PR_TOOL {
            return Err(ConfigError::CapUnnamed(name.clone()));
        }
    }
    Ok(PermissionsConfig {
        workspace,
        code: unattended.contains(&Unattended::Code),
        tools: names,
        caps,
    })
}

#[cfg(test)]
mod tests {
    use crate::Config;

    fn parse(text: &str) -> Config {
        Config::parse(&format!("owner = \"mark\"\n{text}")).unwrap()
    }

    #[test]
    fn the_section_grants_the_unattended_runs() {
        let config = parse(
            "[permissions]\nunattended = [\"workspace\", \"code\"]\n\
             tools = [\"board__board_post\"]\n",
        );
        assert!(config.permissions.workspace);
        assert!(config.permissions.code);
        assert!(config.permissions.tools.contains("board__board_post"));
        assert!(config.permissions.caps.is_empty(), "no cap by default");
        assert_eq!(config.retired, Vec::<String>::new());
    }

    #[test]
    fn no_section_grants_nothing() {
        let config = parse("");
        assert_eq!(
            config.permissions,
            crate::permissions::PermissionsConfig::default()
        );
        assert!(!config.permissions.acts(false));
    }

    #[test]
    fn an_old_config_starts_with_a_note() {
        let config = parse(
            "[tools]\ntick_writes = \"workspace\"\n\
             [tools.tick_calls]\nfleet__fleet_chat = 6\n",
        );
        assert!(config.permissions.workspace);
        assert!(config.permissions.tools.contains("fleet__fleet_chat"));
        assert_eq!(config.permissions.caps.get("fleet__fleet_chat"), Some(&6));
        assert_eq!(config.retired.len(), 2, "{:?}", config.retired);
        assert!(config.retired[0].contains("[permissions] unattended"));
        // A tick that only reads stays as it was.
        let read = parse("[tools]\ntick_writes = \"none\"\n");
        assert!(!read.permissions.workspace);
        assert_eq!(read.retired.len(), 1);
    }

    #[test]
    fn a_cap_needs_a_grant() {
        let bad = Config::parse(
            "owner = \"mark\"\n[permissions]\ntools = []\n[permissions.caps]\nsend = 2\n",
        );
        assert!(bad.unwrap_err().to_string().contains("send"));
        let pr = parse("[permissions.caps]\nopen_pr = 2\n");
        assert_eq!(pr.permissions.caps.get("open_pr"), Some(&2));
    }

    #[test]
    fn bad_names_and_caps_fail() {
        for text in [
            "[permissions]\ntools = [\"a b\"]\n",
            "[permissions]\ntools = [\"x\"]\n[permissions.caps]\nx = 0\n",
            "[permissions]\nunattended = [\"everything\"]\n",
            "[tools]\nfiles = false\n[permissions]\nunattended = [\"workspace\"]\n",
        ] {
            assert!(
                Config::parse(&format!("owner = \"mark\"\n{text}")).is_err(),
                "{text}"
            );
        }
    }

    #[test]
    fn a_new_key_wins_over_an_old_one() {
        let config = parse(
            "[tools.tick_calls]\nx = 6\n[permissions]\ntools = [\"x\"]\n\
             [permissions.caps]\nx = 2\n",
        );
        assert_eq!(config.permissions.caps.get("x"), Some(&2));
    }
}
