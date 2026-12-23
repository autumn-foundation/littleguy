use serde_json::{Value, json};

use crate::config::{Config, SanMateoConfig};

/// The `[san_mateo]` section of `section`, as JSON. The type of the
/// section can change, and the values must not.
fn shape(section: &SanMateoConfig) -> Value {
    json!({
        "remote": section.remote.as_ref().map(|r| [&r.url, &r.bearer_env]),
        "bind": section.bind.to_string(),
        "catalog": section.catalog,
        "integrations": section.integrations.iter().map(|i| json!([
            i.key,
            i.provider,
            i.client_id,
            i.client_secret_env,
            i.scopes,
            i.app_link,
        ])).collect::<Vec<_>>(),
    })
}

/// The shape of `text`, a config with no owner.
fn parsed(text: &str) -> Value {
    let config = Config::parse(&format!("owner = \"m\"\n{text}")).unwrap();
    shape(&config.san_mateo.unwrap())
}

/// The `[san_mateo]` table of each TOML block in `markdown`.
fn blocks(markdown: &str) -> Vec<String> {
    markdown
        .split("```toml\n")
        .skip(1)
        .filter_map(|rest| {
            let block = rest.split("```").next()?;
            let table: toml::Table = toml::from_str(block).ok()?;
            let section = table.get("san_mateo")?.clone();
            let only = toml::Table::from_iter([(String::from("san_mateo"), section)]);
            toml::to_string(&only).ok()
        })
        .collect()
}

/// `lg.toml.example` with each `# ` line on. A `##` line is prose.
fn example() -> String {
    include_str!("../../../../../lg.toml.example")
        .lines()
        .skip_while(|line| *line != "# [san_mateo]")
        .take_while(|line| *line != "# [google]")
        .filter_map(|line| line.strip_prefix("# "))
        .map(|line| format!("{line}\n"))
        .collect()
}

const GMAIL: &str = "https://www.googleapis.com/auth/gmail.modify";
const EVENTS: &str = "https://www.googleapis.com/auth/calendar.events";

/// Issue 537: each documented table gives what the parser of lg gave
/// before the shared table. These values come from a run of that parser.
#[test]
fn each_documented_table_parses_as_before() {
    let google = json!([
        "google",
        "google",
        "1234.apps.googleusercontent.com",
        "LG_GOOGLE_CLIENT_SECRET",
        [GMAIL, EVENTS],
        null
    ]);
    let github = json!([
        "github",
        "github",
        "Iv1.0123456789abcdef",
        "LG_GITHUB_CLIENT_SECRET",
        [],
        null
    ]);
    let local = |catalog: Value, integrations: &[&Value]| {
        json!({
            "remote": null,
            "bind": "127.0.0.1:3003",
            "catalog": catalog,
            "integrations": integrations,
        })
    };
    let readme: Vec<Value> = blocks(include_str!("../../../../../README.md"))
        .iter()
        .map(|text| parsed(text))
        .collect();
    let expected = [
        local(Value::Null, &[&google]),
        local(json!("/etc/littleguy/providers.yaml"), &[]),
        local(
            Value::Null,
            &[&json!(["airtable", "airtable-pat", null, null, [], null])],
        ),
        local(Value::Null, &[&google]),
        local(Value::Null, &[&github]),
        local(
            Value::Null,
            &[&json!(["littleguy-pr", "github-pat", null, null, [], null])],
        ),
        local(
            Value::Null,
            &[&json!([
                "littleguy-pr",
                "github-app",
                "123456",
                "LG_PR_APP_KEY",
                [],
                "https://github.com/apps/my-littleguy"
            ])],
        ),
        json!({
            "remote": ["https://zerg.example/sm", "ZERG_MCP_TOKEN"],
            "bind": "127.0.0.1:3003",
            "catalog": null,
            "integrations": [["github", "github", null, null, [], null]],
        }),
    ];
    assert_eq!(readme, expected);
    assert_eq!(
        parsed(&example()),
        local(
            json!("/home/mark/.config/littleguy/providers.yaml"),
            &[&google, &github]
        )
    );
}

/// Issue 537: the tables of the tests, with a remote and a GitHub App,
/// also parse as before.
#[test]
fn a_remote_and_a_github_app_parse_as_before() {
    assert_eq!(
        parsed(
            "[san_mateo]\nremote = { url = \"https://zerg.fly.dev/sm/\", \
             bearer_env = \"ZERG_MCP_TOKEN\" }\n\
             [[san_mateo.integration]]\nkey = \"github\"\nprovider = \"github\"\n"
        ),
        json!({
            "remote": ["https://zerg.fly.dev/sm", "ZERG_MCP_TOKEN"],
            "bind": "127.0.0.1:3003",
            "catalog": null,
            "integrations": [["github", "github", null, null, [], null]],
        })
    );
    assert_eq!(
        parsed(
            "[san_mateo]\nbind = \"[::1]:4000\"\n\
             [[san_mateo.integration]]\nkey = \"pr\"\nprovider = \"github-app\"\n\
             client_id = \"123\"\nclient_secret_env = \"LG_APP_KEY\"\n\
             app_link = \"https://github.com/apps/lg-patches/\"\n\
             [[san_mateo.integration]]\nkey = \"gh.work\"\nprovider = \"github\"\n\
             client_id = \"\"\nscopes = [\"repo\"]\n"
        ),
        json!({
            "remote": null,
            "bind": "[::1]:4000",
            "catalog": null,
            "integrations": [
                ["pr", "github-app", "123", "LG_APP_KEY", [],
                 "https://github.com/apps/lg-patches"],
                ["gh.work", "github", null, null, ["repo"], null],
            ],
        })
    );
}
