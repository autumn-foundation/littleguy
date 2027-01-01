//! The cargo features of `lg`, and the check that a config fits the build.
//!
//! Each integration is a cargo feature, so a build without it carries none
//! of its crates. The config still parses every section in any build. A
//! section that needs a feature of this build fails `lg serve` at start,
//! and the error names the feature. A quiet start would hide a missing
//! integration until the owner asks for it.
//!
//! A key that is on by default, such as `tools.web_fetch`, cannot tell an
//! owner's choice from the default. So it only logs.

use anyhow::{Result, bail};
use littleguy_core::{Config, RefineConfig};

/// One cargo feature of `lg`, with whether this build has it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Feature {
    /// The feature name in `Cargo.toml`.
    pub name: &'static str,
    /// Whether this build has the feature.
    pub on: bool,
}

/// Every feature of `lg` that turns an integration on, in the order of
/// `Cargo.toml`.
///
/// It is a slice, so no count stands here. Two branches that each add a
/// feature would write the same count, and the merge would not build.
pub const ALL: &[Feature] = &[
    Feature {
        name: "discord",
        on: cfg!(feature = "discord"),
    },
    Feature {
        name: "slack",
        on: cfg!(feature = "slack"),
    },
    Feature {
        name: "chat-relay",
        on: cfg!(feature = "chat-relay"),
    },
    Feature {
        name: "claude",
        on: cfg!(feature = "claude"),
    },
    Feature {
        name: "chatgpt-plan",
        on: cfg!(feature = "chatgpt-plan"),
    },
    Feature {
        name: "openai",
        on: cfg!(feature = "openai"),
    },
    Feature {
        name: "batch",
        on: cfg!(feature = "batch"),
    },
    Feature {
        name: "tick-model",
        on: cfg!(feature = "tick-model"),
    },
    Feature {
        name: "web",
        on: cfg!(feature = "web"),
    },
    Feature {
        name: "mcp",
        on: cfg!(feature = "mcp"),
    },
    Feature {
        name: "sandbox",
        on: cfg!(feature = "sandbox"),
    },
    Feature {
        name: "scripts",
        on: cfg!(feature = "scripts"),
    },
    Feature {
        name: "jobs",
        on: cfg!(feature = "jobs"),
    },
    Feature {
        name: "auto-approve",
        on: cfg!(feature = "auto-approve"),
    },
    Feature {
        name: "host-code",
        on: cfg!(feature = "host-code"),
    },
    Feature {
        name: "history",
        on: cfg!(feature = "history"),
    },
    Feature {
        name: "history-find",
        on: cfg!(feature = "history-find"),
    },
    Feature {
        name: "rhythm",
        on: cfg!(feature = "rhythm"),
    },
    Feature {
        name: "brief-wait",
        on: cfg!(feature = "brief-wait"),
    },
    Feature {
        name: "session-cases",
        on: cfg!(feature = "session-cases"),
    },
    Feature {
        name: "skill-improve",
        on: cfg!(feature = "skill-improve"),
    },
    Feature {
        name: "shelf",
        on: cfg!(feature = "shelf"),
    },
    Feature {
        name: "reversibility",
        on: cfg!(feature = "reversibility"),
    },
    Feature {
        name: "reflexes",
        on: cfg!(feature = "reflexes"),
    },
    Feature {
        name: "sources",
        on: cfg!(feature = "sources"),
    },
    Feature {
        name: "aletheia",
        on: cfg!(feature = "aletheia"),
    },
    Feature {
        name: "semantic-reasoning",
        on: cfg!(feature = "semantic-reasoning"),
    },
    Feature {
        name: "entity-graph",
        on: cfg!(feature = "entity-graph"),
    },
    Feature {
        name: "explore",
        on: cfg!(feature = "explore"),
    },
    Feature {
        name: "explore-copy",
        on: cfg!(feature = "explore-copy"),
    },
    Feature {
        name: "explore-history",
        on: cfg!(feature = "explore-history"),
    },
    Feature {
        name: "refine",
        on: cfg!(feature = "refine"),
    },
    Feature {
        name: "prompt-optimizer",
        on: cfg!(feature = "prompt-optimizer"),
    },
    Feature {
        name: "coach",
        on: cfg!(feature = "coach"),
    },
    Feature {
        name: "plans",
        on: cfg!(feature = "plans"),
    },
    Feature {
        name: "heartbeat",
        on: cfg!(feature = "heartbeat"),
    },
    Feature {
        name: "heartbeat-chat",
        on: cfg!(feature = "heartbeat-chat"),
    },
    Feature {
        name: "followups",
        on: cfg!(feature = "followups"),
    },
    Feature {
        name: "reflection",
        on: cfg!(feature = "reflection"),
    },
    Feature {
        name: "memory-cleanup",
        on: cfg!(feature = "memory-cleanup"),
    },
    Feature {
        name: "skills",
        on: cfg!(feature = "skills"),
    },
    Feature {
        name: "self-debug",
        on: cfg!(feature = "self-debug"),
    },
    Feature {
        name: "council",
        on: cfg!(feature = "council"),
    },
    Feature {
        name: "acp",
        on: cfg!(feature = "acp"),
    },
    Feature {
        name: "acp-load",
        on: cfg!(feature = "acp-load"),
    },
    Feature {
        name: "disk",
        on: cfg!(feature = "disk"),
    },
    Feature {
        name: "op-plan",
        on: cfg!(feature = "op-plan"),
    },
    Feature {
        name: "ahead",
        on: cfg!(feature = "ahead"),
    },
    Feature {
        name: "ahead-ics",
        on: cfg!(feature = "ahead-ics"),
    },
    Feature {
        name: "lately",
        on: cfg!(feature = "lately"),
    },
    Feature {
        name: "diary",
        on: cfg!(feature = "diary"),
    },
    Feature {
        name: "clock",
        on: cfg!(feature = "clock"),
    },
    Feature {
        name: "stale-notes",
        on: cfg!(feature = "stale-notes"),
    },
    Feature {
        name: "masking",
        on: cfg!(feature = "masking"),
    },
    Feature {
        name: "fact-overwrite",
        on: cfg!(feature = "fact-overwrite"),
    },
    Feature {
        name: "held-memory",
        on: cfg!(feature = "held-memory"),
    },
    Feature {
        name: "fact-conflicts",
        on: cfg!(feature = "fact-conflicts"),
    },
    Feature {
        name: "steady-window",
        on: cfg!(feature = "steady-window"),
    },
    Feature {
        name: "catalog",
        on: cfg!(feature = "catalog"),
    },
    Feature {
        name: "skill-catalog",
        on: cfg!(feature = "skill-catalog"),
    },
    Feature {
        name: "gate",
        on: cfg!(feature = "gate"),
    },
    Feature {
        name: "trajectory",
        on: cfg!(feature = "trajectory"),
    },
    Feature {
        name: "otel",
        on: cfg!(feature = "otel"),
    },
    Feature {
        name: "mimalloc",
        on: cfg!(feature = "mimalloc"),
    },
    Feature {
        name: "compaction",
        on: cfg!(feature = "compaction"),
    },
    Feature {
        name: "research",
        on: cfg!(feature = "research"),
    },
    Feature {
        name: "search-notes",
        on: cfg!(feature = "search-notes"),
    },
    Feature {
        name: "grep-files",
        on: cfg!(feature = "grep-files"),
    },
    Feature {
        name: "notes",
        on: cfg!(feature = "notes"),
    },
    Feature {
        name: "camel",
        on: cfg!(feature = "camel"),
    },
    Feature {
        name: "sealed-keys",
        on: cfg!(feature = "sealed-keys"),
    },
    Feature {
        name: "oauth",
        on: cfg!(feature = "oauth"),
    },
    Feature {
        name: "camel-san-mateo",
        on: cfg!(feature = "camel-san-mateo"),
    },
    Feature {
        name: "google",
        on: cfg!(feature = "google"),
    },
    Feature {
        name: "api",
        on: cfg!(feature = "api"),
    },
    Feature {
        name: "patches",
        on: cfg!(feature = "patches"),
    },
    Feature {
        name: "projects",
        on: cfg!(feature = "projects"),
    },
    Feature {
        name: "mutants",
        on: cfg!(feature = "mutants"),
    },
    Feature {
        name: "change-review",
        on: cfg!(feature = "change-review"),
    },
    Feature {
        name: "house-rules",
        on: cfg!(feature = "house-rules"),
    },
    Feature {
        name: "project-sprite",
        on: cfg!(feature = "project-sprite"),
    },
    Feature {
        name: "index-reflex",
        on: cfg!(feature = "index-reflex"),
    },
    Feature {
        name: "durability",
        on: cfg!(feature = "durability"),
    },
    Feature {
        name: "subthreads",
        on: cfg!(feature = "subthreads"),
    },
    Feature {
        name: "thread-notices",
        on: cfg!(feature = "thread-notices"),
    },
    Feature {
        name: "thread-steps",
        on: cfg!(feature = "thread-steps"),
    },
    Feature {
        name: "thread-connects",
        on: cfg!(feature = "thread-connects"),
    },
    Feature {
        name: "thread-picker",
        on: cfg!(feature = "thread-picker"),
    },
    Feature {
        name: "thread-spend",
        on: cfg!(feature = "thread-spend"),
    },
    Feature {
        name: "thread-resend",
        on: cfg!(feature = "thread-resend"),
    },
];

/// The opt-in features: what `full` adds to `default` in `Cargo.toml`. A
/// default feature can still turn one on, as `acp` does with `patches`.
const OPT_IN: [&str; 12] = [
    "camel",
    "camel-san-mateo",
    "google",
    "api",
    "patches",
    "projects",
    "mutants",
    "change-review",
    "house-rules",
    "project-sprite",
    "index-reflex",
    "durability",
];

/// Whether this build has the feature `name`.
#[must_use]
pub fn has(name: &str) -> bool {
    ALL.iter().any(|feature| feature.name == name && feature.on)
}

/// The error text for a part of `lg` that this build leaves out.
#[must_use]
pub fn missing(what: &str, feature: &str) -> String {
    format!("{what} needs the `{feature}` feature, and this lg is built without it")
}

/// The value of `--features` that builds an `lg` for `needs`: each feature
/// that this build lacks, and each opt-in one that the config uses. A build
/// drops an opt-in feature that its command does not name, so a command
/// with only the missing one would break the next section.
fn build_features(needs: &[(bool, &'static str, &'static str)]) -> String {
    let mut names: Vec<&str> = Vec::new();
    for &(used, _, feature) in needs {
        if used && (!has(feature) || OPT_IN.contains(&feature)) && !names.contains(&feature) {
            names.push(feature);
        }
    }
    names.join(",")
}

/// Checks that this build has each feature that `config` needs.
///
/// # Errors
///
/// Returns an error that names each section and its missing feature, and
/// the command that builds them in.
pub fn check(config: &Config) -> Result<()> {
    let needs = needs(config);
    let problems: Vec<String> = needs
        .iter()
        .filter(|(used, _, feature)| *used && !has(feature))
        .map(|(_, section, feature)| missing(section, feature))
        .collect();
    if !problems.is_empty() {
        bail!(
            "{}. Build it in with `cargo install --path crates/littleguy --features {features}`, \
             or from the repository with `cargo run --bin lg --features {features} -- serve`. \
             Or remove the section from the config. docs/features.md lists each feature",
            problems.join("; "),
            features = build_features(&needs)
        );
    }
    log_switched_off(config);
    Ok(())
}

/// The parts of `[skills]` that need a feature, as in [`needs`].
const fn skill_needs(config: &Config) -> [(bool, &'static str, &'static str); 3] {
    [
        (config.skills.dir.is_some(), "[skills]", "skills"),
        (
            config.skills.improve.set,
            "[skills.improve]",
            "skill-improve",
        ),
        (
            config.skills.evals.session_cases_set,
            "[skills.evals] session_cases",
            "session-cases",
        ),
    ]
}

/// Each part of `config` that needs a feature: whether `config` uses it,
/// its name in the config, and the feature.
fn needs(config: &Config) -> Vec<(bool, &'static str, &'static str)> {
    [
        (!config.camel.is_empty(), "[[camel.route]]", "camel"),
        (
            config
                .camel
                .iter()
                .flat_map(|route| &route.to)
                .any(|step| littleguy_core::san_mateo_integration(step).is_some()),
            "a `san-mateo:` camel step",
            "camel-san-mateo",
        ),
        (config.san_mateo.is_some(), "[san_mateo]", "oauth"),
        (config.chat_relay.is_some(), "[chat_relay]", "chat-relay"),
        (config.google.is_some(), "[google]", "google"),
        (config.api.is_some(), "[api]", "api"),
        (config.patches.is_some(), "[patches]", "patches"),
        (config.projects.is_some(), "[projects]", "projects"),
        (
            config
                .projects
                .as_ref()
                .is_some_and(|section| section.mutants.set),
            "[projects.mutants]",
            "mutants",
        ),
        (
            config
                .projects
                .as_ref()
                .is_some_and(|section| section.review.set),
            "[projects.review]",
            "change-review",
        ),
        (
            config
                .projects
                .as_ref()
                .is_some_and(littleguy_core::ProjectsConfig::any_sprite),
            "sprite = true in [[projects.project]]",
            "project-sprite",
        ),
        (config.editor.is_some(), "[editor]", "acp"),
        (!config.mcp.is_empty(), "[[mcp.server]]", "mcp"),
        (config.sandbox.is_some(), "[sandbox]", "sandbox"),
        (config.scripts.is_some(), "[scripts]", "scripts"),
        (config.jobs.is_some(), "[jobs]", "jobs"),
        (config.disk.is_some(), "[disk]", "disk"),
        (
            config
                .sandbox
                .as_ref()
                .is_some_and(littleguy_core::SandboxConfig::reviews),
            "approve = \"auto\", or \"local\" with the network",
            "auto-approve",
        ),
        (config.model.batches(), "[model] batch", "batch"),
        // A side model of a missing feature would apply nothing (issue 171).
        (
            config.model.council_name.is_some(),
            "[model] council_name",
            "council",
        ),
        (
            config.model.reviewer_name.is_some(),
            "[model] reviewer_name",
            "auto-approve",
        ),
        (
            config.model.tick_name.is_some(),
            "[model] tick_name",
            "tick-model",
        ),
        (
            config.model.tick_reasoning.is_some(),
            "[model] tick_reasoning",
            "tick-model",
        ),
        (config.refine.is_some(), "[refine]", "refine"),
        (config.council.is_some(), "[council]", "council"),
        (
            config.compaction.is_some_and(|section| section.enabled),
            "[compaction]",
            "compaction",
        ),
        (
            config.plan.is_some_and(|plan| plan.enabled),
            "[plan]",
            "op-plan",
        ),
        (config.research.is_some(), "[research]", "research"),
        (
            config.reversibility.is_some(),
            "[reversibility]",
            "reversibility",
        ),
    ]
    .into_iter()
    .chain(skill_needs(config))
    .chain(heartbeat_needs(config))
    .chain(context_needs(config))
    .collect()
}

/// The parts of `[heartbeat]` that need a feature, as [`needs`] lists them.
fn heartbeat_needs(config: &Config) -> [(bool, &'static str, &'static str); 2] {
    let beat = config.heartbeat.as_ref();
    [
        (beat.is_some(), "[heartbeat]", "heartbeat"),
        (
            beat.is_some_and(|beat| beat.deliver.chat().is_some()),
            "[heartbeat] deliver",
            "heartbeat-chat",
        ),
    ]
}

/// The parts of `config` that shape context, memory or code execution and need a
/// feature, as [`needs`] lists them.
fn context_needs(config: &Config) -> Vec<(bool, &'static str, &'static str)> {
    vec![
        (
            config.sandbox.as_ref().is_some_and(|sandbox| {
                matches!(
                    sandbox.backend,
                    littleguy_core::SandboxBackend::Host { .. }
                        | littleguy_core::SandboxBackend::Seatbelt { .. }
                )
            }),
            "backend = \"host\" or backend = \"seatbelt\"",
            "host-code",
        ),
        (config.clock == Some(true), "clock = true", "clock"),
        (
            config.mask_tool_results_over.is_some_and(|over| over > 0),
            "mask_tool_results_over",
            "masking",
        ),
        (
            config.steady_window == Some(true),
            "steady_window = true",
            "steady-window",
        ),
        (
            config.tools.catalog == Some(true),
            "[tools] catalog = true",
            "catalog",
        ),
        (
            !config.tools.catalog_keep.is_empty(),
            "[tools] catalog_keep",
            "catalog",
        ),
        (
            config.skills.catalog == Some(true),
            "[skills] catalog = true",
            "skill-catalog",
        ),
        (
            !config.skills.catalog_keep.is_empty(),
            "[skills] catalog_keep",
            "skill-catalog",
        ),
        (config.gate.is_some(), "[gate]", "gate"),
        (!config.reflex.is_empty(), "[[reflex]]", "reflexes"),
        (config.durability.is_some(), "[durability]", "durability"),
        (config.telemetry.is_some(), "[telemetry]", "otel"),
        (
            config.memory.backend == Some(littleguy_core::MemoryBackend::Aletheia),
            "memory.backend = \"aletheia\"",
            "aletheia",
        ),
        (
            config.memory.embeddings.is_some(),
            "[memory.embeddings]",
            "aletheia",
        ),
        (
            config.memory.embeddings.is_some(),
            "[memory.embeddings]",
            "openai",
        ),
    ]
    .into_iter()
    .chain(memory_needs(config))
    .collect()
}

/// The memory keys that need a feature of their own.
fn memory_needs(config: &Config) -> [(bool, &'static str, &'static str); 3] {
    let optimize = config
        .refine
        .as_ref()
        .is_some_and(RefineConfig::sets_optimize);
    [
        (optimize, "[refine.optimize]", "prompt-optimizer"),
        (
            config.memory.outside.is_some(),
            "[memory] outside",
            "held-memory",
        ),
        (
            config.memory.conflict_floor.is_some() || config.memory.conflict_checks.is_some(),
            "[memory] conflict_floor and conflict_checks",
            "fact-conflicts",
        ),
    ]
}

/// Logs each switch that this build turns off.
fn log_switched_off(config: &Config) {
    if !has("reflection") && config.memory.enabled && config.memory.reflect {
        tracing::info!(
            "the reflection after consolidation is off: this lg is built without the `reflection` feature"
        );
    }
    if !has("memory-cleanup") && config.memory.enabled && config.memory.cleanup {
        tracing::info!(
            "the clean-up of a full memory block is off: this lg is built without the `memory-cleanup` feature"
        );
    }
    if has("skills") && !has("session-cases") && config.skills.evals.session_cases > 0 {
        tracing::info!(
            "the test cases from past messages are off: this lg is built without the `session-cases` feature"
        );
    }
    if !has("self-debug") && config.tools.runs {
        tracing::info!(
            "the self-debug tools are off: this lg is built without the `self-debug` feature"
        );
    }
    if !has("plans") && config.tools.plans {
        tracing::info!("goals and ideas are off: this lg is built without the `plans` feature");
    }
    if !has("web") && (config.tools.web_fetch || config.tools.web_search) {
        tracing::info!("the web tools are off: this lg is built without the `web` feature");
    }
}

#[cfg(test)]
mod tests {
    use littleguy_core::OwnerName;

    use super::*;

    fn parse(text: &str) -> Config {
        Config::parse(text).unwrap()
    }

    #[test]
    fn the_list_matches_the_build() {
        assert_eq!(has("discord"), cfg!(feature = "discord"));
        assert_eq!(has("google"), cfg!(feature = "google"));
        assert!(!has("nothing"));
        let names: Vec<&str> = ALL.iter().map(|feature| feature.name).collect();
        let mut sorted = names.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), names.len(), "each feature is listed once");
    }

    #[test]
    fn the_list_names_each_feature_of_the_manifest() {
        let manifest = include_str!("../Cargo.toml");
        let section = manifest
            .split("[features]")
            .nth(1)
            .and_then(|rest| rest.split("\n[").next())
            .unwrap();
        let mut declared: Vec<&str> = section
            .lines()
            .filter_map(|line| line.split_once(" = "))
            .map(|(name, _)| name.trim())
            .filter(|name| !name.starts_with('#') && !["default", "full"].contains(name))
            .collect();
        declared.sort_unstable();
        let mut listed: Vec<&str> = ALL.iter().map(|feature| feature.name).collect();
        listed.sort_unstable();
        assert_eq!(declared, listed);
    }

    #[test]
    fn the_opt_in_list_is_what_full_adds_to_the_default() {
        let manifest = include_str!("../Cargo.toml");
        let full = manifest
            .lines()
            .find_map(|line| line.strip_prefix("full = ["))
            .unwrap();
        let mut added: Vec<&str> = full
            .split('"')
            .skip(1)
            .step_by(2)
            .filter(|name| *name != "default")
            .collect();
        added.sort_unstable();
        let mut listed = OPT_IN.to_vec();
        listed.sort_unstable();
        assert_eq!(added, listed);
    }

    /// Two opt-in sections: whichever one the build lacks, the command
    /// names both, so the next build does not drop the other.
    #[test]
    fn the_command_keeps_each_opt_in_feature_of_the_config() {
        let config = parse(
            "owner = \"mark\"\n[[camel.route]]\nid = \"inbox\"\nfrom = \"file:/tmp/in\"\n\
             [durability]\n[durability.replica]\npath = \"/tmp/replica\"",
        );
        assert_eq!(build_features(&needs(&config)), "camel,durability");
        if has("camel") && has("durability") {
            check(&config).unwrap();
        } else {
            let error = check(&config).unwrap_err().to_string();
            for part in [
                "cargo install --path crates/littleguy --features camel,durability`",
                "cargo run --bin lg --features camel,durability -- serve`",
                "docs/features.md",
            ] {
                assert!(error.contains(part), "{error}");
            }
        }
    }

    #[test]
    fn a_config_without_sections_fits_every_build() {
        let config = Config::for_owner(OwnerName::new("mark").unwrap());
        check(&config).unwrap();
    }

    /// Each config with a section that needs a feature: the config, the
    /// name of the section in the error and the feature.
    const SECTION_CASES: &[(&str, &str, &str)] = &[
        (
            "owner = \"mark\"\n[sandbox]\nbackend = \"process\"",
            "[sandbox]",
            "sandbox",
        ),
        (
            "owner = \"mark\"\n[sandbox]\nbackend = \"host\"\nnetwork = true",
            "backend = \"host\"",
            "host-code",
        ),
        (
            "owner = \"mark\"\n[[mcp.server]]\nid = \"m\"\ncommand = \"m\"",
            "[[mcp.server]]",
            "mcp",
        ),
        ("owner = \"mark\"\n[refine]", "[refine]", "refine"),
        (
            "owner = \"mark\"\n[model]\nbatch = \"unattended\"",
            "[model] batch",
            "batch",
        ),
        (
            "owner = \"mark\"\n[model]\ncouncil_name = \"vendor/small\"",
            "[model] council_name",
            "council",
        ),
        (
            "owner = \"mark\"\n[model]\nreviewer_name = \"vendor/judge\"",
            "[model] reviewer_name",
            "auto-approve",
        ),
        (
            "owner = \"mark\"\n[model]\ntick_name = \"vendor/cheap\"",
            "[model] tick_name",
            "tick-model",
        ),
        (
            "owner = \"mark\"\n[model]\ntick_reasoning = \"low\"",
            "[model] tick_reasoning",
            "tick-model",
        ),
        ("owner = \"mark\"\n[heartbeat]", "[heartbeat]", "heartbeat"),
        (
            "owner = \"mark\"\n[heartbeat]\ndeliver = \"discord:42\"",
            "[heartbeat] deliver",
            "heartbeat-chat",
        ),
        (
            "owner = \"mark\"\n[skills]\ndir = \"/tmp/skills\"",
            "[skills]",
            "skills",
        ),
        ("owner = \"mark\"\n[council]", "[council]", "council"),
        (
            "owner = \"mark\"\n[compaction]",
            "[compaction]",
            "compaction",
        ),
        ("owner = \"mark\"\n[plan]", "[plan]", "op-plan"),
        ("owner = \"mark\"\n[disk]", "[disk]", "disk"),
        (
            "owner = \"mark\"\n[research]\nmax_tokens_per_call = 1000",
            "[research]",
            "research",
        ),
        (
            "owner = \"mark\"\n[[camel.route]]\nid = \"inbox\"\nfrom = \"file:/tmp/in\"",
            "[[camel.route]]",
            "camel",
        ),
        (
            "owner = \"mark\"\n[[camel.route]]\nid = \"gh\"\nfrom = \"timer:gh?period=60000\"\n\
             to = [\"san-mateo:github?path=/notifications\"]",
            "san-mateo:",
            "camel-san-mateo",
        ),
        (
            "owner = \"mark\"\n[memory]\nbackend = \"aletheia\"",
            "memory.backend",
            "aletheia",
        ),
        (
            "owner = \"mark\"\n[tools]\ncatalog = true",
            "catalog = true",
            "catalog",
        ),
        (
            "owner = \"mark\"\n[tools]\ncatalog_keep = [\"run_log\"]",
            "catalog_keep",
            "catalog",
        ),
        (
            "owner = \"mark\"\n[skills]\ncatalog = true",
            "[skills] catalog = true",
            "skill-catalog",
        ),
        (
            "owner = \"mark\"\n[skills]\ncatalog_keep = [\"triage-inbox\"]",
            "[skills] catalog_keep",
            "skill-catalog",
        ),
        (
            "owner = \"mark\"\n[skills.improve]\nedits = 2",
            "[skills.improve]",
            "skill-improve",
        ),
        (
            "owner = \"mark\"\n[gate]\nbackend = \"words\"",
            "[gate]",
            "gate",
        ),
        (
            "owner = \"mark\"\n[[reflex]]\nname = \"a\"\nwhen = { move = \"fails\" }\nthen = { skill = \"b\" }",
            "[[reflex]]",
            "reflexes",
        ),
        (
            "owner = \"mark\"\n[reversibility]\nmode = \"shadow\"",
            "[reversibility]",
            "reversibility",
        ),
    ];

    #[test]
    fn each_section_needs_its_feature() {
        for &(text, section, feature) in SECTION_CASES {
            let result = check(&parse(text));
            if has(feature) {
                result.unwrap();
            } else {
                let error = result.unwrap_err().to_string();
                assert!(error.contains(section), "{error}");
                assert!(error.contains(&format!("`{feature}`")), "{error}");
                assert!(error.contains(" --features "), "{error}");
            }
        }
    }

    #[test]
    fn a_written_number_of_session_cases_needs_its_feature() {
        let parse = |text: &str| Config::parse(&format!("owner = \"mark\"\n{text}")).unwrap();
        // The default and 0 fit every build. A written number is a wish of
        // the owner.
        check(&parse("")).unwrap();
        check(&parse("[skills.evals]\nsession_cases = 0")).unwrap();
        let checked = check(&parse("[skills.evals]\nsession_cases = 10"));
        if has("session-cases") {
            checked.unwrap();
        } else {
            let error = checked.unwrap_err().to_string();
            assert!(error.contains("[skills.evals] session_cases"), "{error}");
            assert!(error.contains("`session-cases`"), "{error}");
        }
    }

    #[test]
    fn the_mutant_gate_section_needs_its_feature() {
        if !has("projects") {
            return;
        }
        let projects = "owner = \"mark\"\n[san_mateo]\nremote = { url = \"https://z.dev/sm\", \
                        bearer_env = \"T\" }\n[[san_mateo.integration]]\nkey = \"github\"\n\
                        provider = \"github\"\n[projects]\n";
        // `[projects]` alone needs no gate.
        check(&parse(projects)).unwrap();
        let result = check(&parse(&format!(
            "{projects}[projects.mutants]\non = false\n"
        )));
        if has("mutants") {
            result.unwrap();
        } else {
            let error = result.unwrap_err().to_string();
            assert!(error.contains("[projects.mutants]"), "{error}");
            assert!(error.contains("`mutants`"), "{error}");
        }
    }

    #[test]
    fn the_review_section_needs_its_feature() {
        if !has("projects") {
            return;
        }
        let projects = "owner = \"mark\"\n[san_mateo]\nremote = { url = \"https://z.dev/sm\", \
                        bearer_env = \"T\" }\n[[san_mateo.integration]]\nkey = \"github\"\n\
                        provider = \"github\"\n[projects]\n";
        // `[projects]` alone needs no review.
        check(&parse(projects)).unwrap();
        let result = check(&parse(&format!(
            "{projects}[projects.review]\non = false\n"
        )));
        if has("change-review") {
            result.unwrap();
        } else {
            let error = result.unwrap_err().to_string();
            assert!(error.contains("[projects.review]"), "{error}");
            assert!(error.contains("`change-review`"), "{error}");
        }
    }

    #[test]
    fn a_project_sprite_needs_its_feature() {
        if !has("projects") {
            return;
        }
        let projects = "owner = \"mark\"\n[san_mateo]\nremote = { url = \"https://z.dev/sm\", \
                        bearer_env = \"T\" }\n[[san_mateo.integration]]\nkey = \"github\"\n\
                        provider = \"github\"\n[projects]\n[[projects.project]]\nname = \"app\"\n\
                        integration = \"github\"\nrepo = \"a/b\"\n";
        // A project on the Sprite of the agent needs no more.
        check(&parse(projects)).unwrap();
        let result = check(&parse(&format!("{projects}sprite = true\n")));
        if has("project-sprite") {
            result.unwrap();
        } else {
            let error = result.unwrap_err().to_string();
            assert!(error.contains("sprite = true"), "{error}");
            assert!(error.contains("`project-sprite`"), "{error}");
        }
    }

    #[test]
    fn embeddings_need_aletheia_and_openai() {
        let config = parse(
            "owner = \"mark\"\n[memory.embeddings]\nurl = \"https://e.com/v1\"\nmodel = \"m\"\ndimensions = 8",
        );
        let result = check(&config);
        if has("aletheia") && has("openai") {
            result.unwrap();
        } else {
            let error = result.unwrap_err().to_string();
            assert!(error.contains("[memory.embeddings]"), "{error}");
        }
    }

    #[test]
    fn aletheia_memory_runs_with_durability() {
        let config = parse(
            "owner = \"mark\"\n[memory]\nbackend = \"aletheia\"\n[durability.replica]\npath = \"/tmp/replica\"",
        );
        let result = check(&config);
        if has("aletheia") && has("durability") {
            result.unwrap();
        } else {
            assert!(result.is_err());
        }
        // Durability with no backend takes the default of the build.
        let plain = parse("owner = \"mark\"\n[durability.replica]\npath = \"/tmp/replica\"");
        let expected = if has("aletheia") {
            littleguy_core::MemoryBackend::Aletheia
        } else {
            littleguy_core::MemoryBackend::Sqlite
        };
        assert_eq!(crate::memory::backend(&plain), expected);
    }

    #[test]
    fn the_default_backend_follows_the_build() {
        let config = Config::for_owner(OwnerName::new("mark").unwrap());
        let expected = if has("aletheia") {
            littleguy_core::MemoryBackend::Aletheia
        } else {
            littleguy_core::MemoryBackend::Sqlite
        };
        assert_eq!(crate::memory::backend(&config), expected);
    }

    #[test]
    fn a_steady_window_set_on_needs_its_feature() {
        let on = check(&parse("owner = \"mark\"\nsteady_window = true"));
        if has("steady-window") {
            on.unwrap();
        } else {
            let error = on.unwrap_err().to_string();
            assert!(error.contains("steady_window = true"), "{error}");
            assert!(error.contains("`steady-window`"), "{error}");
        }
        check(&parse("owner = \"mark\"\nsteady_window = false")).unwrap();
        check(&parse("owner = \"mark\"")).unwrap();
    }

    #[test]
    fn the_message_names_the_feature() {
        assert_eq!(
            missing("[google]", "google"),
            "[google] needs the `google` feature, and this lg is built without it"
        );
    }
}
