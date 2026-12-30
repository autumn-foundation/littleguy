#[cfg(unix)]
use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;

use super::cli::KeysCommand;
use super::*;

/// A base64 key of 32 bytes of `byte`.
fn key(byte: u8) -> String {
    STANDARD.encode([byte; 32])
}

/// An environment of `pairs` only.
fn env(pairs: &[(&str, &str)]) -> Env {
    let pairs: Vec<(String, String)> = pairs
        .iter()
        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
        .collect();
    Arc::new(move |name: &str| {
        pairs
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, value)| value.clone())
    })
}

/// A database path in a new folder.
fn db() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lg.db");
    (dir, db)
}

/// Runs `command` with `input` on standard input.
fn run(command: KeysCommand, db: &Path, env: &Env, input: &str) -> Result<String> {
    command.run(&Store::beside(db), None, env, input.as_bytes())
}

fn set(db: &Path, env: &Env, name: &str, value: &str) {
    run(
        KeysCommand::Set {
            name: name.to_owned(),
        },
        db,
        env,
        value,
    )
    .unwrap();
}

#[cfg(feature = "self-debug")]
#[test]
fn the_summary_reports_search_key_presence_without_the_name_or_value() {
    let (_dir, db) = db();
    let config = littleguy_core::Config::parse("owner = \"mark\"").unwrap();
    let name = crate::tools::SEARCH_KEY_ENV;
    let check = |vars, expected: bool| {
        let keys = HouseKeys::load(&db, vars).unwrap();
        let boot = crate::config_view::Boot::this_process();
        let view = crate::config_view::summary(&config, boot, None, &keys);
        assert_eq!(view["tools"]["web_search_key_set"], expected);
        let text = view.to_string();
        assert!(!text.contains(name));
        assert!(!text.contains("search-fixture"));
    };
    check(env(&[]), false);
    check(env(&[(name, "")]), false);
    check(env(&[(name, "  ")]), false);
    check(env(&[(name, "search-fixture")]), true);
    let ring = env(&[(KEY_VAR, &key(7))]);
    set(&db, &ring, name, "search-fixture");
    check(ring, true);
}

#[test]
fn with_no_file_each_secret_comes_from_the_environment() {
    let (_dir, db) = db();
    let keys = HouseKeys::load(&db, env(&[("LG_BRAVE_API_KEY", "brave")])).unwrap();
    assert_eq!(keys.get("LG_BRAVE_API_KEY").as_deref(), Some("brave"));
    assert_eq!(keys.get("ANTHROPIC_API_KEY"), None);
    assert_eq!(keys.sealed_names(), [] as [&str; 0]);
    assert!(!path_for(&db).exists(), "a load writes no file");
}

#[test]
fn a_sealed_key_opens_and_wins_over_the_environment() {
    let (_dir, db) = db();
    let ring_env = env(&[(KEY_VAR, &key(7))]);
    set(&db, &ring_env, "ANTHROPIC_API_KEY", "sk-sealed\n");
    let text = std::fs::read_to_string(path_for(&db)).unwrap();
    assert!(!text.contains("sk-sealed"), "the file holds no plaintext");
    assert!(text.contains("sm1.k1."), "{text}");

    let both = env(&[
        (KEY_VAR, &key(7)),
        ("ANTHROPIC_API_KEY", "sk-old-env"),
        ("LG_BRAVE_API_KEY", "brave"),
    ]);
    let keys = HouseKeys::load(&db, both).unwrap();
    assert_eq!(keys.get("ANTHROPIC_API_KEY").as_deref(), Some("sk-sealed"));
    assert_eq!(keys.get("LG_BRAVE_API_KEY").as_deref(), Some("brave"));
    assert_eq!(keys.shadowed(), ["ANTHROPIC_API_KEY"]);
    let shown = format!("{keys:?}");
    assert!(shown.contains("ANTHROPIC_API_KEY"), "{shown}");
    assert!(!shown.contains("sk-sealed"), "{shown}");

    let lookup = Arc::new(keys).lookup();
    assert_eq!(lookup("ANTHROPIC_API_KEY").as_deref(), Some("sk-sealed"));
}

#[cfg(unix)]
#[test]
fn the_file_is_private_to_the_owner() {
    let (_dir, db) = db();
    set(&db, &env(&[(KEY_VAR, &key(7))]), "LG_BRAVE_API_KEY", "b");
    let mode = std::fs::metadata(path_for(&db))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
}

#[test]
fn sealed_keys_without_the_bootstrap_key_fail_the_start() {
    let (_dir, db) = db();
    set(&db, &env(&[(KEY_VAR, &key(7))]), "LG_BRAVE_API_KEY", "b");
    let error = HouseKeys::load(&db, env(&[("LG_BRAVE_API_KEY", "b")])).unwrap_err();
    assert!(format!("{error:#}").contains(KEY_VAR), "{error:#}");
}

#[test]
fn a_wrong_key_fails_the_start_and_names_the_key() {
    let (_dir, db) = db();
    set(&db, &env(&[(KEY_VAR, &key(7))]), "LG_BRAVE_API_KEY", "b");
    let error = HouseKeys::load(&db, env(&[(KEY_VAR, &key(8))])).unwrap_err();
    let text = format!("{error:#}");
    assert!(
        text.contains("LG_BRAVE_API_KEY") && text.contains("`k1`"),
        "{text}"
    );
}

#[test]
fn a_value_moved_to_another_name_does_not_open() {
    let (_dir, db) = db();
    let ring_env = env(&[(KEY_VAR, &key(7))]);
    set(&db, &ring_env, "OPENAI_API_KEY", "sk-openai");
    let path = path_for(&db);
    let mut doc: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let blob = doc["keys"]["OPENAI_API_KEY"].clone();
    doc["keys"]["LG_BRAVE_API_KEY"] = blob;
    std::fs::write(&path, doc.to_string()).unwrap();
    let error = HouseKeys::load(&db, ring_env).unwrap_err();
    assert!(
        format!("{error:#}").contains("LG_BRAVE_API_KEY"),
        "{error:#}"
    );
}

#[test]
fn rotation_opens_by_the_key_id_in_each_value() {
    let (_dir, db) = db();
    let old = env(&[(KEY_VAR, &key(1))]);
    set(&db, &old, "ANTHROPIC_API_KEY", "sk-a");
    set(&db, &old, "LG_BRAVE_API_KEY", "brave");

    // The new key without the retired one does not open the old values.
    let new_only = env(&[(KEY_VAR, &key(2)), (KEY_ID_VAR, "k2")]);
    assert!(HouseKeys::load(&db, Arc::clone(&new_only)).is_err());

    let retired = format!("k1={}", key(1));
    let rotating = env(&[
        (KEY_VAR, &key(2)),
        (KEY_ID_VAR, "k2"),
        (RETIRED_VAR, &retired),
    ]);
    // Both open while the rotation runs, before any reseal.
    let keys = HouseKeys::load(&db, Arc::clone(&rotating)).unwrap();
    assert_eq!(keys.get("ANTHROPIC_API_KEY").as_deref(), Some("sk-a"));
    // A new key goes under the active key.
    set(&db, &rotating, "OPENAI_API_KEY", "sk-o");
    let out = run(KeysCommand::Reseal, &db, &rotating, "").unwrap();
    assert!(
        out.contains("ANTHROPIC_API_KEY") && out.contains("LG_BRAVE_API_KEY"),
        "{out}"
    );
    assert!(
        !out.contains("OPENAI_API_KEY"),
        "a key under k2 stays: {out}"
    );
    let again = run(KeysCommand::Reseal, &db, &rotating, "").unwrap();
    assert!(again.contains("already"), "{again}");

    let list = run(KeysCommand::List, &db, &new_only, "").unwrap();
    assert_eq!(
        list,
        "ANTHROPIC_API_KEY\tk2\nLG_BRAVE_API_KEY\tk2\nOPENAI_API_KEY\tk2"
    );
    // The retired key can go now.
    let keys = HouseKeys::load(&db, new_only).unwrap();
    assert_eq!(keys.get("LG_BRAVE_API_KEY").as_deref(), Some("brave"));
    assert_eq!(keys.get("OPENAI_API_KEY").as_deref(), Some("sk-o"));
}

#[test]
fn a_failed_reseal_changes_no_key() {
    let (_dir, db) = db();
    set(&db, &env(&[(KEY_VAR, &key(1))]), "LG_BRAVE_API_KEY", "b");
    let before = std::fs::read_to_string(path_for(&db)).unwrap();
    let new_only = env(&[(KEY_VAR, &key(2)), (KEY_ID_VAR, "k2")]);
    assert!(run(KeysCommand::Reseal, &db, &new_only, "").is_err());
    assert_eq!(std::fs::read_to_string(path_for(&db)).unwrap(), before);
}

#[cfg(feature = "patches")]
#[test]
fn patch_scans_include_each_retired_key_without_its_id() {
    let retired = format!(" k1 = {} , k2={}, ", key(1), key(2));
    let keys = HouseKeys::env_only(env(&[(KEY_VAR, &key(3)), (RETIRED_VAR, &retired)]));
    let config = littleguy_core::Config::parse("owner = \"mark\"").unwrap();
    let mut secrets = values(&keys, &config);
    secrets.sort();
    let mut expected = [key(1), key(2), key(3)];
    expected.sort();
    assert_eq!(secrets, expected);
}

#[test]
fn the_ring_errors_never_show_a_key() {
    let short = STANDARD.encode([9_u8; 16]);
    for (pairs, needle) in [
        (vec![(KEY_VAR, short.as_str())], KEY_VAR),
        (vec![(KEY_VAR, "not base64 !")], KEY_VAR),
        (vec![(KEY_VAR, "QUFB"), (KEY_ID_VAR, "bad id")], KEY_VAR),
    ] {
        let error = ring(env(&pairs).as_ref()).unwrap_err();
        let text = format!("{error:#}");
        assert!(text.contains(needle), "{text}");
        assert!(!text.contains(&short), "{text}");
    }
    let good = key(3);
    let retired_bad = format!("k0={short}");
    let error = ring(env(&[(KEY_VAR, &good), (RETIRED_VAR, &retired_bad)]).as_ref()).unwrap_err();
    let text = format!("{error:#}");
    assert!(text.contains("`k0`") && !text.contains(&short), "{text}");
    let error = ring(env(&[(KEY_VAR, &good), (RETIRED_VAR, "k0")]).as_ref()).unwrap_err();
    assert!(format!("{error:#}").contains("id=base64"));
    let twice = format!("k1={good}");
    assert!(ring(env(&[(KEY_VAR, &good), (RETIRED_VAR, &twice)]).as_ref()).is_err());
    assert!(ring(env(&[]).as_ref()).unwrap().is_none());
    assert!(ring(env(&[(KEY_VAR, "  ")]).as_ref()).unwrap().is_none());
    let rotating = ring(
        env(&[
            (KEY_VAR, &good),
            (KEY_ID_VAR, "k2"),
            (
                RETIRED_VAR,
                " k1=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=, ",
            ),
        ])
        .as_ref(),
    )
    .unwrap()
    .unwrap();
    assert_eq!(rotating.active_key_id(), "k2");
}

#[test]
fn set_reads_standard_input_and_takes_only_variable_names() {
    let (_dir, db) = db();
    let ring_env = env(&[(KEY_VAR, &key(7))]);
    set(&db, &ring_env, "LG_BRAVE_API_KEY", "  spaced value \r\n");
    let keys = HouseKeys::load(&db, Arc::clone(&ring_env)).unwrap();
    assert_eq!(
        keys.get("LG_BRAVE_API_KEY").as_deref(),
        Some("  spaced value ")
    );

    let set_of = |name: &str, input: &str| {
        run(
            KeysCommand::Set {
                name: name.to_owned(),
            },
            &db,
            &ring_env,
            input,
        )
    };
    assert!(format!("{:#}", set_of("LG_BRAVE_API_KEY", "\n").unwrap_err()).contains("empty"));
    for bad in [KEY_VAR, KEY_ID_VAR, RETIRED_VAR, "lower", "1X", ""] {
        assert!(set_of(bad, "v").is_err(), "{bad}");
    }
    let no_ring = run(
        KeysCommand::Set {
            name: String::from("X"),
        },
        &db,
        &env(&[]),
        "v",
    )
    .unwrap_err();
    assert!(format!("{no_ring:#}").contains(KEY_VAR));
}

#[test]
fn list_and_remove_show_no_value() {
    let (_dir, db) = db();
    let ring_env = env(&[(KEY_VAR, &key(7))]);
    let empty = run(KeysCommand::List, &db, &env(&[]), "").unwrap();
    assert!(empty.starts_with("no sealed keys"), "{empty}");
    set(&db, &ring_env, "DISCORD_BOT_TOKEN", "discord-secret");
    // Listing needs no ring.
    let list = run(KeysCommand::List, &db, &env(&[]), "").unwrap();
    assert_eq!(list, "DISCORD_BOT_TOKEN\tk1");
    let remove = |name: &str| {
        run(
            KeysCommand::Remove {
                name: name.to_owned(),
            },
            &db,
            &env(&[]),
            "",
        )
    };
    assert!(remove("DISCORD_BOT_TOKEN").unwrap().contains("removed"));
    assert!(remove("DISCORD_BOT_TOKEN").is_err());
    // An empty file needs no ring at start.
    let keys = HouseKeys::load(&db, env(&[])).unwrap();
    assert_eq!(keys.sealed_names(), [] as [&str; 0]);
}

#[test]
fn import_seals_the_known_keys_and_the_config_names() {
    let (_dir, db) = db();
    let config = littleguy_core::Config::parse(
        r#"
owner = "mark"

[hooks]
token_env = "LG_TEST_HOOK_TOKEN"
"#,
    )
    .unwrap();
    let shell = env(&[
        (KEY_VAR, &key(7)),
        ("ANTHROPIC_API_KEY", "sk-a"),
        ("LG_BRAVE_API_KEY", "brave"),
        ("LG_TEST_HOOK_TOKEN", "hook"),
        ("PATH", "/bin"),
    ]);
    let out = KeysCommand::Import { names: Vec::new() }
        .run(&Store::beside(&db), Some(&config), &shell, &b""[..])
        .unwrap();
    assert!(out.contains("Remove each one"), "{out}");
    let list = run(KeysCommand::List, &db, &shell, "").unwrap();
    assert_eq!(
        list,
        "ANTHROPIC_API_KEY\tk1\nLG_BRAVE_API_KEY\tk1\nLG_TEST_HOOK_TOKEN\tk1"
    );
    // The daemon reads them with an empty environment beside the ring.
    let keys = HouseKeys::load(&db, env(&[(KEY_VAR, &key(7))])).unwrap();
    assert_eq!(keys.get("LG_TEST_HOOK_TOKEN").as_deref(), Some("hook"));
    assert_eq!(keys.get("PATH"), None, "PATH is not a house key");
}

/// `lg keys import` seals fewer names than the config has secrets: the
/// bucket keys and the bearer of the collector come from the environment
/// only. No name is only on the import list, because the scan of a patch
/// and the host backend read the whole list.
#[test]
fn each_name_of_an_import_is_on_the_whole_list_of_secrets() {
    let config = littleguy_core::Config::parse(
        r#"
owner = "mark"

[hooks]
token_env = "HOOK"
owner_token_env = "HOOK_OWNER"

[chat_relay]
url = "https://zerg.example/chat/v1"
bearer_env = "RELAY"

[durability.replica.s3]
bucket = "b"
access_key_id_env = "BUCKET_ID"
secret_access_key_env = "BUCKET_SECRET"

[durability.ownership]
url = "https://zerg.example/fleet/ownership"
host = "lg-m"
token_env = "FLEET"

[memory.embeddings]
url = "https://e.example/v1"
model = "m"
dimensions = 8
key_env = "EMBED"

[telemetry]
endpoint = "https://otel.example"
bearer_env = "COLLECTOR"

[gate]
key_env = "GATE"

[san_mateo]
remote = { url = "https://zerg.example", token_env = "GRANT" }

[[san_mateo.integration]]
key = "gh"
provider = "github"

[projects]
git_url = "https://zerg.example/git"
git_token_env = "GIT"

[[projects.project]]
name = "app"
integration = "gh"
repo = "a/b"

[[mcp.server]]
id = "db"
command = "db-mcp"
env = ["MCP_ENV"]

[[mcp.server]]
id = "zerg"
url = "https://zerg.example/mcp"
bearer_env = "MCP_BEARER"
"#,
    )
    .unwrap();
    let mut whole = config.secret_vars();
    whole.sort();
    let sealed = config_names(&config);
    let env_only: Vec<&str> = whole
        .iter()
        .filter(|name| !sealed.contains(name))
        .map(String::as_str)
        .collect();
    assert_eq!(env_only, ["BUCKET_ID", "BUCKET_SECRET", "COLLECTOR"]);
    assert_eq!(sealed.len() + env_only.len(), whole.len(), "{sealed:?}");
}

#[test]
fn import_seals_the_token_of_a_chatgpt_plan_relay() {
    let (_dir, db) = db();
    let shell = env(&[(KEY_VAR, &key(7)), ("LG_CHATGPT_PLAN_TOKEN", "relay")]);
    run(KeysCommand::Import { names: Vec::new() }, &db, &shell, "").unwrap();
    let keys = HouseKeys::load(&db, env(&[(KEY_VAR, &key(7))])).unwrap();
    assert_eq!(keys.get("LG_CHATGPT_PLAN_TOKEN").as_deref(), Some("relay"));
}

#[test]
fn a_named_import_of_an_unset_variable_seals_nothing() {
    let (_dir, db) = db();
    let shell = env(&[(KEY_VAR, &key(7)), ("OPENAI_API_KEY", "sk-o")]);
    let import = |names: &[&str]| {
        run(
            KeysCommand::Import {
                names: names.iter().map(|name| (*name).to_owned()).collect(),
            },
            &db,
            &shell,
            "",
        )
    };
    let error = import(&["OPENAI_API_KEY", "OPENROUTER_API_KEY"]).unwrap_err();
    assert!(format!("{error:#}").contains("OPENROUTER_API_KEY"));
    assert!(import(&["OPENAI_API_KEY", KEY_VAR]).is_err());
    assert!(!path_for(&db).exists(), "nothing was sealed");
    assert!(
        import(&["OPENAI_API_KEY"])
            .unwrap()
            .contains("OPENAI_API_KEY")
    );
    let nothing = run(
        KeysCommand::Import { names: Vec::new() },
        &db,
        &env(&[(KEY_VAR, &key(7))]),
        "",
    )
    .unwrap();
    assert!(nothing.contains("nothing was sealed"), "{nothing}");
}

#[test]
fn a_file_of_another_version_does_not_read() {
    let (_dir, db) = db();
    std::fs::write(path_for(&db), r#"{"version": 2, "keys": {}}"#).unwrap();
    let error = HouseKeys::load(&db, env(&[(KEY_VAR, &key(7))])).unwrap_err();
    assert!(format!("{error:#}").contains("version 2"), "{error:#}");
    std::fs::write(path_for(&db), "not json").unwrap();
    assert!(HouseKeys::load(&db, env(&[])).is_err());
}

#[test]
fn config_names_holds_each_secret_variable_of_the_config() {
    let config = littleguy_core::Config::parse(
        r#"
owner = "mark"

[hooks]
token_env = "LG_HOOK_TOKEN"

[[mcp.server]]
id = "notes"
url = "https://example.com/mcp"
bearer_env = "LG_NOTES_TOKEN"

[[mcp.server]]
id = "local"
command = "notes-mcp"
env = ["NOTES_KEY", "LG_NOTES_TOKEN"]
"#,
    )
    .unwrap();
    assert_eq!(
        config_names(&config),
        ["LG_HOOK_TOKEN", "LG_NOTES_TOKEN", "NOTES_KEY"]
    );
}

#[test]
fn config_names_holds_the_bearer_of_a_remote_san_mateo() {
    let config = littleguy_core::Config::parse(
        r#"
owner = "mark"

[san_mateo]
remote = { url = "https://zerg.example.com/sm", bearer_env = "ZERG_MCP_TOKEN" }

[[san_mateo.integration]]
key = "github"
provider = "github"
"#,
    )
    .unwrap();
    assert_eq!(config_names(&config), ["ZERG_MCP_TOKEN"]);
}

#[test]
fn config_names_holds_the_grant_token_and_the_git_token() {
    let config = littleguy_core::Config::parse(
        r#"
owner = "mark"

[san_mateo]
remote = { url = "https://zerg.example.com", token_env = "ZERG_GRANT_TOKEN" }

[[san_mateo.integration]]
key = "github"
provider = "github"

[projects]
git_url = "https://zerg.example.com/git"
git_token_env = "ZERG_GIT_TOKEN"

[[projects.project]]
name = "app"
integration = "github"
repo = "acme/app"
"#,
    )
    .unwrap();
    assert_eq!(
        config_names(&config),
        ["ZERG_GIT_TOKEN", "ZERG_GRANT_TOKEN"]
    );
}

#[test]
fn config_names_holds_the_bearer_of_the_chat_relay() {
    let config = littleguy_core::Config::parse(
        r#"
owner = "mark"

[hooks]
owner_token_env = "LG_OWNER_TOKEN"

[chat_relay]
url = "https://zerg.example.com/chat/v1"
bearer_env = "ZERG_RELAY_TOKEN"
"#,
    )
    .unwrap();
    assert!(config_names(&config).contains(&String::from("ZERG_RELAY_TOKEN")));
}

/// The data key of the workspace that `keys` holds.
fn data_key(keys: &HouseKeys) -> String {
    keys.sealed[WORKSPACE_KEY].expose().to_owned()
}

#[test]
fn a_ring_makes_one_workspace_key_and_no_ring_makes_none() {
    let (_dir, db) = db();
    let keys = HouseKeys::open(&db, &env(&[])).unwrap();
    assert_eq!(keys.workspace_codecs().active_codec_id(), None);
    assert!(!path_for(&db).exists(), "no ring, no file");

    let ring_env = env(&[(KEY_VAR, &key(7))]);
    let keys = HouseKeys::open(&db, &ring_env).unwrap();
    assert!(keys.workspace_codecs().active_codec_id().is_some());
    let text = std::fs::read_to_string(path_for(&db)).unwrap();
    assert!(!text.contains(&data_key(&keys)), "the data key is sealed");

    // The next start, a plain load and a racing first start get that key.
    let again = HouseKeys::open(&db, &ring_env).unwrap();
    assert_eq!(data_key(&again), data_key(&keys));
    let loaded = HouseKeys::load(&db, Arc::clone(&ring_env)).unwrap();
    assert!(loaded.workspace_codecs().active_codec_id().is_some());
    let ring = ring(ring_env.as_ref()).unwrap().unwrap();
    let raced = Store::beside(&db).workspace_key(&ring).unwrap();
    assert_eq!(raced.expose(), data_key(&keys));
}

#[test]
fn a_ring_rotation_keeps_the_workspace_key() {
    let (_dir, db) = db();
    let first = HouseKeys::open(&db, &env(&[(KEY_VAR, &key(1))])).unwrap();
    let retired = format!("k1={}", key(1));
    let rotating = env(&[
        (KEY_VAR, &key(2)),
        (KEY_ID_VAR, "k2"),
        (RETIRED_VAR, &retired),
    ]);
    let during = HouseKeys::open(&db, &rotating).unwrap();
    assert_eq!(data_key(&during), data_key(&first));
    run(KeysCommand::Reseal, &db, &rotating, "").unwrap();
    let new_only = env(&[(KEY_VAR, &key(2)), (KEY_ID_VAR, "k2")]);
    let after = HouseKeys::open(&db, &new_only).unwrap();
    assert_eq!(data_key(&after), data_key(&first));
}

#[test]
fn a_ring_that_does_not_open_the_file_seals_no_workspace_key() {
    let (_dir, db) = db();
    set(&db, &env(&[(KEY_VAR, &key(7))]), "LG_BRAVE_API_KEY", "b");
    let before = std::fs::read_to_string(path_for(&db)).unwrap();
    assert!(HouseKeys::open(&db, &env(&[(KEY_VAR, &key(8))])).is_err());
    assert_eq!(std::fs::read_to_string(path_for(&db)).unwrap(), before);
}

#[test]
fn the_owner_cannot_replace_the_workspace_key_or_remove_it_by_accident() {
    let (dir, db) = db();
    let ring_env = env(&[(KEY_VAR, &key(7))]);
    let running = HouseKeys::open(&db, &ring_env).unwrap();
    let name = || String::from(WORKSPACE_KEY);
    let replace = KeysCommand::Set { name: name() };
    assert!(run(replace, &db, &ring_env, "v").is_err());
    let import = KeysCommand::Import {
        names: vec![name()],
    };
    assert!(run(import, &db, &ring_env, "").is_err());

    // A running lg would encrypt with a key that no file holds.
    let remove = || KeysCommand::Remove { name: name() };
    let error = run(remove(), &db, &ring_env, "").unwrap_err();
    assert!(format!("{error:#}").contains("stop it first"), "{error:#}");
    // Another key still changes beside it.
    set(&db, &ring_env, "LG_BRAVE_API_KEY", "b");
    drop(running);

    // The key opens the files of each database in the folder.
    for name in [crate::tools::WORKSPACE_DIR, "one.db.workspace"] {
        let workspace = dir.path().join(name);
        std::fs::create_dir(&workspace).unwrap();
        let error = run(remove(), &db, &ring_env, "").unwrap_err();
        let error = format!("{error:#}");
        assert!(error.contains("lost") && error.contains(name), "{error}");
        std::fs::remove_dir(&workspace).unwrap();
    }
    assert!(run(remove(), &db, &ring_env, "").is_ok());
}
