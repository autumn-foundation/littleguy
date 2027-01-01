//! `config_summary`: what the daemon loaded, as the assistant may see it.
//!
//! The assistant could not tell a part that is off from a part that is
//! broken. This tool answers from the config that the daemon runs, not from
//! the file, so it holds after a reload too. It also names the features of
//! this build, so "off in the config" and "not in this build" differ.
//!
//! What it prints goes into a prompt, and maybe into a chat. So each field
//! here is chosen by hand: an allow list, never a dump of the struct. It
//! leaves out every user id, the approver, the owner, the prompts, paths,
//! the transport of an MCP server (a URL can hold a token), and the names
//! of environment variables. Of a secret it says at most whether it is set.
//!
//! It also says which boot and which build it is. Durable replay hides a
//! restart from the assistant: a run keeps its start time across one. So
//! the summary dates the process with `boot` and the binary with
//! `build.version`. A reload rebuilds this tool (ADR 0018), and a reload is
//! not a restart. So the boot is captured once per process and passed in,
//! never read from the clock here.

use std::fmt::Write as _;
use std::sync::{Arc, OnceLock};

use jiff::Timestamp;

use autumn_harvest_agent::{FnTool, Tool, ToolEffect};
use littleguy_core::{Config, HeartbeatDelivery, McpTransport, Replica, SandboxBackend};
use serde_json::{Value, json};

/// The version of this binary, from its crate.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The id of one boot of the daemon process: 16 hex digits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootId(String);

impl BootId {
    /// The id as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// A fresh id from the operating system's randomness. Without
    /// randomness the clock fills it, so two boots still differ.
    fn fresh(at: Timestamp) -> Self {
        let mut bytes = [0_u8; 8];
        if getrandom::fill(&mut bytes).is_err() {
            bytes = i64::try_from(at.as_nanosecond())
                .unwrap_or_default()
                .to_le_bytes();
        }
        Self(bytes.iter().fold(String::new(), |mut hex, byte| {
            // Writing to a String cannot fail.
            let _ = write!(hex, "{byte:02x}");
            hex
        }))
    }
}

/// When this process started, and the id of that start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Boot {
    /// The instant that the process captured at its start.
    pub started_at: Timestamp,
    /// The id of this boot.
    pub id: BootId,
}

impl Boot {
    /// The boot of this process. The first call captures it, and every
    /// later call returns the same value. So a reload, which rebuilds the
    /// tools, cannot stamp it again.
    #[must_use]
    pub fn this_process() -> &'static Self {
        static BOOT: OnceLock<Boot> = OnceLock::new();
        BOOT.get_or_init(|| {
            let started_at = Timestamp::now();
            Self {
                started_at,
                id: BootId::fresh(started_at),
            }
        })
    }
}

/// A quiet window, as `22:00-08:00`.
fn hhmm(minutes: u16) -> String {
    format!("{:02}:{:02}", minutes / 60, minutes % 60)
}

/// The compaction that runs, or `None` when the build or the config turns
/// it off.
fn compaction_on(config: &Config) -> Option<littleguy_core::CompactionConfig> {
    if cfg!(feature = "compaction") {
        config.compaction_settings()
    } else {
        None
    }
}

/// The plan of an op that runs, or `None` when the build or the config
/// turns it off (ADR `the-harness-fits-the-model`).
fn plan_on(config: &Config) -> Option<littleguy_core::PlanConfig> {
    if cfg!(feature = "op-plan") {
        config.plan_settings()
    } else {
        None
    }
}

/// The size over which an old tool result is masked, or `None` when the
/// build or the config sends each result in full.
fn masks_over(config: &Config) -> Option<usize> {
    if cfg!(feature = "masking") {
        config.mask_over()
    } else {
        None
    }
}

/// Whether the tools that are not core wait behind the meta tools (ADR
/// `tools-behind-a-catalog`). A build without the feature has no catalog.
fn catalog_on(config: &Config) -> bool {
    cfg!(feature = "catalog") && config.tools.catalog_on()
}

/// Whether the environment variable `name` holds a value. Only that.
fn is_set(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|value| !value.is_empty())
}

/// The summary of `config` in the process of `boot`. A section that is not
/// in the config is `null`.
#[must_use]
#[expect(
    clippy::too_many_lines,
    reason = "one allow list of fields reads best in one place"
)]
pub fn summary(
    config: &Config,
    boot: &Boot,
    window: Option<crate::window::Window>,
    keys: &crate::house_keys::HouseKeys,
) -> Value {
    let features: Vec<&str> = crate::features::ALL
        .iter()
        .filter(|feature| feature.on)
        .map(|feature| feature.name)
        .collect();
    let left_out: Vec<&str> = crate::features::ALL
        .iter()
        .filter(|feature| !feature.on)
        .map(|feature| feature.name)
        .collect();
    let chat = |chat: &littleguy_core::ChatConfig| json!({"pairing": chat.pairing, "allowed_senders": chat.allowed.len()});
    json!({
        "note": "The config that this daemon loaded, not the file. null is a section that is \
                 not in the config. A part in `left_out_of_build` cannot run, whatever the config says. \
                 `boot` is this process: a restart changes its id and start, a reload does not. \
                 `build.version` is the version of this binary.",
        "boot": {
            "started_at": boot.started_at.strftime("%Y-%m-%dT%H:%M:%S%.3fZ").to_string(),
            "id": boot.id.as_str(),
        },
        "build": {"version": VERSION, "features": features, "left_out_of_build": left_out},
        "agent": {
            "window": config.window,
            "max_steps": config.max_steps,
            // null is the engine cap.
            "max_request_bytes": config.max_request_bytes,
            // The cap that runs: the key, or three bytes a token of the
            // window. null is the engine cap (ADR
            // `the-window-of-the-model-bounds-the-op`).
            "request_cap": config.request_cap(window.map(|window| window.tokens)),
            // null when the window of the model is not known.
            "model_window": window.map(|window| json!({
                "tokens": window.tokens,
                "source": window.source.name(),
            })),
            // The length only. The text is in every model call already.
            "user_about_chars": config.user.about.as_ref().map(|about| about.chars().count()),
            "user_agents_md_chars": config.user.agents_md.as_ref().map(|rules| rules.chars().count()),
            "clock": config.clock_on(),
            // null is off.
            "mask_tool_results_over": masks_over(config),
            // false when the build or the config sends the whole window.
            "steady_window": cfg!(feature = "steady-window") && config.steady_window_on(),
        },
        "tools": {
            "web_fetch": config.tools.web_fetch,
            "web_search": config.tools.web_search,
            "web_search_key_set": crate::tools::search_key(keys).is_some(),
            "files": config.tools.files,
            "runs": config.tools.runs,
            "plans": config.tools.plans,
            "fetch_max_chars": config.tools.fetch_max_chars,
            "catalog": catalog_on(config),
            "catalog_keep": config.tools.catalog_keep,
        },
        "memory": {
            "enabled": config.memory.enabled,
            "consolidate": config.memory.consolidate,
            "timezone": config.memory.timezone,
            "reflect": config.memory.reflect,
            "memory_chars": config.memory.memory_chars,
            "user_chars": config.memory.user_chars,
        },
        "heartbeat": config.heartbeat.as_ref().map(|beat| json!({
            "every_minutes": beat.every_minutes,
            "quiet": beat.quiet.map(|quiet| format!("{}-{}", hhmm(quiet.start), hhmm(quiet.end))),
            "timezone": beat.timezone,
            "research": beat.research,
            // The service with no user id, as the brief says only that it
            // sends to a chat.
            "deliver": match &beat.deliver {
                HeartbeatDelivery::Web => "web",
                HeartbeatDelivery::Chat(user) => {
                    user.as_str().split_once(':').map_or("chat", |(service, _)| service)
                }
            },
        })),
        "brief": config.brief.as_ref().map(|brief| json!({
            "schedule": brief.schedule,
            "timezone": brief.timezone,
            "sends_to_a_chat": brief.to.is_some(),
        })),
        // A null max_resets is no bound. null is off: `enabled = false`,
        // or a build without the feature. With no section the defaults run.
        "compaction": compaction_on(config).map(|section| json!({
            "at_percent": section.at_percent,
            "soft_percent": section.soft_percent,
            "max_resets": section.max_resets,
            "notes_bytes": section.notes_bytes,
        })),
        // null is off: `enabled = false`, or a build without the feature.
        "plan": plan_on(config).map(|plan| json!({
            "ops": match plan.ops {
                littleguy_core::PlanOps::All => "all",
                littleguy_core::PlanOps::Project => "project",
            },
        })),
        // A null bound is no bound of its own: the ceiling of the call
        // applies (ADR 0044).
        "research": config.research.as_ref().map(|section| json!({
            "max_tokens_per_call": section.max_tokens_per_call.map(std::num::NonZeroU32::get),
            "max_tokens_per_item": section.max_tokens_per_item.map(std::num::NonZeroU32::get),
            "max_steps_per_item": section.max_steps_per_item.map(std::num::NonZeroU32::get),
            "concurrency": section.concurrency.get(),
            "max_items": section.max_items.map(std::num::NonZeroU32::get),
            "warm_first": section.warm_first,
            "warm_wait_secs": section.warm_wait.as_secs(),
            "support": section.support,
            "judge": section.judge,
        })),
        "refine": config.refine.as_ref().map(|refine| json!({"messages": refine.messages})),
        "skills": {
            // Skills reach the assistant through the refine overlay, so
            // without [refine] none loads.
            "folder_set_in_config": config.skills.dir.is_some(),
            "off_without_refine": config.refine.is_none(),
            // Only the core skills stay in the listing (ADR
            // `skills-behind-a-catalog`).
            "catalog": cfg!(feature = "skill-catalog") && config.skills.catalog_on(),
            "catalog_keep": config.skills.catalog_keep,
        },
        // The context gate names the skills and tools that fit a message
        // (ADR `a-gate-picks-the-context`). The key name shows, never the key.
        "gate": config.gate.as_ref().map(|gate| json!({
            "backend": match &gate.backend {
                littleguy_core::config::GateBackend::Jev { .. } => "jev",
                littleguy_core::config::GateBackend::Words => "words",
            },
            "model": match &gate.backend {
                littleguy_core::config::GateBackend::Jev { model, .. } => Some(model.as_str()),
                littleguy_core::config::GateBackend::Words => None,
            },
            "kinds": gate.kinds.iter().map(|kind| kind.word()).collect::<Vec<_>>(),
            "threshold": f64::from(gate.threshold) / 1000.0,
            "max": gate.max,
            "at_least": gate.at_least,
            "timeout_ms": u64::try_from(gate.timeout.as_millis()).unwrap_or(u64::MAX),
        })),
        // The Reflexes page shows each one with its numbers (ADR
        // `a-reflex-answers-a-move`). The name is the one of the config
        // table: `reflexes` marks a result as outside text.
        "reflex": config.reflex.iter().map(|reflex| reflex.name.as_str()).collect::<Vec<_>>(),
        "model": {
            "provider": config.model.provider.map(|provider| format!("{provider:?}").to_lowercase()),
            "name": config.model.name,
            "reasoning": config.model.reasoning.map(|reasoning| format!("{reasoning:?}").to_lowercase()),
            "council_name": config.model.council_name,
            "reviewer_name": config.model.reviewer_name,
            "tick_name": config.model.tick_name,
            "tick_reasoning": config.model.tick_reasoning.map(|reasoning| format!("{reasoning:?}").to_lowercase()),
            "batch": config.model.batches(),
            "batch_wait_minutes": config.model.batch_wait_minutes,
            "prefix_cache_ttl": config.model.prefix_cache_ttl.map(|ttl| match ttl {
                littleguy_core::ModelCacheTtl::FiveMinutes => "5m",
                littleguy_core::ModelCacheTtl::OneHour => "1h",
            }),
        },
        "council": config.council.as_ref().map(|council| json!({
            "accept": council.accept.iter().map(|kind| format!("{kind:?}").to_lowercase()).collect::<Vec<_>>(),
            "members": council.members,
            "has_charter": council.charter.is_some(),
            "tainted": council.tainted.iter().map(|kind| format!("{kind:?}").to_lowercase()).collect::<Vec<_>>(),
            "split": format!("{:?}", council.split).to_lowercase(),
        })),
        "flow": {
            "rule_of_two": config.flow.rule_of_two,
            "recheck": format!("{:?}", config.flow.recheck),
        },
        "approvals": {
            "approver_set": config.approvals.approver.is_some(),
            "timeout_secs": config.approvals.timeout_secs,
        },
        // What a run with no one present may do (ADR
        // `one-permission-model`). Tool names and project names are the
        // owner's own words, never a secret.
        "unattended": {
            "workspace": config.permissions.workspace,
            "code": config.permissions.code,
            "tools": config.permissions.tools,
            "caps": config.permissions.caps,
            "projects_on": config.projects.as_ref().map(|section| section
                .projects
                .iter()
                .filter(|project| project.unattended)
                .map(|project| project.name.as_str())
                .collect::<Vec<_>>()),
        },
        "sandbox": config.sandbox.as_ref().map(|sandbox| json!({
            "backend": match sandbox.backend {
                SandboxBackend::Process => "process",
                SandboxBackend::Firecracker(_) => "firecracker",
                SandboxBackend::Host { .. } => "host",
                SandboxBackend::Seatbelt { .. } => "seatbelt",
            },
            "network": sandbox.network,
            "approve": sandbox.approve,
        })),
        "mcp_servers": config.mcp.iter().map(|server| json!({
            "id": server.id,
            "transport": match server.transport {
                McpTransport::Stdio { .. } => "stdio",
                McpTransport::Http { .. } => "http",
            },
            "labels": server.labels,
            "effect": format!("{:?}", server.effect),
            "tool_allow_list": server.tools.as_ref().map(Vec::len),
            "timeout_secs": server.timeout_secs,
        })).collect::<Vec<_>>(),
        "camel_routes": config.camel.iter().map(|route| route.id.as_str()).collect::<Vec<_>>(),
        "discord": {
            "token_set": is_set("DISCORD_BOT_TOKEN"),
            "chat": chat(&config.discord),
        },
        "slack": {
            "token_set": is_set("SLACK_BOT_TOKEN"),
            "socket_mode_token_set": is_set("SLACK_APP_TOKEN"),
            "chat": chat(&config.slack),
        },
        "google": config.google.as_ref().map(|google| json!({
            "mail": google.mail,
            "calendar": google.calendar,
        })),
        "san_mateo": config.san_mateo.as_ref().map(|san_mateo| json!({
            "integrations": san_mateo.integrations.len(),
            "own_catalog": san_mateo.catalog.is_some(),
        })),
        "api": config.api.as_ref().map(|api| json!({
            "integrations": api.integrations,
            "max_chars": api.max_chars,
        })),
        "hooks": config.hooks.as_ref().map(|hooks| json!({
            "public": !hooks.bind.ip().is_loopback(),
            "token_set": is_set(&hooks.token_env),
        })),
        "durability": config.durability.as_ref().map(|durability| json!({
            "replica": match durability.replica {
                Replica::Path(_) => "folder",
                Replica::S3(_) => "s3",
            },
            "rpo_secs": durability.rpo_secs,
            "fenced_by_zerg": durability.ownership.is_some(),
        })),
        "pages_serve": config.ui.bind.ip().is_loopback(),
    })
}

/// `tools` and `config_summary` of `config` in the process of `boot`, when
/// `[tools] runs` is on, as for the other tools that let the assistant
/// debug itself.
#[must_use]
pub fn with_summary(
    tools: crate::tools::Tools,
    config: &Config,
    boot: &Boot,
    window: Option<crate::window::Window>,
    keys: &crate::house_keys::HouseKeys,
) -> crate::tools::Tools {
    if config.tools.runs {
        tools.with([config_tool(summary(config, boot, window, keys))])
    } else {
        tools
    }
}

/// The `config_summary` tool over `summary`, which the daemon builds from
/// the config of each load.
#[must_use]
pub fn config_tool(summary: Value) -> Arc<dyn Tool> {
    let summary = Arc::new(summary);
    FnTool::new(
        "config_summary",
        "Show the setup that you run with: which parts are on, off, or not in this build, and \
         their settings, such as the heartbeat interval, the memory sizes and which tools are \
         on. Use it before you guess whether something is off or broken. It also says when this \
         process started, its boot id and the version of this build, so you can tell whether \
         something happened before or after a restart or an upgrade. A run of yours survives a \
         restart, so only this tells you of one. It shows no secret: of a key it says only \
         whether it is set.",
        json!({"type": "object", "properties": {}}),
        move |_input| {
            let summary = Arc::clone(&summary);
            async move { Ok((*summary).clone()) }
        },
    )
    .effect(ToolEffect::ReadOnly)
    .idempotent()
    .shared()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys() -> crate::house_keys::HouseKeys {
        crate::house_keys::HouseKeys::env_only(Arc::new(|_| None))
    }

    fn boot() -> Boot {
        Boot {
            started_at: "2026-11-17T03:00:00.250Z".parse::<Timestamp>().unwrap(),
            id: BootId(String::from("00112233aabbccdd")),
        }
    }

    const SECRET_URL: &str = "https://mcp.example/sse?token=sekret123";

    fn full() -> Config {
        Config::parse(&format!(
            "owner = \"mark\"\nsystem = \"Private prompt text.\"\nmax_request_bytes = 600000\n\
             [user]\nabout = \"Private profile.\"\n\
             [discord]\nallowed = [\"123456789012345678\"]\n\
             [approvals]\napprover = \"876543210987654321\"\n\
             [compaction]\nmax_resets = 4\n\
             [research]\nmax_tokens_per_call = 640000\nconcurrency = 8\n\
             [heartbeat]\nevery_minutes = 45\nquiet = \"22:00-08:00\"\n\
             [hooks]\ntoken_env = \"LG_TEST_HOOK_TOKEN_NAME\"\n\
             [[mcp.server]]\nid = \"docs\"\nurl = \"{SECRET_URL}\"\n\
             [[camel.route]]\nid = \"inbox\"\nfrom = \"file:/home/mark/private-inbox\"\n"
        ))
        .unwrap()
    }

    #[test]
    fn the_summary_says_what_is_on_and_leaks_no_id_path_url_or_prompt() {
        let text = summary(&full(), &boot(), None, &keys()).to_string();
        for private in [
            "123456789012345678",
            "876543210987654321",
            "sekret123",
            "mcp.example",
            "private-inbox",
            "Private prompt text",
            "Private profile",
            "LG_TEST_HOOK_TOKEN_NAME",
            "\"mark\"",
        ] {
            assert!(!text.contains(private), "the summary holds {private}");
        }
        let value = summary(&full(), &boot(), None, &keys());
        assert_eq!(value["heartbeat"]["every_minutes"], 45);
        assert_eq!(value["heartbeat"]["quiet"], "22:00-08:00");
        assert_eq!(value["discord"]["chat"]["allowed_senders"], 1);
        assert_eq!(value["approvals"]["approver_set"], true);
        assert_eq!(value["mcp_servers"][0]["id"], "docs");
        assert_eq!(value["mcp_servers"][0]["transport"], "http");
        assert_eq!(value["camel_routes"][0], "inbox");
        assert_eq!(value["hooks"]["token_set"], false);
        assert_eq!(value["agent"]["max_request_bytes"], 600_000);
        assert_eq!(value["agent"]["user_about_chars"], 16);
        if cfg!(feature = "compaction") {
            assert_eq!(value["compaction"]["at_percent"], 80);
            assert_eq!(value["compaction"]["max_resets"], 4);
            assert_eq!(value["compaction"]["notes_bytes"], 8_192);
        } else {
            assert_eq!(value.get("compaction"), Some(&Value::Null));
        }
        assert_eq!(value["research"]["max_tokens_per_call"], 640_000);
        assert_eq!(value["research"]["concurrency"], 8);
        assert_eq!(value["research"]["max_tokens_per_item"], Value::Null);
        assert_eq!(value["research"]["warm_first"], true);
        assert_eq!(value["research"]["warm_wait_secs"], 120);
    }

    #[test]
    fn the_summary_shows_the_catalog_and_the_kept_tools() {
        let plain = Config::parse("owner = \"mark\"").unwrap();
        let value = summary(&plain, &boot(), None, &keys());
        assert_eq!(value["tools"]["catalog"], cfg!(feature = "catalog"));
        assert_eq!(value["tools"]["catalog_keep"], serde_json::json!([]));
        let mut off = plain;
        off.tools.catalog = Some(false);
        off.tools.catalog_keep = vec![String::from("run_log")];
        let value = summary(&off, &boot(), None, &keys());
        assert_eq!(value["tools"]["catalog"], false);
        assert_eq!(value["tools"]["catalog_keep"][0], "run_log");
    }

    #[test]
    fn the_summary_names_the_sandbox_backend_and_its_approve() {
        let host = Config::parse(
            "owner = \"mark\"\n[sandbox]\nbackend = \"host\"\nnetwork = true\n\
             work_dir = \"/private/app\"\napprove = \"dangerous\"",
        )
        .unwrap();
        let value = summary(&host, &boot(), None, &keys());
        assert_eq!(value["sandbox"]["backend"], "host");
        assert_eq!(value["sandbox"]["network"], true);
        assert_eq!(value["sandbox"]["approve"], "dangerous");
        assert!(!value.to_string().contains("/private/app"), "no path");
    }

    #[test]
    fn an_absent_section_is_null_and_differs_from_off() {
        let plain = Config::parse("owner = \"mark\"").unwrap();
        let value = summary(&plain, &boot(), None, &keys());
        assert_eq!(value["heartbeat"], Value::Null, "no [heartbeat] section");
        assert_eq!(value["refine"], Value::Null);
        // Compaction runs with its defaults when the config has no section
        // (ADR `the-window-of-the-model-bounds-the-op`).
        if cfg!(feature = "compaction") {
            assert_eq!(value["compaction"]["at_percent"], 80);
            assert_eq!(value["compaction"]["soft_percent"], 60);
        } else {
            assert_eq!(value.get("compaction"), Some(&Value::Null));
        }
        assert_eq!(value["agent"]["request_cap"], Value::Null, "the engine cap");
        assert_eq!(value["agent"]["model_window"], Value::Null, "not known");
        let off = Config::parse("owner = \"mark\"\n[compaction]\nenabled = false").unwrap();
        assert_eq!(
            summary(&off, &boot(), None, &keys())["compaction"],
            Value::Null
        );
        // The plan of an op is on by default too.
        if cfg!(feature = "op-plan") {
            assert_eq!(value["plan"]["ops"], "all");
        } else {
            assert_eq!(value.get("plan"), Some(&Value::Null));
        }
        let no_plan = Config::parse("owner = \"mark\"\n[plan]\nenabled = false").unwrap();
        assert_eq!(
            summary(&no_plan, &boot(), None, &keys())["plan"],
            Value::Null
        );
        let found = crate::window::Window {
            tokens: 200_000,
            source: crate::window::Source::Table,
        };
        let known = summary(&plain, &boot(), Some(found), &keys());
        assert_eq!(known["agent"]["request_cap"], 600_000);
        assert_eq!(known["agent"]["model_window"]["tokens"], 200_000);
        assert_eq!(known["agent"]["model_window"]["source"], "table");
        assert_eq!(value["research"], Value::Null, "no [research] section");
        assert_eq!(value["agent"]["max_request_bytes"], Value::Null);
        assert_eq!(value["agent"]["user_about_chars"], Value::Null);
        assert_eq!(
            value["model"]["prefix_cache_ttl"],
            Value::Null,
            "the flag decides"
        );
        let five = Config::parse("owner = \"mark\"\n[model]\nprefix_cache_ttl = \"5m\"").unwrap();
        assert_eq!(
            summary(&five, &boot(), None, &keys())["model"]["prefix_cache_ttl"],
            "5m"
        );
        assert_eq!(value["skills"]["off_without_refine"], true);
        assert_eq!(value["skills"]["catalog"], cfg!(feature = "skill-catalog"));
        assert_eq!(value["skills"]["catalog_keep"], serde_json::json!([]));
        let off = Config::parse("owner = \"mark\"\n[tools]\nfiles = false").unwrap();
        assert_eq!(
            summary(&off, &boot(), None, &keys())["tools"]["files"],
            false
        );
        assert!(value["build"]["features"].as_array().is_some());
        assert_eq!(value["agent"]["window"], 80);
        assert_eq!(
            value["agent"]["steady_window"],
            cfg!(feature = "steady-window")
        );
        let still = Config::parse("owner = \"mark\"\nsteady_window = false").unwrap();
        assert_eq!(
            summary(&still, &boot(), None, &keys())["agent"]["steady_window"],
            false
        );
    }

    #[test]
    fn the_summary_shows_durability_and_not_fleet() {
        let durable = Config::parse(
            "owner = \"mark\"\n[durability]\nrpo_secs = 45\n\
             [durability.replica.s3]\nbucket = \"private-bucket\"\n\
             [durability.ownership]\nurl = \"https://zerg.example/fleet/ownership\"\n\
             host = \"lg-mark\"\n",
        )
        .unwrap();
        let value = summary(&durable, &boot(), None, &keys());
        assert_eq!(value["durability"]["replica"], "s3");
        assert_eq!(value["durability"]["rpo_secs"], 45);
        assert_eq!(value["durability"]["fenced_by_zerg"], true);
        assert_eq!(value.get("fleet"), None, "the old name is in the summary");
        let text = value.to_string();
        for private in ["private-bucket", "zerg.example", "lg-mark"] {
            assert!(!text.contains(private), "the summary holds {private}");
        }
        let folder =
            Config::parse("owner = \"mark\"\n[durability.replica]\npath = \"/private/r\"\n")
                .unwrap();
        let value = summary(&folder, &boot(), None, &keys());
        assert_eq!(value["durability"]["replica"], "folder");
        assert_eq!(value["durability"]["fenced_by_zerg"], false);
        assert!(!value.to_string().contains("/private/r"), "no path");
        let plain = Config::parse("owner = \"mark\"").unwrap();
        assert_eq!(
            summary(&plain, &boot(), None, &keys())["durability"],
            Value::Null
        );
    }

    #[test]
    fn the_summary_says_which_boot_and_which_build_it_is() {
        let plain = Config::parse("owner = \"mark\"").unwrap();
        let value = summary(&plain, &boot(), None, &keys());
        assert_eq!(value["boot"]["started_at"], "2026-11-17T03:00:00.250Z");
        assert_eq!(value["boot"]["id"], "00112233aabbccdd");
        assert_eq!(value["build"]["version"], VERSION);
    }

    #[test]
    fn the_boot_of_a_process_is_captured_once() {
        let first = Boot::this_process().clone();
        std::thread::sleep(std::time::Duration::from_millis(5));
        assert_eq!(Boot::this_process(), &first, "a second read stamps nothing");
        assert_eq!(first.id.as_str().len(), 16);
        assert!(first.id.as_str().chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn two_fresh_boot_ids_differ() {
        let now = Timestamp::now();
        assert_ne!(BootId::fresh(now), BootId::fresh(now));
    }
}
