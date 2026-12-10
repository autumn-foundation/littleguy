//! Which sections of a new config a running daemon takes (ADR 0018).
//!
//! A daemon reads `lg.toml` again when the file changes, or at
//! `lg reload`. Most sections only shape the assistant, its tools and its
//! routes, so the daemon applies them at once. A few sections start a
//! server, a socket or a background process at start. Those keep their
//! old value until the next start, and the reload names them.
//!
//! The kernel is pure: [`merge`] compares two configs and returns the one
//! to run, with the names of the sections that changed.

use crate::Config;

/// The result of a merge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Merge {
    /// The config to run: the new one, with each restart section kept from
    /// the old one.
    pub config: Config,
    /// The sections that changed and apply now, in file order.
    pub applied: Vec<&'static str>,
    /// The sections that changed and wait for a restart, in file order.
    pub restart: Vec<&'static str>,
    /// The sections that changed and shape the agent profile, in file
    /// order. autumn-harvest reads the profile once per run (autumn-harvest
    /// #2658), so they apply from the next message, which starts a new run
    /// (ADR 0035).
    pub profile: Vec<&'static str>,
}

impl Merge {
    /// Whether the merge changes nothing that runs.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.applied.is_empty() && self.profile.is_empty()
    }
}

/// Merges `next` into `current`.
///
/// Each live section takes its new value. Each restart section keeps its current value, and its name goes into
/// [`Merge::restart`] when it changed. Each profile section takes its new
/// value, and its name goes into [`Merge::profile`] when it changed.
///
/// The restart sections start something at start. The owner names the
/// agent and its rows. `model` builds the model clients. `san_mateo`, `ui` and `hooks` bind a server.
/// `chat_relay` builds the relay client and its hooks.
/// `google` needs the San Mateo connections. `sandbox` and `scripts` start a backend,
/// `mcp` starts the servers, `durability` opens the tenant database, and
/// `telemetry` starts the exporters.
#[must_use]
pub fn merge(current: &Config, mut next: Config) -> Merge {
    let mut applied = Vec::new();
    let mut restart = Vec::new();
    let mut profile = Vec::new();
    macro_rules! profile {
        ($($field:ident),*) => {
            $(if current.$field != next.$field {
                profile.push(stringify!($field));
            })*
        };
    }
    macro_rules! live {
        ($($field:ident),*) => {
            $(if current.$field != next.$field {
                applied.push(stringify!($field));
            })*
        };
    }
    macro_rules! keep {
        ($($field:ident),*) => {
            $(if current.$field != next.$field {
                restart.push(stringify!($field));
                next.$field = current.$field.clone();
            })*
        };
    }
    keep!(owner, model);
    profile!(
        system,
        user,
        window,
        max_steps,
        max_request_bytes,
        clock,
        compaction
    );
    live!(discord, slack, camel);
    keep!(san_mateo, google);
    live!(memory, brief, heartbeat, skills, projects);
    profile!(tools, research);
    keep!(sandbox, scripts);
    live!(approvals, flow);
    // `patches` and `api` name San Mateo integrations and shape the tools,
    // so they belong with `tools` and the profile.
    profile!(patches, api);
    keep!(mcp);
    live!(refine, council, runs);
    keep!(ui, hooks, chat_relay, durability, telemetry);
    Merge {
        config: next,
        applied,
        restart,
        profile,
    }
}

/// Fails to build when a field is added to [`Config`] and left out of the
/// lists in [`merge`].
///
/// A field in none of `keep!`, `live!` and `profile!` takes its new value
/// with no record: `applied`, `restart` and `profile` stay empty, so the
/// reload reports that nothing changed while the running daemon has already
/// taken the value. The destructure below names every field and uses no
/// `..`, so a new field stops the build here. Add it to a list in [`merge`],
/// then add it below.
const _: () = {
    #[allow(dead_code, reason = "the destructure is the check")]
    fn every_field_is_classified(config: &Config) {
        let Config {
            owner: _,
            system: _,
            user: _,
            window: _,
            max_steps: _,
            max_request_bytes: _,
            clock: _,
            compaction: _,
            research: _,
            discord: _,
            slack: _,
            chat_relay: _,
            camel: _,
            san_mateo: _,
            google: _,
            api: _,
            patches: _,
            projects: _,
            memory: _,
            brief: _,
            heartbeat: _,
            skills: _,
            tools: _,
            sandbox: _,
            scripts: _,
            approvals: _,
            flow: _,
            mcp: _,
            model: _,
            refine: _,
            council: _,
            runs: _,
            ui: _,
            hooks: _,
            durability: _,
            telemetry: _,
        } = config;
    }
};

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Config {
        Config::parse(&format!("owner = \"mark\"\n{text}")).unwrap()
    }

    #[test]
    fn a_research_and_api_change_applies_at_once() {
        // Both were in no list: the reload reported nothing and the running
        // daemon took the value anyway.
        let merge = merge(&parse(""), parse("[research]\nconcurrency = 4"));
        assert_eq!(merge.profile, ["research"]);
        assert!(!merge.is_empty(), "the owner is told that it changed");
        assert_eq!(merge.applied, [] as [&str; 0]);
        assert_eq!(merge.restart, [] as [&str; 0]);
    }

    #[test]
    fn the_same_config_changes_nothing() {
        let config = parse("system = \"hi\"");
        let merge = merge(&config, config.clone());
        assert!(merge.is_empty());
        assert_eq!(merge.restart, [] as [&str; 0]);
        assert_eq!(merge.config, config);
    }

    #[test]
    fn a_project_change_applies_at_once() {
        let head = "[san_mateo]\nremote = { url = \"https://zerg.example.com/sm\", bearer_env = \"T\" }\n\
                    [[san_mateo.integration]]\nkey = \"github\"\nprovider = \"github\"\n\
                    [tools]\nfiles = true\ntick_writes = \"workspace\"\n\
                    [[projects.project]]\nname = \"app\"\nintegration = \"github\"\nrepo = \"a/b\"\n";
        let merge = merge(
            &parse(&format!("{head}ticks = true")),
            parse(&format!("{head}ticks = false")),
        );
        assert_eq!(merge.applied, ["projects"]);
    }

    #[test]
    fn the_retention_of_runs_applies_at_once() {
        let merge = merge(&parse(""), parse("[runs]\nkeep_days = 7"));
        assert_eq!(merge.applied, ["runs"]);
        assert_eq!(merge.config.runs.keep_days, 7);
    }

    #[test]
    fn live_sections_apply_and_restart_sections_wait() {
        let current = parse("system = \"old\"\n[hooks]");
        let next = parse(
            "system = \"new\"\nwindow = 12\n[[camel.route]]\nid = \"inbox\"\nfrom = \"timer:t?period=1000\"\n[ui]\nbind = \"127.0.0.1:9999\"",
        );
        let merge = merge(&current, next);
        assert_eq!(merge.applied, ["camel"]);
        assert_eq!(merge.profile, ["system", "window"]);
        assert_eq!(merge.restart, ["ui", "hooks"]);
        assert_eq!(merge.config.system, "new");
        assert_eq!(merge.config.window, 12);
        assert_eq!(merge.config.camel.len(), 1);
        // The restart sections keep the running values.
        assert_eq!(merge.config.ui, current.ui);
        assert_eq!(merge.config.hooks, current.hooks);
    }

    #[test]
    fn a_chat_relay_change_waits_for_a_restart() {
        let hooks = "[hooks]\nowner_token_env = \"OWNER\"\n";
        let current = parse(hooks);
        let next = parse(&format!(
            "{hooks}[chat_relay]\nurl = \"https://zerg.example/chat/v1\"\nbearer_env = \"ZERG_MCP_TOKEN\"\n"
        ));
        let merge = merge(&current, next);
        assert_eq!(merge.restart, ["chat_relay"]);
        assert_eq!(merge.config.chat_relay, None);
    }

    #[test]
    fn compaction_and_the_request_cap_apply_from_the_next_message() {
        let merge = merge(
            &parse(""),
            parse("max_request_bytes = 600000\n[compaction]\nat_percent = 70"),
        );
        assert_eq!(merge.profile, ["max_request_bytes", "compaction"]);
        assert_eq!(merge.applied, [] as [&str; 0]);
        assert_eq!(merge.restart, [] as [&str; 0]);
        assert_eq!(merge.config.max_request_bytes, Some(600_000));
        assert_eq!(merge.config.compaction.map(|c| c.at_percent), Some(70));
    }

    #[test]
    fn the_clock_switch_applies_from_the_next_message() {
        let merge = merge(&parse(""), parse("clock = false"));
        assert_eq!(merge.profile, ["clock"]);
        assert!(!merge.is_empty());
        assert_eq!(merge.config.clock, Some(false));
    }

    #[test]
    fn a_new_owner_waits_for_a_restart() {
        let current = parse("");
        let next = Config::parse("owner = \"other\"").unwrap();
        let merge = merge(&current, next);
        assert!(merge.is_empty());
        assert_eq!(merge.restart, ["owner"]);
        assert_eq!(merge.config.owner, current.owner);
    }
}
