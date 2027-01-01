use std::collections::BTreeSet;

use san_mateo::settings::Settings;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::{RemoteSanMateo, RemoteToken, SanMateoError};
use crate::config::{Config, ConfigError, SanMateoConfig, config_schema};

/// The `[san_mateo]` section of `section`, as JSON. The type of the
/// section can change, and the values must not.
fn shape(section: &SanMateoConfig) -> Value {
    json!({
        "remote": section.remote.as_ref().map(|r| [r.url.as_str(), r.token_var()]),
        "bind": section.bind.to_string(),
        "catalog": section.catalog,
        "integrations": section.integrations.iter().map(|i| json!([
            i.key,
            i.provider,
            i.client_id,
            i.client_secret_env,
            i.scopes,
            section.app_links.get(&i.key),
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
        .collect::<Vec<_>>()
        .join("\n")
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
        json!({
            "remote": ["https://zerg.example", "ZERG_GRANT_TOKEN"],
            "bind": "127.0.0.1:3003",
            "catalog": null,
            "integrations": [],
        }),
        local(Value::Null, &[]),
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
        local(
            Value::Null,
            &[&json!([
                "github",
                "github",
                "Iv1.0123456789abcdef",
                "LG_GITHUB_CLIENT_SECRET",
                ["repo"],
                null
            ])],
        ),
        json!({
            "remote": ["https://zerg.example", "ZERG_GRANT_TOKEN"],
            "bind": "127.0.0.1:3003",
            "catalog": null,
            "integrations": [],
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

/// The error text of `text`, a config with no owner.
fn refused(text: &str) -> String {
    Config::parse(&format!("owner = \"m\"\n{text}"))
        .unwrap_err()
        .to_string()
}

/// The error of the checks of `text`, a config with no owner.
fn error(text: &str) -> SanMateoError {
    match Config::parse(&format!("owner = \"m\"\n{text}")) {
        Err(ConfigError::SanMateo(error)) => error,
        other => panic!("{other:?}"),
    }
}

const REMOTE: &str =
    "[san_mateo]\nremote = { url = \"https://zerg.fly.dev/sm\", token_env = \"T\" }\n";

fn integration(key: &str, extra: &str) -> String {
    format!("[[san_mateo.integration]]\nkey = \"{key}\"\nprovider = \"p\"\n{extra}")
}

#[test]
fn an_absent_section_and_an_empty_one() {
    assert_eq!(Config::parse("owner = \"m\"").unwrap().san_mateo, None);
    assert_eq!(
        parsed("[san_mateo]\n"),
        json!({
            "remote": null,
            "bind": super::DEFAULT_SAN_MATEO_BIND,
            "catalog": null,
            "integrations": [],
        })
    );
}

/// San Mateo makes these checks. Each text names the key.
#[test]
fn san_mateo_refuses_a_bad_table_and_names_the_key() {
    let remote = |url: &str, var: &str| {
        format!("[san_mateo]\nremote = {{ url = \"{url}\", token_env = \"{var}\" }}\n")
    };
    let mut cases = vec![
        (integration("a b", ""), "san_mateo.integration.key"),
        (integration("", ""), "san_mateo.integration.key"),
        (
            format!("{}{}", integration("a", ""), integration("a", "")),
            "san_mateo.integration.key",
        ),
        (
            String::from("[[san_mateo.integration]]\nkey = \"a\"\nprovider = \" \"\n"),
            "san_mateo.integration.provider",
        ),
        (
            format!("{REMOTE}bind = \"127.0.0.1:3003\"\n"),
            "san_mateo.bind",
        ),
        (
            format!("{REMOTE}catalog = \"p.yaml\"\n"),
            "san_mateo.catalog",
        ),
        (
            format!("{REMOTE}{}", integration("a", "client_id = \"x\"\n")),
            "san_mateo.integration.client_id",
        ),
        (
            format!(
                "{REMOTE}{}",
                integration("a", "client_secret_env = \"X\"\n")
            ),
            "san_mateo.integration.client_secret_env",
        ),
        (
            remote("https://z/sm", "lower"),
            "san_mateo.remote.token_env",
        ),
    ];
    for var in ["lower", "1ABC", "A-B", ""] {
        let extra = format!("client_secret_env = \"{var}\"\n");
        cases.push((
            integration("a", &extra),
            "san_mateo.integration.client_secret_env",
        ));
    }
    for url in [
        "http://zerg.fly.dev/sm",
        "http://127.0.0.1:9/sm",
        "https://",
        "https://a@b/sm",
        "https://b/sm?x=1",
        "https://b/sm#x",
        "ftp://x",
    ] {
        cases.push((remote(url, "T"), "san_mateo.remote.url"));
    }
    for (text, key) in cases {
        let SanMateoError::Table(why) = error(&text) else {
            panic!("{text}");
        };
        assert!(why.starts_with(key), "{key}: {why}");
    }
}

/// lg makes these checks on its own. Each text names the key.
#[test]
fn lg_refuses_what_only_lg_checks_and_names_the_key() {
    let public = error("[san_mateo]\nbind = \"0.0.0.0:3003\"\n");
    assert!(matches!(public, SanMateoError::NotLoopback(_)));
    assert!(public.to_string().contains("san_mateo.bind"));
    let bind = refused("[san_mateo]\nbind = \"nope\"\n");
    assert!(bind.contains("`bind`"), "{bind}");

    for url in [
        r"https://z/s\\m",
        r#"https://z/s\"m"#,
        "https://z/s'm",
        "https://z/s m",
        r"https://z/s\nm",
    ] {
        let text = format!("[san_mateo]\nremote = {{ url = \"{url}\", token_env = \"T\" }}\n");
        let bad = error(&text);
        assert!(matches!(bad, SanMateoError::RemoteUrl(_)), "{url}: {bad}");
        assert!(bad.to_string().contains("san_mateo.remote.url"));
    }

    for link in [
        "http://github.com/apps/x",
        "https://github.com/apps/",
        "https://evil.example/apps/x",
        "https://github.com/apps/x/../y",
    ] {
        let bad = error(&integration("a", &format!("app_link = \"{link}\"\n")));
        assert!(matches!(bad, SanMateoError::AppLink(_)), "{link}: {bad}");
        assert!(bad.to_string().contains("san_mateo.integration.app_link"));
    }
    let number = refused(&integration("a", "app_link = 1\n"));
    assert!(
        number.contains("san_mateo.integration.app_link"),
        "{number}"
    );
    let link = "app_link = \"https://github.com/apps/x\"\n";
    let kept = error(&format!("{REMOTE}{}", integration("a", link)));
    assert_eq!(kept, SanMateoError::RemoteAppLink);
    assert!(kept.to_string().contains("san_mateo.integration.app_link"));
}

/// The switch of the grant that lg mints (issue 538).
#[test]
fn require_purpose_is_off_by_default_and_local_only() {
    for (text, on) in [
        ("[san_mateo]\n", false),
        ("[san_mateo]\nrequire_purpose = false\n", false),
        ("[san_mateo]\nrequire_purpose = true\n", true),
    ] {
        let config = Config::parse(&format!("owner = \"m\"\n{text}")).unwrap();
        assert_eq!(config.san_mateo.unwrap().require_purpose, on, "{text}");
    }
    let text = refused("[san_mateo]\nrequire_purpose = \"yes\"\n");
    assert!(text.contains("san_mateo.require_purpose"), "{text}");
    let remote = error(&format!("{REMOTE}require_purpose = true\n"));
    assert_eq!(remote, SanMateoError::RemotePurpose);
    assert!(remote.to_string().contains("san_mateo.require_purpose"));
    let off = format!("owner = \"m\"\n{REMOTE}require_purpose = false\n");
    assert!(Config::parse(&off).is_ok());
}

/// lg refuses a key of the shared table that it does not use.
#[test]
fn a_key_that_lg_does_not_use_is_refused_by_name() {
    let environment = error("[san_mateo]\nenvironment = \"prod\"\n").to_string();
    assert!(
        environment.contains("san_mateo.environment"),
        "{environment}"
    );
    let issuer = error(
        "[[san_mateo.trusted_issuer]]\nissuer = \"https://acme.okta.com\"\n\
         jwks_uri = \"https://acme.okta.com/keys\"\nmcp_scopes = [\"environment:mcp\"]\n",
    )
    .to_string();
    assert!(issuer.contains("san_mateo.trusted_issuer"), "{issuer}");
    let unknown = refused("[san_mateo]\nnope = 1\n");
    assert!(unknown.contains("unknown field `nope`"), "{unknown}");
}

#[test]
fn the_remote_takes_either_name_of_the_token_variable_and_not_both() {
    let remote = |keys: &str| {
        format!("[san_mateo]\nremote = {{ url = \"https://zerg.fly.dev/sm\", {keys} }}\n")
    };
    let var = || String::from("T");
    for (key, token, is_grant) in [
        ("token_env", RemoteToken::Grant(var()), true),
        ("bearer_env", RemoteToken::Bearer(var()), false),
    ] {
        let text = format!("owner = \"m\"\n{}", remote(&format!("{key} = \"T\"")));
        let section = Config::parse(&text).unwrap().san_mateo.unwrap();
        let remote = section.remote.unwrap();
        assert_eq!(remote.is_grant(), is_grant, "{key}");
        assert_eq!(
            remote,
            RemoteSanMateo {
                url: String::from("https://zerg.fly.dev/sm"),
                token,
            },
            "{key}"
        );
    }
    let both = refused(&remote("bearer_env = \"T\", token_env = \"T\""));
    assert!(
        both.contains("san_mateo.remote has both token_env and bearer_env"),
        "{both}"
    );
    let neither = Config::parse(
        "owner = \"m\"\n[san_mateo]\nremote = { url = \"https://zerg.fly.dev/sm\" }\n",
    );
    assert!(neither.unwrap_err().to_string().contains("token_env"));
}

/// lg took scopes beside a remote and did not use them. Such an agent
/// still starts, and the daemon tells the owner.
#[test]
fn scopes_beside_a_remote_leave_a_note() {
    let text = format!(
        "owner = \"m\"\n{REMOTE}{}",
        integration("github", "scopes = [\"repo\"]\n")
    );
    let config = Config::parse(&text).unwrap();
    assert_eq!(
        config.san_mateo.unwrap().integrations[0].scopes,
        Vec::<String>::new()
    );
    assert_eq!(config.retired.len(), 1);
    assert!(
        config.retired[0].contains("san_mateo.integration.scopes of `github`"),
        "{:?}",
        config.retired
    );
    let local = Config::parse(&format!(
        "owner = \"m\"\n{}",
        integration("github", "scopes = [\"repo\"]\n")
    ))
    .unwrap();
    assert_eq!(local.san_mateo.unwrap().integrations[0].scopes, ["repo"]);
    assert_eq!(local.retired, Vec::<String>::new());
}

/// The keys that `T` reads, from the text of its unknown field error.
fn keys_of<T: DeserializeOwned>(wrap: impl Fn(&str) -> String) -> BTreeSet<String> {
    let text = match toml::from_str::<T>(&wrap("zz = 1")) {
        Err(error) => error.message().to_owned(),
        Ok(_) => panic!("the table takes an unknown key"),
    };
    let (_, expected) = text.split_once("expected").unwrap();
    expected
        .split('`')
        .skip(1)
        .step_by(2)
        .map(str::to_owned)
        .collect()
}

/// The keys of a definition of the config schema.
fn schema_keys(definition: &str) -> BTreeSet<String> {
    let schema = config_schema();
    let properties = schema["$defs"][definition]["properties"].as_object();
    properties.unwrap().keys().cloned().collect()
}

fn set(keys: &[&str]) -> BTreeSet<String> {
    keys.iter().map(|key| (*key).to_owned()).collect()
}

/// The schema types mirror the shared table. A San Mateo release with a
/// new key fails this test. Then add the key to the mirror, or refuse it
/// in `refuse_unused`.
#[test]
fn the_schema_mirrors_the_shared_table() {
    let mut table = keys_of::<Settings>(str::to_owned);
    for refused in ["environment", "trusted_issuer"] {
        assert!(table.remove(refused), "{refused}");
    }
    assert!(
        table.insert(String::from("require_purpose")),
        "San Mateo has require_purpose now: take it from there"
    );
    assert_eq!(schema_keys("RawSanMateo"), table);

    // The text of San Mateo names no alias, and `bearer_env` is one.
    let mut remote = keys_of::<Settings>(|key| format!("[remote]\n{key}"));
    remote.insert(String::from("bearer_env"));
    assert_eq!(schema_keys("RawRemote"), remote);

    // San Mateo has no `app_link` yet (san-mateo issue 130).
    let mut integration = keys_of::<Settings>(|key| format!("[[integration]]\n{key}"));
    assert!(
        integration.insert(String::from("app_link")),
        "San Mateo has app_link now: take it from there"
    );
    assert_eq!(schema_keys("RawIntegration"), integration);
}

/// zerg reads these definitions by name for its config form and for
/// `release_has` (zerg ADR 0014). It reads `RawRemote.token_env` as "this lg
/// calls through a grant".
#[test]
fn the_schema_keeps_each_field_that_zerg_reads() {
    assert_eq!(
        schema_keys("RawSanMateo"),
        set(&[
            "bind",
            "catalog",
            "integration",
            "remote",
            "require_purpose"
        ])
    );
    assert_eq!(
        schema_keys("RawRemote"),
        set(&["bearer_env", "token_env", "url"])
    );
    assert_eq!(
        schema_keys("RawIntegration"),
        set(&[
            "app_link",
            "client_id",
            "client_secret_env",
            "key",
            "provider",
            "scopes"
        ])
    );
}

#[test]
fn a_toml_document_becomes_json() {
    assert_eq!(
        super::toml_as_json(
            "text = \"a\"\nwhole = 1\nhalf = 0.5\non = true\nday = 1979-05-27\nlist = [1, \"b\"]\n\
             [table]\nkey = \"v\"\n"
        )
        .unwrap(),
        json!({
            "text": "a",
            "whole": 1,
            "half": 0.5,
            "on": true,
            "day": "1979-05-27",
            "list": [1, "b"],
            "table": {"key": "v"},
        })
    );
    assert!(super::toml_as_json("a: 1").is_err());
}
