//! The JSON Schema of `lg.toml`, for a tool that edits a config.
//!
//! zerg renders its config page from this schema. So each section, key,
//! type, allowed value and description comes from the types that parse
//! the config. A new key appears here without a second edit, and a schema
//! that differs from `docs/config/lg-config.schema.json` fails a test.
//!
//! The parse fills a default in code, so the derive cannot see it. Each
//! default comes from the same constant or `Default` impl that the parse
//! reads. A test parses a config with every default written out, and one
//! with none, and checks that the two configs are equal. A wrong default
//! fails that test.
//!
//! When the parse bounds a number key, its raw field sets the same bound
//! with `schemars(range)`. A test writes each bound into a config. The
//! parse must take the bound and refuse one step past it. So a form never
//! offers a number that `lg` refuses (issue 171).

use autumn_harvest_agent::ToolEffect;
use schemars::{Schema, SchemaGenerator, json_schema};
use serde_json::{Map, Value, json};

use super::{
    CompactionConfig, CouncilAccepts, CouncilSplit, DEFAULT_APPROVAL_TIMEOUT_SECS,
    DEFAULT_BRIEF_PROMPT, DEFAULT_BRIEF_SCHEDULE, DEFAULT_CAMEL_REPLY_SECS,
    DEFAULT_CAMEL_TOOL_SECS, DEFAULT_COUNCIL_MEMBERS, DEFAULT_DURABILITY_LEASE_SECS,
    DEFAULT_DURABILITY_RPO_SECS, DEFAULT_FLEET_TOKEN_ENV, DEFAULT_HEARTBEAT_MINUTES,
    DEFAULT_HEARTBEAT_PROMPT, DEFAULT_HOOKS_BIND, DEFAULT_HOOKS_TOKEN_ENV, DEFAULT_KEEP_DAYS,
    DEFAULT_MCP_TIMEOUT_SECS, DEFAULT_PATCH_BASE, DEFAULT_REFINE_MESSAGES,
    DEFAULT_REPLICA_KEY_ID_ENV, DEFAULT_REPLICA_PREFIX, DEFAULT_REPLICA_SECRET_ENV,
    DEFAULT_SAN_MATEO_BIND, DEFAULT_SYSTEM, DEFAULT_UI_BIND, DEFAULT_WINDOW, FlowRecheck,
    MemoryConfig, Raw, RefineDimension, SandboxApprove, ToolsConfig,
};

/// The path of the committed schema, from the root of the repository.
pub const SCHEMA_FILE: &str = "docs/config/lg-config.schema.json";

/// The schema of `effect`: the wire names of [`ToolEffect`].
pub(super) fn tool_effect(_: &mut SchemaGenerator) -> Schema {
    let names: Vec<&str> = ToolEffect::ALL
        .iter()
        .map(|effect| effect.as_str())
        .collect();
    json_schema!({ "type": "string", "enum": names })
}

/// A default value: the key path from the root, and its value.
type KeyValue = (&'static [&'static str], Value);

/// Each default that the parse fills when a key is absent.
///
/// A key whose default depends on another key, such as the time zone of
/// `[brief]`, has none here. Neither has a key whose absence means "no
/// bound": the owner leaves it empty.
fn defaults() -> Vec<KeyValue> {
    let memory = MemoryConfig::default();
    let tools = ToolsConfig::default();
    let compaction = CompactionConfig::default();
    let mut all: Vec<KeyValue> = vec![
        (&["system"], json!(DEFAULT_SYSTEM)),
        (&["window"], json!(DEFAULT_WINDOW)),
        (&["compaction", "enabled"], json!(compaction.enabled)),
        (&["compaction", "at_percent"], json!(compaction.at_percent)),
        (
            &["compaction", "soft_percent"],
            json!(crate::config::DEFAULT_SOFT_PERCENT),
        ),
        (
            &["compaction", "notes_bytes"],
            json!(compaction.notes_bytes),
        ),
        (&["plan", "enabled"], json!(true)),
        (&["plan", "ops"], json!("all")),
        (&["research", "concurrency"], json!(1)),
        (&["discord", "pairing"], json!(true)),
        (&["slack", "pairing"], json!(true)),
        (&["san_mateo", "bind"], json!(DEFAULT_SAN_MATEO_BIND)),
        (&["google", "mail"], json!(true)),
        (&["google", "calendar"], json!(true)),
        (&["patches", "base"], json!(DEFAULT_PATCH_BASE)),
        (&["memory", "enabled"], json!(memory.enabled)),
        (&["memory", "consolidate"], json!(memory.consolidate)),
        (&["memory", "timezone"], json!(memory.timezone)),
        (&["memory", "reflect"], json!(memory.reflect)),
        (&["memory", "cleanup"], json!(memory.cleanup)),
        (&["memory", "memory_chars"], json!(memory.memory_chars)),
        (&["memory", "user_chars"], json!(memory.user_chars)),
        (&["memory", "pass_episodes"], json!(memory.pass_episodes)),
        (&["memory", "history"], json!(memory.history)),
        (&["brief", "schedule"], json!(DEFAULT_BRIEF_SCHEDULE)),
        (&["brief", "prompt"], json!(DEFAULT_BRIEF_PROMPT)),
        (
            &["heartbeat", "every_minutes"],
            json!(DEFAULT_HEARTBEAT_MINUTES),
        ),
        (&["heartbeat", "research"], json!(true)),
        (&["heartbeat", "deliver"], json!("web")),
        (&["heartbeat", "prompt"], json!(DEFAULT_HEARTBEAT_PROMPT)),
        (&["tools", "web_fetch"], json!(tools.web_fetch)),
        (&["tools", "web_search"], json!(tools.web_search)),
        (&["tools", "files"], json!(tools.files)),
        (&["tools", "runs"], json!(tools.runs)),
        (&["tools", "plans"], json!(tools.plans)),
        (&["tools", "fetch_max_chars"], json!(tools.fetch_max_chars)),
        (&["tools", "catalog_keep"], json!(tools.catalog_keep)),
        (&["sandbox", "network"], json!(false)),
        (&["sandbox", "approve"], json!(SandboxApprove::default())),
        (&["jobs", "running"], json!(super::DEFAULT_JOBS_RUNNING)),
        (
            &["approvals", "timeout_secs"],
            json!(DEFAULT_APPROVAL_TIMEOUT_SECS),
        ),
        (&["flow", "rule_of_two"], json!(true)),
        (&["flow", "recheck"], json!(FlowRecheck::default())),
        (
            &["mcp", "server", "effect"],
            json!(super::external_effect().as_str()),
        ),
        (
            &["mcp", "server", "timeout_secs"],
            json!(DEFAULT_MCP_TIMEOUT_SECS),
        ),
        (&["refine", "messages"], json!(DEFAULT_REFINE_MESSAGES)),
        (&["refine", "dimension"], json!(RefineDimension::default())),
        (
            &["council", "accept"],
            json!([CouncilAccepts::Goals, CouncilAccepts::Skills]),
        ),
        (&["council", "members"], json!(DEFAULT_COUNCIL_MEMBERS)),
        (&["council", "tainted"], json!([])),
        (&["council", "split"], json!(CouncilSplit::default())),
        (&["gate", "backend"], json!("jev")),
        (&["gate", "url"], json!(super::gate::DEFAULT_JEV_URL)),
        (&["gate", "model"], json!(super::gate::DEFAULT_JEV_MODEL)),
        (
            &["gate", "key_env"],
            json!(super::gate::DEFAULT_JEV_KEY_ENV),
        ),
        (&["gate", "kinds"], json!(["skills", "tools"])),
        (
            &["gate", "threshold"],
            json!(f64::from(super::gate::DEFAULT_THRESHOLD) / 1000.0),
        ),
        (&["gate", "max"], json!(super::gate::DEFAULT_MAX)),
        (&["gate", "at_least"], json!(0)),
        (
            &["gate", "timeout_ms"],
            json!(super::gate::DEFAULT_TIMEOUT_MS),
        ),
    ];
    all.extend(host_defaults());
    all
}

/// The defaults of the sections that place the host: the pages, the hooks,
/// durability, the build sweep and the camel routes.
fn host_defaults() -> Vec<KeyValue> {
    vec![
        (&["runs", "keep_days"], json!(DEFAULT_KEEP_DAYS)),
        (&["disk", "sweep"], json!(true)),
        (&["disk", "stale_days"], json!(super::DEFAULT_STALE_DAYS)),
        (
            &["disk", "low_free_percent"],
            json!(super::DEFAULT_LOW_FREE_PERCENT),
        ),
        (
            &["disk", "goal_free_percent"],
            json!(super::DEFAULT_GOAL_FREE_PERCENT),
        ),
        (&["ui", "bind"], json!(DEFAULT_UI_BIND)),
        (&["hooks", "bind"], json!(DEFAULT_HOOKS_BIND)),
        (&["hooks", "token_env"], json!(DEFAULT_HOOKS_TOKEN_ENV)),
        (&["durability", "restore_missing"], json!(false)),
        (
            &["durability", "rpo_secs"],
            json!(DEFAULT_DURABILITY_RPO_SECS),
        ),
        (
            &["durability", "ownership", "token_env"],
            json!(DEFAULT_FLEET_TOKEN_ENV),
        ),
        (
            &["durability", "ownership", "lease_secs"],
            json!(DEFAULT_DURABILITY_LEASE_SECS),
        ),
        (
            &["durability", "replica", "prefix"],
            json!(DEFAULT_REPLICA_PREFIX),
        ),
        (
            &["durability", "replica", "s3", "access_key_id_env"],
            json!(DEFAULT_REPLICA_KEY_ID_ENV),
        ),
        (
            &["durability", "replica", "s3", "secret_access_key_env"],
            json!(DEFAULT_REPLICA_SECRET_ENV),
        ),
        (
            &["durability", "replica", "s3", "force_path_style"],
            json!(false),
        ),
        (
            &["camel", "route", "reply", "timeout_secs"],
            json!(DEFAULT_CAMEL_REPLY_SECS),
        ),
        (&["camel", "route", "reply", "actions"], json!(false)),
        (
            &["camel", "route", "tool", "timeout_secs"],
            json!(DEFAULT_CAMEL_TOOL_SECS),
        ),
    ]
}

/// The allowed values of a key that the parse reads as a string.
fn choices() -> Vec<KeyValue> {
    vec![
        (
            &["sandbox", "backend"],
            json!(["process", "firecracker", "host"]),
        ),
        (&["heartbeat", "deliver"], json!(["web"])),
    ]
}

/// The bounds of each value of a map, from the parse. A derive cannot
/// bound the value of a map.
fn map_bounds() -> Vec<KeyValue> {
    vec![(
        &["permissions", "caps"],
        json!({ "minimum": 1, "maximum": crate::tick_calls::MAX_TICK_CALLS }),
    )]
}

/// The JSON Schema of `lg.toml`, with the defaults of the parse.
///
/// Each key of a section is under `properties`. A section that the
/// config may leave out is nullable. A list of tables, such as
/// `[[mcp.server]]`, is an array of objects.
#[must_use]
pub fn config_schema() -> Value {
    let mut schema = schemars::schema_for!(Raw).to_value();
    for (path, value) in defaults() {
        set(&mut schema, path, "default", value);
    }
    for (path, value) in choices() {
        set(&mut schema, path, "enum", value);
    }
    for (path, bounds) in map_bounds() {
        let values = key_mut(&mut schema, path)
            .and_then(|key| key.get_mut("additionalProperties"))
            .and_then(Value::as_object_mut);
        if let (Some(values), Value::Object(bounds)) = (values, bounds) {
            values.extend(bounds);
        }
    }
    schema
}

/// Sets `field` of the key at `path`, and says whether the key exists.
/// A test checks that each path of [`defaults`] and [`choices`] exists.
fn set(schema: &mut Value, path: &[&str], field: &str, value: Value) -> bool {
    key_mut(schema, path).is_some_and(|node| {
        node.insert(field.to_owned(), value);
        true
    })
}

/// The schema object of the key at `path`.
fn key_mut<'a>(root: &'a mut Value, path: &[&str]) -> Option<&'a mut Map<String, Value>> {
    let defs = root.get("$defs").cloned().unwrap_or(Value::Null);
    let mut name: Option<String> = None;
    for (index, key) in path.iter().enumerate() {
        let object = match &name {
            None => root.as_object()?,
            Some(def) => defs.get(def)?.as_object()?,
        };
        let property = object.get("properties")?.get(*key)?;
        if index + 1 == path.len() {
            let owner = match &name {
                None => root,
                Some(def) => root.get_mut("$defs")?.get_mut(def)?,
            };
            return owner.get_mut("properties")?.get_mut(*key)?.as_object_mut();
        }
        name = Some(reference(property)?);
    }
    None
}

/// The name of the definition that `property` refers to, through an
/// optional value or a list.
fn reference(property: &Value) -> Option<String> {
    if let Some(target) = property.get("$ref").and_then(Value::as_str) {
        return target.strip_prefix("#/$defs/").map(str::to_owned);
    }
    if let Some(items) = property.get("items") {
        return reference(items);
    }
    property
        .get("anyOf")
        .and_then(Value::as_array)?
        .iter()
        .find_map(reference)
}

#[cfg(test)]
mod tests;
