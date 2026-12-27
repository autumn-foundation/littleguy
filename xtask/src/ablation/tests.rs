use serde_json::json;

use super::arms::{variant, with_variant};
use super::*;

/// A run that ended with `passed`, for half a dollar in 3 turns.
const fn ran(passed: bool) -> Trial {
    Trial {
        passed,
        broken: false,
        cost: Some(0.5),
        turns: Some(3),
    }
}

/// The trials of an arm: one run per task.
fn arm(tasks: &[(&str, bool)]) -> BTreeMap<String, Vec<Trial>> {
    tasks
        .iter()
        .map(|(task, passed)| ((*task).to_owned(), vec![ran(*passed)]))
        .collect()
}

#[test]
fn a_variant_reads_a_dotted_key_and_a_toml_value() {
    let set = variant("plan.enabled=false").unwrap();
    assert_eq!(set.key, "plan.enabled");
    assert_eq!(set.value, toml::Value::Boolean(false));
    let text = variant("projects.tools = \"shell\"").unwrap();
    assert_eq!(text.value, toml::Value::String(String::from("shell")));
    assert!(variant("plan.enabled").is_err());
    assert!(variant("plan..enabled=true").is_err());
    assert!(variant("plan.enabled=not toml").is_err());
}

#[test]
fn a_variant_changes_one_key_of_the_base() {
    let base: toml::Table = toml::from_str("owner = \"lg\"\n[plan]\nops = \"all\"\n").unwrap();
    let off = with_variant(&base, &variant("plan.enabled=false").unwrap()).unwrap();
    assert_eq!(off["plan"]["enabled"], toml::Value::Boolean(false));
    assert_eq!(off["plan"]["ops"], base["plan"]["ops"]);
    assert_eq!(off["owner"], base["owner"]);
    // A missing table is made.
    let window = with_variant(&base, &variant("model.window=32000").unwrap()).unwrap();
    assert_eq!(window["model"]["window"], toml::Value::Integer(32_000));
    // A variant that changes nothing is refused: it would test nothing.
    assert!(with_variant(&base, &variant("plan.ops=\"all\"").unwrap()).is_err());
    // A key through a value that is not a table is refused.
    assert!(with_variant(&base, &variant("owner.name=1").unwrap()).is_err());
}

#[test]
fn the_metrics_count_the_agent_steps_and_read_the_cost() {
    let trajectory = json!({
        "steps": [
            {"source": "system"},
            {"source": "user"},
            {"source": "agent"},
            {"source": "agent"},
        ],
        "final_metrics": {"total_cost_usd": 0.25},
    });
    assert_eq!(metrics(&trajectory), (Some(0.25), Some(2)));
    assert_eq!(metrics(&json!({})), (None, None));
}

#[test]
fn the_trials_of_a_job_pair_by_task() {
    let job = tempfile_dir();
    let write = |trial: &str, reward: Option<&str>, result: Option<Value>| {
        let dir = job.join(trial);
        std::fs::create_dir_all(dir.join("verifier")).unwrap();
        std::fs::create_dir_all(dir.join("agent")).unwrap();
        if let Some(reward) = reward {
            std::fs::write(dir.join("verifier").join("reward.txt"), reward).unwrap();
        }
        if let Some(result) = result {
            std::fs::write(dir.join("result.json"), result.to_string()).unwrap();
        }
        std::fs::write(
            dir.join("agent").join("trajectory.json"),
            json!({"steps": [{"source": "agent"}], "final_metrics": {"total_cost_usd": 0.1}})
                .to_string(),
        )
        .unwrap();
    };
    write("fix-parser__abc", Some("1\n"), None);
    write("add-cli__def", Some("0"), None);
    write(
        "lint__ghi",
        None,
        Some(json!({"verifier_result": {"rewards": {"reward": 1.0}}})),
    );
    write("broken__jkl", None, None);
    write("fix-parser__xyz", Some("0"), None);
    let found = trials(&job, None).unwrap();
    let names: Vec<&str> = found.keys().map(String::as_str).collect();
    assert_eq!(names, ["add-cli", "broken", "fix-parser", "lint"]);
    let passes: Vec<(u32, u32)> = found
        .values()
        .map(|trials| Outcome::of(trials))
        .map(|outcome| (outcome.passes, outcome.runs))
        .collect();
    assert_eq!(passes, [(0, 1), (0, 1), (1, 2), (1, 1)]);
    // Only the trial with no reward broke.
    assert_eq!(Outcome::of(&found["broken"]).broken, 1);
    assert_eq!(Outcome::of(&found["add-cli"]).broken, 0);
    assert_eq!(found["lint"][0].cost, Some(0.1));
    assert_eq!(found["lint"][0].turns, Some(1));
    std::fs::remove_dir_all(&job).unwrap();
}

fn tempfile_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "xtask-ablation-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

const BASE_TEXT: &str = "owner = \"lg\"\n[plan]\nenabled = true\n";

/// The jobs folder of a run of `sets` on `BASE_TEXT`.
fn saved_run(sets: &[&str]) -> PathBuf {
    let jobs = tempfile_dir();
    std::fs::create_dir_all(jobs.join(BASE)).unwrap();
    std::fs::write(config_file(&jobs, BASE), BASE_TEXT).unwrap();
    for (index, set) in sets.iter().enumerate() {
        let config = with_variant(&toml::from_str(BASE_TEXT).unwrap(), &variant(set).unwrap());
        let text = toml::to_string(&config.unwrap()).unwrap();
        std::fs::create_dir_all(jobs.join(job_name(index))).unwrap();
        std::fs::write(config_file(&jobs, &job_name(index)), text).unwrap();
    }
    jobs
}

/// The jobs of `sets` on the base config `base`.
fn matched(jobs: &Path, base: &str, sets: &[&str]) -> Result<Vec<String>> {
    let base: toml::Table = toml::from_str(base)?;
    let arms: Vec<Arm> = sets
        .iter()
        .map(|set| Arm::set(&base, set))
        .collect::<Result<_>>()?;
    match_jobs(jobs, &base, &arms)
}

#[test]
fn a_saved_job_matches_its_config_and_not_its_index() {
    let (plan, window, tools) = (
        "plan.enabled=false",
        "model.window=32000",
        "projects.tools=\"shell\"",
    );
    let jobs = saved_run(&[plan, window, tools]);
    assert_eq!(
        matched(&jobs, BASE_TEXT, &[plan, window, tools]).unwrap(),
        ["variant-0", "variant-1", "variant-2"]
    );
    // Another order.
    assert_eq!(
        matched(&jobs, BASE_TEXT, &[tools, plan, window]).unwrap(),
        ["variant-2", "variant-0", "variant-1"]
    );
    // Only a later variant.
    assert_eq!(matched(&jobs, BASE_TEXT, &[window]).unwrap(), ["variant-1"]);
    std::fs::remove_dir_all(&jobs).unwrap();
}

#[test]
fn a_variant_with_no_saved_job_is_refused() {
    let jobs = saved_run(&["plan.enabled=false", "model.window=32000"]);
    // The same key with another value is another variant.
    let error = matched(&jobs, BASE_TEXT, &["model.window=64000"]).unwrap_err();
    assert!(
        error.to_string().contains("`model.window = 64000`"),
        "{error}"
    );
    // A run that stopped early saved the config and no job.
    std::fs::remove_dir_all(jobs.join("variant-1")).unwrap();
    assert!(matched(&jobs, BASE_TEXT, &["model.window=32000"]).is_err());
    std::fs::remove_dir_all(&jobs).unwrap();
}

#[test]
fn a_changed_base_config_is_refused() {
    let jobs = saved_run(&["plan.enabled=false"]);
    // The variant config is the same, so only the saved base can tell.
    let changed = "owner = \"lg\"\n[plan]\n";
    let error = matched(&jobs, changed, &["plan.enabled=false"]).unwrap_err();
    assert!(error.to_string().contains("base config"), "{error}");
    // A run from before the base config was saved still reads.
    std::fs::remove_file(config_file(&jobs, BASE)).unwrap();
    assert!(matched(&jobs, BASE_TEXT, &["plan.enabled=false"]).is_ok());
    std::fs::remove_dir_all(&jobs).unwrap();
}

#[test]
fn a_run_does_not_reuse_the_job_of_another_config() {
    let jobs = saved_run(&["plan.enabled=false"]);
    let base: toml::Table = toml::from_str(BASE_TEXT).unwrap();
    let same = with_variant(&base, &variant("plan.enabled=false").unwrap()).unwrap();
    let other = with_variant(&base, &variant("model.window=32000").unwrap()).unwrap();
    assert!(check_job_is_free(&jobs, BASE, &base).is_ok());
    assert!(check_job_is_free(&jobs, "variant-0", &same).is_ok());
    assert!(check_job_is_free(&jobs, "variant-0", &other).is_err());
    assert!(check_job_is_free(&jobs, "variant-1", &other).is_ok());
    std::fs::remove_dir_all(&jobs).unwrap();
}

#[test]
fn a_comparison_pairs_only_tasks_of_both_arms() {
    let base = arm(&[("a", true), ("b", true), ("c", false), ("only-base", true)]);
    let other = arm(&[("a", true), ("b", false), ("c", true), ("only-other", true)]);
    let compared = compare(&base, &other);
    assert_eq!(compared.pairs.len(), 3);
    assert_eq!((compared.better_a, compared.better_b), (1, 1));
    assert!((compared.p - 1.0).abs() < 1e-12);
    // Each task costs the same.
    assert!((compared.cost_ratio.unwrap() - 1.0).abs() < 1e-12);
    assert!((compared.cost_p - 1.0).abs() < 1e-12);
}

#[test]
fn repeat_runs_count_and_the_cost_ratio_is_geometric() {
    let runs = |passes: [bool; 2], cost: f64| {
        passes
            .map(|passed| Trial {
                cost: Some(cost),
                ..ran(passed)
            })
            .to_vec()
    };
    let base = BTreeMap::from([
        (String::from("a"), runs([true, false], 1.0)),
        (String::from("b"), runs([false, false], 10.0)),
    ]);
    let other = BTreeMap::from([
        (String::from("a"), runs([true, true], 0.5)),
        (String::from("b"), runs([true, true], 5.0)),
    ]);
    let compared = compare(&base, &other);
    assert_eq!((compared.better_a, compared.better_b), (0, 2));
    // One way in both tasks: 2 * 1/4.
    assert!((compared.p - 0.5).abs() < 1e-12);
    assert!((compared.cost_ratio.unwrap() - 0.5).abs() < 1e-12);
}

#[test]
fn a_price_list_prices_the_tokens_of_each_harness() {
    let result = json!({"agent_result": {
        "n_input_tokens": 1_000_000, "n_cache_tokens": 800_000,
        "n_output_tokens": 10_000, "cost_usd": 99.0,
    }});
    let prices = Prices {
        input: 8.0,
        cached: 0.4,
        output: 40.0,
    };
    // 0.2 * 8 + 0.8 * 0.4 + 0.01 * 40.
    assert!((priced(&result, prices).unwrap() - 2.32).abs() < 1e-9);
    assert_eq!(priced(&json!({}), prices), None);

    let job = tempfile_dir();
    std::fs::write(job.join("result.json"), result.to_string()).unwrap();
    assert!((trial(&job, Some(prices)).cost.unwrap() - 2.32).abs() < 1e-9);
    assert_eq!(trial(&job, None).cost, Some(99.0));
    // A trial that Harbor stopped is broken, also with a reward.
    let stopped = json!({
        "exception_info": {"exception_type": "AgentTimeoutError"},
        "verifier_result": {"rewards": {"reward": 1.0}},
    });
    std::fs::write(job.join("result.json"), stopped.to_string()).unwrap();
    let seen = trial(&job, Some(prices));
    assert!(seen.passed && seen.broken);
    // Its tokens are not known, so it has no cost.
    assert_eq!(seen.cost, None);
    std::fs::remove_dir_all(&job).unwrap();
}

#[test]
fn the_table_names_its_model_task_set_and_version() {
    let compared = compare(&arm(&[("a", true)]), &arm(&[("a", false)]));
    let header = Header {
        model: "nemotron-3-30b",
        tasks: "light-20",
        lg: "0.1.0",
        prices: None,
    };
    let q = Adjusted {
        passes: 1.0,
        cost: 1.0,
    };
    let text = table(&header, ("base", "bare"), &compared, q);
    assert!(text.contains("nemotron-3-30b"));
    assert!(text.contains("light-20"));
    assert!(text.contains("`lg` 0.1.0"));
    assert!(text.contains("| base | 1/1 | 0.5000 | 3.0 | 0 |"), "{text}");
    assert!(text.contains("| a | 1/1 | 0/1 | 0.5000 |"), "{text}");
    assert_eq!(text, table(&header, ("base", "bare"), &compared, q));
}

fn args() -> AblationArgs {
    AblationArgs {
        tasks: PathBuf::from("tasks"),
        config: PathBuf::from("lg.toml"),
        sets: vec![String::from("plan.enabled=false")],
        variants: Vec::new(),
        rivals: Vec::new(),
        lg: None,
        only: Vec::new(),
        samples: 1,
        model: String::from("m"),
        limit: 20,
        price_in: 1.0,
        price_out: 10.0,
        price_cached: None,
        cached_share: 0.5,
        input_tokens: 1_000_000,
        output_tokens: 100_000,
        yes: false,
        from: None,
        harbor: vec![String::from("-m"), String::from("openrouter/m")],
    }
}

#[test]
fn the_estimate_counts_each_arm_task_and_run() {
    // (1 + 1) USD per task, two arms, 20 tasks.
    assert!((estimate(&args(), 2, 20) - 80.0).abs() < 1e-9);
    // Half of the input at a tenth of the price, three runs.
    let cached = AblationArgs {
        price_cached: Some(0.1),
        samples: 3,
        ..args()
    };
    assert!((estimate(&cached, 2, 20) - 186.0).abs() < 1e-9);
}

#[test]
fn a_rival_brings_its_own_agent_and_lg_brings_ours() {
    let folder = tempfile_dir();
    let file = folder.join("freehand.toml");
    std::fs::write(&file, "args = [\"--agent\", \"freehand:Agent\"]\n").unwrap();
    let rival = Arm::rival(&format!("freehand={}", file.display())).unwrap();
    let args = AblationArgs {
        lg: Some(PathBuf::from("/tmp/lg")),
        only: vec![String::from("one"), String::from("two")],
        samples: 3,
        ..args()
    };
    let words = |arm: &Arm| -> Vec<String> {
        harbor_args(&args, Path::new("jobs"), "variant-0", arm)
            .iter()
            .map(|word| word.to_string_lossy().into_owned())
            .collect()
    };
    let shared = [
        "run",
        "-p",
        "tasks",
        "-o",
        "jobs",
        "--job-name",
        "variant-0",
        "-k",
        "3",
        "-i",
        "one",
        "-i",
        "two",
    ];
    let of_rival = words(&rival);
    assert_eq!(of_rival[..shared.len()], shared);
    assert_eq!(
        of_rival[shared.len()..],
        ["--agent", "freehand:Agent", "-m", "openrouter/m"]
    );
    let of_lg = words(&Arm::base(toml::Table::new()));
    assert_eq!(
        of_lg[shared.len()..],
        [
            "--agent",
            "littleguy_harbor:Littleguy",
            "--ak",
            "binary=/tmp/lg",
            "-m",
            "openrouter/m"
        ]
    );
    std::fs::remove_dir_all(&folder).unwrap();
}

#[test]
fn named_arms_meet_each_other_and_a_set_meets_only_the_base() {
    let folder = tempfile_dir();
    let write = |name: &str, text: &str| {
        let path = folder.join(name);
        std::fs::write(&path, text).unwrap();
        path.display().to_string()
    };
    let short_file = write("bare.toml", "owner = \"lg\"\nclock = false\n");
    let same = write("same.toml", BASE_TEXT);
    let rival = write("rival.toml", "args = [\"-a\", \"x:Y\"]\n");
    let broken = write("broken.toml", "args = [1]\n");
    let base: toml::Table = toml::from_str(BASE_TEXT).unwrap();
    let args = AblationArgs {
        variants: vec![format!("bare={short_file}")],
        rivals: vec![format!("freehand={rival}")],
        ..args()
    };
    let mut arms = vec![Arm::base(base.clone())];
    arms.extend(arms_of(&args, &base).unwrap());
    assert_eq!(pairs_of(&arms), [(0, 1), (0, 2), (0, 3), (2, 3)]);
    // A job of a rival is found again by its saved arguments.
    let jobs = saved_run(&["plan.enabled=false"]);
    std::fs::create_dir_all(jobs.join("variant-1")).unwrap();
    let saved = toml::to_string(&arms[3].saved).unwrap();
    std::fs::write(config_file(&jobs, "variant-1"), saved).unwrap();
    assert_eq!(match_jobs(&jobs, &base, &arms[3..]).unwrap(), ["variant-1"]);
    // Bad arms.
    assert!(Arm::variant(&base, &format!("same={same}")).is_err());
    assert!(Arm::variant(&base, &format!("base={short_file}")).is_err());
    assert!(Arm::variant(&base, &format!("a/b={short_file}")).is_err());
    assert!(Arm::rival(&format!("x={broken}")).is_err());
    assert!(Arm::rival(&format!("x={short_file}")).is_err());
    let twice = AblationArgs {
        variants: vec![format!("bare={short_file}"), format!("bare={short_file}")],
        ..args
    };
    assert!(arms_of(&twice, &base).is_err());
    std::fs::remove_dir_all(&folder).unwrap();
    std::fs::remove_dir_all(&jobs).unwrap();
}

/// The configs of the Freehand comparison in the repository read as arms.
#[test]
fn the_freehand_arms_of_the_repository_read() {
    let folder = crate::repo_root().join(TABLES).join("freehand");
    let base = std::fs::read_to_string(folder.join("everyday.toml")).unwrap();
    let base: toml::Table = toml::from_str(&base).unwrap();
    let file = |name: &str| folder.join(name).display().to_string();
    let short = Arm::variant(&base, &format!("bare={}", file("bare.toml"))).unwrap();
    // The arms differ in what the model sees, never in how its code runs.
    assert_eq!(short.saved["sandbox"], base["sandbox"]);
    let rival = Arm::rival(&format!("freehand={}", file("freehand.toml"))).unwrap();
    assert!(rival.rival.unwrap().contains(&String::from("--agent")));
}

#[test]
fn a_file_part_keeps_only_safe_characters() {
    assert_eq!(file_part("openai/gpt-5.5"), "openai-gpt-5.5");
    assert_eq!(file_part("plan.enabled"), "plan.enabled");
}
