//! Which sections of a new config a running daemon takes (ADR 0018).
//!
//! A daemon reads `lg.toml` again when the file changes, or at
//! `lg reload`. Most sections only shape the assistant, its tools and its
//! routes, so the daemon applies them at once. A few sections start a
//! server, a socket or a background process at start. Those keep their
//! old value until the next start, and the reload names them.
//!
//! The kernel is pure: [`merge`] compares two configs and returns the one
//! to run, with the names of the sections that changed. The daemon can
//! add a part of a restart section that changed on the host
//! ([`Merge::restart_in`]).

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
    /// A part of a section that changed on the host waits too. Its name is
    /// `<section>.<part>`, such as `sandbox.toolchains`.
    pub restart: Vec<&'static str>,
    /// A note for each retired key of the new config
    /// ([`Config::retired_notes`]). An owner who adds an old key and reloads
    /// reads it then, not only at the next start.
    pub notes: Vec<String>,
}

impl Merge {
    /// Whether the merge changes nothing that runs.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.applied.is_empty()
    }

    /// Adds `name` to [`Merge::restart`] in file order, as a part of the
    /// restart section `section`. `section` is one of
    /// [`RESTART_SECTIONS`]. The daemon names a change on the host this
    /// way, such as a new toolchain of `sandbox` (issue #268).
    pub fn restart_in(&mut self, section: &str, name: &'static str) {
        let rank = |name: &str| RESTART_SECTIONS.iter().position(|key| *key == name);
        let after = rank(section);
        debug_assert!(after.is_some(), "`{section}` is no restart section");
        let at = self
            .restart
            .iter()
            .position(|other| rank(other) > after)
            .unwrap_or(self.restart.len());
        self.restart.insert(at, name);
    }
}

/// Merges `next` into `current`.
///
/// Each live section takes its new value, and its name goes into
/// [`Merge::applied`] when it changed. Each restart section keeps its
/// current value, and its name goes into [`Merge::restart`] when it
/// changed.
///
/// The profile sections are live too: `system`, `user`, `window`,
/// `max_steps`, `max_request_bytes`, `clock`, `mask_tool_results_over`,
/// `steady_window`, `compaction` and `tools`. The daemon tells the engine
/// to read the profile again after a reload.
///
/// The restart sections start something at start. The owner names the
/// agent and its rows. `model` builds the model clients. `san_mateo`, `ui` and `hooks` bind a server.
/// `chat_relay` builds the relay client and its hooks.
/// `google` needs the San Mateo connections. `sandbox`, `scripts` and `jobs` start a backend,
/// `mcp` starts the servers, `durability` opens the tenant database, and
/// `telemetry` starts the exporters. `reversibility` sets the ceiling of
/// the worker, which the engine reads only at start.
///
/// `retired` is no section. Its notes go into [`Merge::notes`].
///
/// Two keys wait inside a live section: `[skills.vet] model` and
/// `[research] judge`. Each one names a side model, and the daemon builds
/// its client at start. A changed name keeps its old value until the
/// next start, so the running model always matches the config.
#[must_use]
pub fn merge(current: &Config, mut next: Config) -> Merge {
    // Read before the merge: `model` keeps its old value, with its old notes.
    let notes = next.retired_notes();
    let mut applied = Vec::new();
    let mut restart = Vec::new();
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
    keep_side_models(current, &mut next, &mut restart);
    live!(
        system,
        user,
        window,
        max_steps,
        max_request_bytes,
        clock,
        mask_tool_results_over,
        steady_window,
        compaction
    );
    live!(discord, slack, camel);
    keep!(san_mateo, google);
    live!(memory, brief, heartbeat, skills, projects, permissions);
    live!(tools);
    keep!(sandbox, scripts, jobs);
    live!(approvals, flow);
    // `patches` and `api` name San Mateo integrations and shape the tools,
    // so they apply at once with `tools`. The others shape a turn or a
    // sweep and apply at once too.
    live!(research, patches, api, editor, gate, plan, disk);
    keep!(mcp);
    live!(refine, council, runs);
    keep!(ui, hooks, chat_relay, durability, telemetry, reversibility);
    Merge {
        config: next,
        applied,
        restart,
        notes,
    }
}

/// The profile sections that differ between `read` and `now`, in file
/// order: the ones that the engine reads once per run.
///
/// An op that waits for a decision finishes on the profile of its start.
/// So a reload can name what that op does not see yet. `user`,
/// `mask_tool_results_over` and `steady_window` are not here. They wrap
/// the model, so they reach each next model call, also of that op. `clock`
/// is not here either. It stamps a message as it arrives, so it is no part
/// of the profile.
#[must_use]
pub fn profile_changes(read: &Config, now: &Config) -> Vec<&'static str> {
    let mut changed = Vec::new();
    macro_rules! profile {
        ($($field:ident),*) => {
            $(if read.$field != now.$field {
                changed.push(stringify!($field));
            })*
        };
    }
    profile!(
        system,
        window,
        max_steps,
        max_request_bytes,
        compaction,
        tools
    );
    changed
}

/// Keeps the side model names of `current` in `next`, and names each
/// changed key in `restart`.
fn keep_side_models(current: &Config, next: &mut Config, restart: &mut Vec<&'static str>) {
    if current.skills.vet.model != next.skills.vet.model {
        restart.push("skills.vet.model");
        next.skills.vet.model.clone_from(&current.skills.vet.model);
    }
    let judge = |config: &Config| {
        config
            .research
            .as_ref()
            .and_then(|research| research.judge.clone())
    };
    let running = judge(current);
    if running != judge(next)
        && let Some(research) = next.research.as_mut()
    {
        restart.push("research.judge");
        research.judge = running;
    }
}

/// The top-level keys of the sections that [`merge`] keeps until a
/// restart. Each one is a `keep!` field of [`merge`]. The test
/// `the_restart_sections_match_the_merge` fails when the two drift.
pub const RESTART_SECTIONS: &[&str] = &[
    "owner",
    "model",
    "san_mateo",
    "google",
    "sandbox",
    "scripts",
    "jobs",
    "mcp",
    "ui",
    "hooks",
    "chat_relay",
    "durability",
    "telemetry",
    "reversibility",
];

/// The text of the config that runs after a reload.
///
/// It is the reloaded file `reloaded`, with each restart section taken
/// from the file `started` that the daemon started with. A copy of the running config, such as
/// the one that skill eval trials read, writes this text, so a trial
/// never runs on a `[model]` that waits for a restart.
///
/// # Errors
///
/// Returns an error when either text is not TOML.
pub fn running_text(started: &str, reloaded: &str) -> Result<String, toml::de::Error> {
    let started: toml::Table = toml::from_str(started)?;
    let mut running: toml::Table = toml::from_str(reloaded)?;
    for key in RESTART_SECTIONS {
        match started.get(*key) {
            Some(value) => {
                running.insert((*key).to_owned(), value.clone());
            }
            None => {
                running.remove(*key);
            }
        }
    }
    Ok(running.to_string())
}

/// Fails to build when a field is added to [`Config`] and left out of the
/// lists in [`merge`].
///
/// A field in neither `keep!` nor `live!` takes its new value with no
/// record: `applied` and `restart` stay empty, so the
/// reload reports that nothing changed while the running daemon has already
/// taken the value. The destructure below names every field and uses no
/// `..`, so a new field stops the build here. Add it to a list in [`merge`],
/// then add it below.
const _: () = {
    #[expect(dead_code, reason = "the destructure is the check")]
    const fn every_field_is_classified(config: &Config) {
        let Config {
            owner: _,
            system: _,
            user: _,
            window: _,
            max_steps: _,
            max_request_bytes: _,
            clock: _,
            mask_tool_results_over: _,
            steady_window: _,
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
            editor: _,
            memory: _,
            brief: _,
            heartbeat: _,
            skills: _,
            gate: _,
            plan: _,
            tools: _,
            permissions: _,
            retired: _,
            sandbox: _,
            scripts: _,
            jobs: _,
            disk: _,
            reversibility: _,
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
    fn a_part_of_a_restart_section_waits_in_file_order() {
        let config = parse("");
        let mut merge = merge(&config, config.clone());
        merge.restart_in("sandbox", "sandbox.toolchains");
        assert_eq!(merge.restart, ["sandbox.toolchains"]);
        assert!(merge.is_empty());

        merge.restart = vec!["model", "skills.vet.model", "sandbox", "mcp", "ui"];
        merge.restart_in("sandbox", "sandbox.toolchains");
        assert_eq!(
            merge.restart,
            [
                "model",
                "skills.vet.model",
                "sandbox",
                "sandbox.toolchains",
                "mcp",
                "ui"
            ]
        );

        merge.restart = vec!["owner", "jobs"];
        merge.restart_in("sandbox", "sandbox.toolchains");
        assert_eq!(merge.restart, ["owner", "sandbox.toolchains", "jobs"]);
    }

    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "is no restart section")]
    fn a_part_of_a_live_section_is_refused() {
        let config = parse("");
        merge(&config, config.clone()).restart_in("memory", "memory.x");
    }

    #[test]
    fn the_profile_changes_leave_out_what_wraps_the_model() {
        let old = parse("");
        assert_eq!(profile_changes(&old, &old), [] as [&str; 0]);
        let new = parse(
            "system = \"new\"\nwindow = 7\nmax_steps = 3\nclock = false\n\
             steady_window = false\nmask_tool_results_over = 0\n[user]\nabout = \"me\"\n\
             [compaction]\nenabled = false\n[tools]\nfiles = false\n[runs]\nkeep_days = 3",
        );
        assert_eq!(
            profile_changes(&old, &new),
            ["system", "window", "max_steps", "compaction", "tools"]
        );
    }

    #[test]
    fn a_research_and_api_change_applies_at_once() {
        // Both were in no list: the reload reported nothing and the running
        // daemon took the value anyway.
        let merge = merge(&parse(""), parse("[research]\nconcurrency = 4"));
        assert!(!merge.is_empty(), "the owner is told that it changed");
        assert_eq!(merge.applied, ["research"]);
        assert_eq!(merge.restart, [] as [&str; 0]);
    }

    #[test]
    fn a_reload_carries_the_note_of_each_retired_key() {
        let old = "[tools]\ntick_writes = \"workspace\"\n[model]\nwindow = 8000";
        let added = merge(&parse(""), parse(old));
        assert_eq!(added.notes.len(), 2, "{:?}", added.notes);
        assert!(added.notes[0].contains("[permissions] unattended"));
        assert!(added.notes[1].contains("[model] window"));
        assert_eq!(added.config.model.window, None, "`model` waits");
        // The same file again still sets the keys, so it still says so.
        assert_eq!(merge(&parse(old), parse(old)).notes, added.notes);
        assert_eq!(merge(&parse(old), parse("")).notes, [] as [&str; 0]);
    }

    /// The new name of a key gives the same grant, so nothing that runs
    /// changes, and no section with the name `retired` applies.
    #[test]
    fn a_retired_key_is_no_section() {
        let old = parse("[tools]\ntick_writes = \"workspace\"");
        let new = parse("[permissions]\nunattended = [\"workspace\"]");
        assert_eq!(merge(&new, old.clone()).applied, [] as [&str; 0]);
        assert_eq!(merge(&old, new).applied, [] as [&str; 0]);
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
    fn a_permission_change_applies_at_once() {
        // A grant that the owner takes away must stop at the reload, and a
        // new grant must start there (littleguy#367).
        let granted = parse("[permissions]\nunattended = [\"workspace\"]");
        let merge = merge(&granted, parse(""));
        assert_eq!(merge.applied, ["permissions"]);
        assert!(!merge.config.permissions.workspace);
        let merge = super::merge(&parse(""), granted);
        assert_eq!(merge.applied, ["permissions"]);
        assert!(merge.config.permissions.workspace);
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
        assert_eq!(merge.applied, ["system", "window", "camel"]);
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
    fn compaction_and_the_request_cap_apply_at_once() {
        let merge = merge(
            &parse(""),
            parse("max_request_bytes = 600000\n[compaction]\nat_percent = 70"),
        );
        assert_eq!(merge.applied, ["max_request_bytes", "compaction"]);
        assert_eq!(merge.restart, [] as [&str; 0]);
        assert_eq!(merge.config.max_request_bytes, Some(600_000));
        assert_eq!(merge.config.compaction.map(|c| c.at_percent), Some(70));
    }

    #[test]
    fn the_mask_size_applies_at_once() {
        let merge = merge(&parse(""), parse("mask_tool_results_over = 0"));
        assert_eq!(merge.applied, ["mask_tool_results_over"]);
        assert_eq!(merge.restart, [] as [&str; 0]);
    }

    #[test]
    fn the_steady_window_switch_applies_at_once() {
        let merge = merge(&parse(""), parse("steady_window = false"));
        assert_eq!(merge.applied, ["steady_window"]);
        assert_eq!(merge.restart, [] as [&str; 0]);
        assert_eq!(merge.config.steady_window, Some(false));
    }

    #[test]
    fn the_clock_switch_applies_at_once() {
        let merge = merge(&parse(""), parse("clock = false"));
        assert_eq!(merge.applied, ["clock"]);
        assert!(!merge.is_empty());
        assert_eq!(merge.config.clock, Some(false));
    }

    /// Each profile section, in file order, with a line that changes it.
    const PROFILE_EDITS: [(&str, &str); 10] = [
        ("system", "system = \"new\""),
        ("user", "[user]\nabout = \"I like tea.\""),
        ("window", "window = 12"),
        ("max_steps", "max_steps = 3"),
        ("max_request_bytes", "max_request_bytes = 600000"),
        ("clock", "clock = false"),
        ("mask_tool_results_over", "mask_tool_results_over = 0"),
        ("steady_window", "steady_window = false"),
        ("compaction", "[compaction]\nat_percent = 70"),
        ("tools", "[tools]\nfetch_max_chars = 1234"),
    ];

    /// A config with the lines of `picked`. The top-level keys go before
    /// the first table.
    fn edited(picked: &[(&str, &str)]) -> Config {
        let (keys, tables): (Vec<_>, Vec<_>) =
            picked.iter().partition(|(_, line)| !line.starts_with('['));
        let lines: Vec<_> = keys.iter().chain(&tables).map(|(_, line)| *line).collect();
        parse(&lines.join("\n"))
    }

    #[test]
    fn each_profile_section_applies_at_once_in_file_order() {
        let next = edited(&PROFILE_EDITS);
        let merge = merge(&parse(""), next.clone());
        let names: Vec<_> = PROFILE_EDITS.iter().map(|(name, _)| *name).collect();
        assert_eq!(merge.applied, names);
        assert_eq!(merge.restart, [] as [&str; 0]);
        assert_eq!(
            merge.config, next,
            "each profile section takes its new value"
        );
    }

    #[test]
    fn a_profile_section_back_at_its_default_applies_beside_a_restart() {
        let current = edited(&PROFILE_EDITS);
        let next = parse("[ui]\nbind = \"127.0.0.1:9999\"");
        let merge = merge(&current, next);
        let names: Vec<_> = PROFILE_EDITS.iter().map(|(name, _)| *name).collect();
        assert_eq!(merge.applied, names);
        assert_eq!(merge.restart, ["ui"]);
        assert_eq!(merge.config.compaction, None, "the section went");
        assert_eq!(merge.config.ui, current.ui, "the restart section waits");
    }

    proptest::proptest! {
        #[test]
        fn a_profile_change_applies_and_nothing_waits(
            picks in proptest::collection::vec(proptest::bool::ANY, PROFILE_EDITS.len()),
        ) {
            let picked: Vec<_> = PROFILE_EDITS
                .iter()
                .zip(&picks)
                .filter_map(|(edit, on)| on.then_some(*edit))
                .collect();
            let next = edited(&picked);
            let merge = merge(&parse(""), next.clone());
            let names: Vec<_> = picked.iter().map(|(name, _)| *name).collect();
            proptest::prop_assert_eq!(&merge.applied, &names);
            proptest::prop_assert!(merge.restart.is_empty());
            proptest::prop_assert_eq!(merge.is_empty(), names.is_empty());
            proptest::prop_assert_eq!(merge.config, next);
        }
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

    #[test]
    fn a_side_model_name_waits_for_a_restart() {
        let current = parse("[skills.vet]\nmodel = \"old\"\n[research]\njudge = \"old\"\n");
        let next = parse("[skills.vet]\nmodel = \"new\"\n[research]\njudge = \"new\"\n");
        let merge = merge(&current, next);
        assert_eq!(merge.restart, ["skills.vet.model", "research.judge"]);
        assert_eq!(merge.applied, [] as [&str; 0], "nothing else changed");
        assert_eq!(merge.config.skills.vet.model.as_deref(), Some("old"));
        let research = merge.config.research.unwrap();
        assert_eq!(research.judge.as_deref(), Some("old"));
    }

    #[test]
    fn the_vet_switch_applies_at_once() {
        let current = parse("[skills.vet]\nmodel = \"old\"\n");
        let next = parse("[skills.vet]\non = false\nmodel = \"old\"\n");
        let merge = merge(&current, next);
        assert_eq!(merge.applied, ["skills"]);
        assert_eq!(merge.restart, [] as [&str; 0]);
        assert!(!merge.config.skills.vet.on);
    }

    #[test]
    fn a_new_reversibility_mode_waits_for_a_restart() {
        let current = parse("");
        let next = parse("[reversibility]\nmode = \"shadow\"\n");
        let merge = merge(&current, next);
        assert_eq!(merge.applied, [] as [&str; 0]);
        assert_eq!(merge.restart, ["reversibility"]);
        assert_eq!(merge.config.reversibility, None);
    }

    #[test]
    fn the_restart_sections_match_the_merge() {
        let source = include_str!("reload.rs");
        let body = &source[source.find("pub fn merge(").unwrap()..];
        let body = &body[..body.find("\n}\n").unwrap()];
        let mut kept: Vec<String> = Vec::new();
        for call in body.split("keep!(").skip(1) {
            let names = &call[..call.find(')').unwrap()];
            if names.contains('$') {
                continue;
            }
            kept.extend(names.split(',').map(|name| name.trim().to_owned()));
        }
        assert_eq!(kept, RESTART_SECTIONS);
    }

    #[test]
    fn the_running_text_keeps_the_restart_sections_of_the_start() {
        let started = "owner = \"mark\"\n[model]\nname = \"old\"\n[mcp]\nservers = []\n";
        let reloaded = "owner = \"mark\"\nsystem = \"new\"\n[model]\nname = \"new\"\n\
                        [sandbox]\nruntime = \"x\"\n";
        let running: toml::Table =
            toml::from_str(&running_text(started, reloaded).unwrap()).unwrap();
        assert_eq!(
            running["system"].as_str(),
            Some("new"),
            "a live key takes its new value"
        );
        assert_eq!(
            running["model"]["name"].as_str(),
            Some("old"),
            "the model waits"
        );
        assert!(
            running.contains_key("mcp"),
            "a restart section that went keeps running"
        );
        assert!(
            !running.contains_key("sandbox"),
            "a new restart section waits"
        );
        assert!(running_text("owner = ", reloaded).is_err());
    }
}
