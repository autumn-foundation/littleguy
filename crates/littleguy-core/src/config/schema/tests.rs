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

/// Each key of every object in the schema has a description, so a page
/// that renders the schema can say what the key does.
#[test]
fn each_key_has_a_description() {
    let schema = config_schema();
    let mut objects = vec![("lg.toml".to_owned(), &schema)];
    if let Some(defs) = schema["$defs"].as_object() {
        objects.extend(defs.iter().map(|(name, def)| (name.clone(), def)));
    }
    let mut missing = Vec::new();
    for (name, object) in objects {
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
