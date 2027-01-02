//! The core of littleguy: ids, configuration and the routing kernel.
//!
//! The crate holds no I/O. The binary crate reads the config file and the
//! sockets, then asks [`route`] where each inbound message goes.

pub mod activity;
pub mod addr;
pub mod ahead;
pub mod answer_retry;
pub mod argv;
pub mod as_of;
pub mod awake_limit;
pub mod batch_wait;
pub mod branch_topic;
pub mod brief_wait;
pub mod build_sweep;
pub mod busy_drive;
pub mod byte_cut;
pub mod call_answer;
pub mod call_purpose;
pub mod catalog;
pub mod change_review;
pub mod changes;
pub mod clock;
pub mod coach;
pub mod code_text;
pub mod colleague;
pub mod compaction;
pub mod config;
pub mod conflict;
pub mod diary;
pub mod discard_undo;
pub mod early_stop;
pub mod edit_attempt;
pub mod embed;
pub mod entity;
pub mod explore;
pub mod fact_key;
pub mod fault;
pub mod find;
pub mod folder_path;
pub mod gate;
pub mod grant_reach;
pub mod held;
pub mod house_keys;
pub mod house_rules;
pub mod ics;
pub mod ids;
pub mod lately;
pub mod latency;
pub mod list_marker;
pub mod lost_workspace;
pub mod mcp_meta;
pub mod memory_copies;
pub mod memory_room;
pub mod memory_ship;
pub mod metaskill;
pub mod metaskill_gate;
pub mod moves;
pub mod mutant_gate;
pub mod mutant_plan;
pub mod mutant_tests;
pub mod no_change;
pub mod note_name;
pub mod note_undo;
pub mod op_plan;
pub mod pairing;
pub mod patch_path;
pub mod permissions;
pub mod plan_undo;
pub mod plural;
pub mod project_sprite;
pub mod projection;
pub mod prompt_gate;
pub mod provider_path;
pub mod quiet;
pub mod quote;
pub mod real_gate;
pub mod recall_window;
pub mod reembed;
pub mod ref_clash;
pub mod reflex;
pub mod reflex_rules;
pub mod reflex_skill;
pub mod reflex_verdict;
pub mod refusal;
pub mod reload;
pub mod request_size;
pub mod resend;
pub mod reversibility;
pub mod rhythm;
pub mod route;
pub mod run_key;
pub mod scope_rebuild;
pub mod script_name;
pub mod script_usage;
pub mod secret_scan;
pub mod sensitive_ops;
pub mod session_case;
pub mod shelf;
pub mod shown_text;
pub mod skill_chain;
pub mod skill_edit;
pub mod skill_gate;
pub mod skill_overlap;
pub mod slot_watch;
pub mod sources;
pub mod sprite_hold;
pub mod steps;
pub mod subthread;
pub mod tag_end;
pub mod task_skill;
pub mod tenant_name;
pub mod thread_message;
pub mod thread_model;
pub mod thread_spend;
pub mod tick_calls;
pub mod tick_model;
pub mod tick_target;
#[cfg(feature = "pq-tls")]
pub mod tls;
pub mod tool_args;
pub mod trace_context;
pub mod undo_reach;
pub mod unread;
pub mod vet_verdict;
pub mod wake_undo;
pub mod window_start;
pub mod word_cut;
pub mod workspace_ship;

pub use config::{
    ApiConfig, ApprovalsConfig, BriefConfig, CamelReply, CamelRoute, CamelTool, ChatConfig,
    ChatRelayConfig, CompactionConfig, Config, ConfigError, CouncilAccepts, CouncilConfig,
    CouncilSplit, DEFAULT_JOBS_RUNNING, DiscordConfig, DiskConfig, DurabilityConfig,
    DurabilityOwnership, EditorConfig, EmbeddingsConfig, FirecrackerConfig, FlowConfig,
    FlowRecheck, GoogleConfig, HeartbeatConfig, HeartbeatDelivery, HooksConfig, JobsConfig,
    McpServer, McpTransport, MemoryBackend, MemoryConfig, ModelBatch, ModelCacheTtl, ModelConfig,
    ModelProvider, ModelReasoning, MutantsConfig, OptimizeConfig, OutsidePolicy, PatchesConfig,
    PlanConfig, PlanOps, Project, ProjectTools, ProjectsConfig, QuietHours, RefineConfig,
    RefineDimension, RemoteSanMateo, RemoteToken, Replica, ResearchConfig, ReversibilityConfig,
    ReversibilityMode, ReviewConfig, RunEnv, RunLimits, RunsConfig, S3Replica, SanMateoConfig,
    SanMateoError, SandboxApprove, SandboxBackend, SandboxConfig, SandboxFiles, SandboxLimits,
    ScriptsConfig, SkillsConfig, SlackConfig, TelemetryConfig, TickWrites, Toolchain, ToolsConfig,
    UiConfig, UserConfig, chat_user, discord_sender, env_name_refusal, is_rust_channel,
    rust_channel, san_mateo_integration, slack_sender, toml_as_json,
};
/// The shared integration table of the San Mateo crate.
pub use san_mateo::settings::IntegrationSettings;

pub use ids::{
    ChannelId, IdError, MessageId, OpRunId, OwnerName, SenderId, SessionCaseId, SubthreadId,
    ThreadMessageId, call_key,
};
pub use pairing::{PairingCode, Pending, PendingPairings};
pub use route::{ChannelRule, Decision, Inbound, Route, Routing, decide, route};

/// The agent kind of the assistant that the owner talks to.
pub const ASSISTANT_KIND: &str = "assistant";
