use std::collections::BTreeSet;

use super::*;
use crate::Config;

/// Each section that a test config holds, with the keys that the section
/// needs. Each default of [`defaults`] sits in one of them.
const SECTIONS: &str = r#"
owner = "mark"

[compaction]

[plan]

[research]

[discord]

[slack]

[san_mateo]

[[san_mateo.integration]]
key = "google"
provider = "google"

[[san_mateo.integration]]
key = "github"
provider = "github"

[google]
integration = "google"

[patches]
integration = "github"
repo = "autumn-foundation/littleguy"

[memory]

[brief]

[heartbeat]

[tools]

[sandbox]
backend = "process"

[jobs]

[approvals]

[flow]

[[mcp.server]]
id = "docs"
url = "https://docs.example.com/mcp"

[refine]

[council]

[gate]

[runs]

[disk]

[ui]

[hooks]

[durability]

[durability.replica.s3]
bucket = "lg"

[durability.ownership]
url = "https://zerg.example.com/fleet/ownership"
host = "lg-mark"

[[camel.route]]
id = "inbox"
from = "direct:inbox"
to = ["san-mateo:github?path=/user/repos"]

[camel.route.reply]

[[camel.route]]
id = "lookup"
from = "direct:lookup"
to = ["san-mateo:github?path=/user"]

[camel.route.tool]
description = "Looks a thing up."
"#;

/// Writes `value` at `path` of `table`. A list of tables gets it in each
/// entry that holds the last table of the path.
fn write(table: &mut toml::Table, path: &[&str], value: &toml::Value) -> usize {
    let (key, rest) = path.split_first().expect("a path has a key");
    if rest.is_empty() {
        table.insert((*key).to_owned(), value.clone());
        return 1;
    }
    match table.get_mut(*key) {
        Some(toml::Value::Table(inner)) => write(inner, rest, value),
        Some(toml::Value::Array(entries)) => entries
            .iter_mut()
            .filter_map(toml::Value::as_table_mut)
            .filter(|entry| rest.len() == 1 || entry.contains_key(rest[0]))
            .map(|entry| write(entry, rest, value))
            .sum(),
        _ => 0,
    }
}

#[test]
fn each_default_and_choice_names_a_key_of_the_schema() {
    let mut schema = schemars::schema_for!(Raw).to_value();
    for (path, value) in defaults().into_iter().chain(choices()) {
        assert!(
            set(&mut schema, path, "default", value),
            "lg.toml has no key {}",
            path.join(".")
        );
    }
}

#[test]
fn each_default_is_the_value_that_the_parse_fills() {
    let bare: toml::Table = SECTIONS.parse().expect("the sections parse");
    let mut full = bare.clone();
    for (path, value) in defaults() {
        let value: toml::Value = serde_json::from_value(value).expect("a default is a TOML value");
        assert!(
            write(&mut full, path, &value) > 0,
            "no section of the test holds {}",
            path.join(".")
        );
    }
    let bare = Config::parse(&toml::to_string(&bare).expect("TOML")).expect("bare parses");
    let full = Config::parse(&toml::to_string(&full).expect("TOML")).expect("full parses");
    assert_eq!(bare, full);
}

#[test]
fn the_schema_describes_the_sections_and_their_keys() {
    let schema = config_schema();
    let memory = &schema["$defs"]["RawMemory"]["properties"]["enabled"];
    assert_eq!(memory["default"], json!(true));
    assert!(
        memory["description"]
            .as_str()
            .is_some_and(|text| !text.is_empty())
    );
    assert_eq!(
        schema["$defs"]["RawSandbox"]["properties"]["backend"]["enum"],
        json!(["process", "firecracker", "host"])
    );
    let effect = &schema["$defs"]["RawMcpServer"]["properties"]["effect"];
    assert_eq!(effect["default"], json!("external"));
    assert_eq!(
        effect["enum"],
        json!(["read_only", "internal", "write", "external"])
    );
    // The owner is `$USER` by default. So the schema requires no key
    // (issue 123).
    assert_eq!(schema.get("required"), None);
    assert_eq!(schema["additionalProperties"], json!(false));
}

/// The schema names `[durability]` and its keys. It has no `[fleet]`, so
/// an editor does not suggest the old name.
#[test]
fn the_schema_names_durability_and_not_fleet() {
    let schema = config_schema();
    let top = &schema["properties"];
    assert_eq!(
        top["durability"]["anyOf"][0]["$ref"],
        json!("#/$defs/RawDurability")
    );
    assert_eq!(top.get("fleet"), None, "the old name is in the schema");
    let keys = |name: &str| -> BTreeSet<String> {
        schema["$defs"][name]["properties"]
            .as_object()
            .map(|map| map.keys().cloned().collect())
            .unwrap_or_default()
    };
    let names = |names: &[&str]| -> BTreeSet<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    };
    let durability = [
        "ownership",
        "replica",
        "restore_missing",
        "root",
        "rpo_secs",
    ];
    let replica = ["path", "prefix", "s3"];
    let ownership = ["host", "lease_secs", "token_env", "url"];
    assert_eq!(keys("RawDurability"), names(&durability));
    assert_eq!(keys("RawReplica"), names(&replica));
    assert_eq!(keys("RawOwnership"), names(&ownership));
}

/// The schema requires only the id of an MCP server. The parse fills
/// `effect` (issue 170).
#[test]
fn the_schema_requires_only_the_id_of_an_mcp_server() {
    let schema = config_schema();
    assert_eq!(schema["$defs"]["RawMcpServer"]["required"], json!(["id"]));
}

/// Each object of the schema: the root, then each definition.
fn objects(schema: &Value) -> Vec<(String, &Value)> {
    let mut all = vec![("lg.toml".to_owned(), schema)];
    if let Some(defs) = schema["$defs"].as_object() {
        all.extend(defs.iter().map(|(name, def)| (name.clone(), def)));
    }
    all
}

/// A key with a default may be absent. So it is never required.
#[test]
fn no_required_key_has_a_default() {
    let schema = config_schema();
    let mut wrong = Vec::new();
    for (name, object) in objects(&schema) {
        let required = object["required"].as_array().into_iter().flatten();
        for key in required.filter_map(Value::as_str) {
            if object["properties"][key].get("default").is_some() {
                wrong.push(format!("{name}.{key}"));
            }
        }
    }
    assert!(wrong.is_empty(), "required keys with a default: {wrong:?}");
}

/// The sections that [`SECTIONS`] cannot hold beside its own, such as a
/// Firecracker sandbox and a remote San Mateo, and the sections that it
/// leaves out. Each has its required keys.
const MORE_SECTIONS: &str = r#"
owner = "mark"

[chat_relay]
url = "https://zerg.example.com/chat/v1"
bearer_env = "LG_CHAT_TOKEN"

[hooks]
owner_token_env = "LG_OWNER_TOKEN"

[memory.embeddings]
url = "https://api.example.com/v1"
model = "embed"
dimensions = 8

[sandbox]
backend = "firecracker"

[sandbox.firecracker]
firecracker = "/usr/bin/firecracker"
jailer = "/usr/bin/jailer"
kernel = "/var/lib/lg/vmlinux"
rootfs = "/var/lib/lg/rootfs.ext4"
uid = 1000
gid = 1000

[san_mateo.remote]
url = "https://zerg.example.com/sm"
bearer_env = "LG_SAN_MATEO_TOKEN"

[[san_mateo.integration]]
key = "github"
provider = "github"

[[projects.project]]
name = "littleguy"
integration = "github"
repo = "autumn-foundation/littleguy"

[telemetry]
endpoint = "https://zerg.example.com/otlp"
"#;

/// A walk of a config against the schema.
#[derive(Default)]
struct Walk {
    /// Each required key that the config does not hold, as a path.
    missing: Vec<String>,
    /// Each definition that the walk gets to.
    reached: BTreeSet<String>,
}

impl Walk {
    /// Walks `config` from the root of `schema`.
    fn of(schema: &Value, config: &str) -> Self {
        let table: toml::Table = config.parse().expect("TOML");
        let value = serde_json::to_value(table).expect("JSON");
        let mut walk = Self::default();
        walk.visit(schema, schema, &value, "lg.toml");
        walk
    }

    /// Walks `value` against the schema `node`.
    ///
    /// An optional section is an `anyOf` of the section and `null`. A
    /// section in the config is never `null`, so the walk skips that
    /// branch. A key with no schema is a fault too.
    fn visit(&mut self, root: &Value, node: &Value, value: &Value, path: &str) {
        let name = node
            .get("$ref")
            .and_then(Value::as_str)
            .and_then(|target| target.strip_prefix("#/$defs/"));
        let node = name.map_or(node, |name| {
            self.reached.insert(name.to_owned());
            &root["$defs"][name]
        });
        if node.is_null() {
            self.missing.push(format!("{path} has no schema"));
            return;
        }
        if let Some(branches) = node["anyOf"].as_array() {
            let best = branches
                .iter()
                .filter(|branch| value.is_null() || branch["type"] != "null")
                .map(|branch| {
                    let mut walk = Self::default();
                    walk.visit(root, branch, value, path);
                    walk
                })
                .min_by_key(|walk| walk.missing.len());
            if let Some(best) = best {
                self.missing.extend(best.missing);
                self.reached.extend(best.reached);
            }
            return;
        }
        match value {
            Value::Array(entries) => {
                for (index, entry) in entries.iter().enumerate() {
                    self.visit(root, &node["items"], entry, &format!("{path}[{index}]"));
                }
            }
            Value::Object(table) => {
                let required = node["required"].as_array().into_iter().flatten();
                for key in required.filter_map(Value::as_str) {
                    if !table.contains_key(key) {
                        self.missing.push(format!("{path}.{key}"));
                    }
                }
                for (key, inner) in table {
                    let property = &node["properties"][key];
                    self.visit(root, property, inner, &format!("{path}.{key}"));
                }
            }
            _ => {}
        }
    }
}

/// The walk looks inside an optional section, and inside a list of
/// tables.
#[test]
fn the_walk_finds_a_missing_key_in_an_optional_section() {
    let config = r#"
owner = "mark"

[sandbox]

[[camel.route]]
id = "lookup"
from = "direct:lookup"
to = ["san-mateo:github?path=/user"]

[camel.route.tool]
"#;
    let walk = Walk::of(&config_schema(), config);
    assert_eq!(
        walk.missing,
        [
            "lg.toml.camel.route[0].tool.description",
            "lg.toml.sandbox.backend"
        ]
    );
}

/// The walk refuses a key that has no schema.
#[test]
fn the_walk_finds_a_key_with_no_schema() {
    let walk = Walk::of(&config_schema(), "owner = \"mark\"\nnot_a_key = 1\n");
    assert_eq!(walk.missing, ["lg.toml.not_a_key has no schema"]);
}

/// A config that the parse accepts holds each key that the schema
/// requires. Then a form that uses the schema accepts the config too.
#[test]
fn a_config_that_parses_holds_each_required_key() {
    let schema = config_schema();
    for config in [SECTIONS, MORE_SECTIONS] {
        Config::parse(config).expect("the sections parse");
        let missing = Walk::of(&schema, config).missing;
        assert!(
            missing.is_empty(),
            "required keys that the parse does not need: {missing:?}"
        );
    }
}

/// The test configs get to each definition with a required key. So the
/// check above sees each required key of the schema.
#[test]
fn the_test_configs_reach_each_definition_with_a_required_key() {
    let schema = config_schema();
    let mut reached = BTreeSet::new();
    for config in [SECTIONS, MORE_SECTIONS] {
        reached.extend(Walk::of(&schema, config).reached);
    }
    let defs = schema["$defs"].as_object().into_iter().flatten();
    let unreached: Vec<&String> = defs
        .filter(|(name, def)| def.get("required").is_some() && !reached.contains(*name))
        .map(|(name, _)| name)
        .collect();
    assert!(unreached.is_empty(), "no test config holds {unreached:?}");
}

/// Each key of every object in the schema has a description, so a page
/// that renders the schema can say what the key does.
#[test]
fn each_key_has_a_description() {
    let schema = config_schema();
    let mut missing = Vec::new();
    for (name, object) in objects(&schema) {
        let Some(properties) = object["properties"].as_object() else {
            continue;
        };
        for (key, property) in properties {
            if property["description"].as_str().is_none_or(str::is_empty) {
                missing.push(format!("{name}.{key}"));
            }
        }
    }
    assert!(missing.is_empty(), "keys with no description: {missing:?}");
}

/// The committed schema matches the config types. Run
/// `cargo xtask config-schema --write` to write it again.
#[test]
fn the_committed_schema_is_current() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(SCHEMA_FILE);
    let text = format!(
        "{}\n",
        serde_json::to_string_pretty(&config_schema()).expect("JSON")
    );
    if std::env::var_os("LG_WRITE_SCHEMA").is_some() {
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("the folder");
        std::fs::write(&path, &text).expect("the schema file");
        return;
    }
    let committed = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(
        committed == text,
        "{SCHEMA_FILE} is stale. Run `cargo xtask config-schema --write`."
    );
}
