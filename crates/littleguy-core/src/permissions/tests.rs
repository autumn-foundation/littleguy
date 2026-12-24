use std::fmt::Write as _;

use proptest::prelude::*;

use super::*;

/// Each set of grants, every bool from `bits`.
fn grants_of(bits: u8, code_ask: CodeAsk) -> Grants {
    Grants {
        workspace: bits & 1 != 0,
        code: bits & 2 != 0,
        contained: bits & 4 != 0,
        project: bits & 8 != 0,
        named: bits & 16 != 0,
        capped: bits & 32 != 0,
        hold: bits & 64 != 0,
        code_ask,
    }
}

/// Every cell of the table, for every set of grants.
fn every() -> impl Iterator<Item = (Capability, bool, Grants)> {
    Capability::ALL.into_iter().flat_map(|capability| {
        [true, false].into_iter().flat_map(move |attended| {
            (0..128_u8).flat_map(move |bits| {
                [CodeAsk::Never, CodeAsk::AfterOutside, CodeAsk::Always]
                    .into_iter()
                    .map(move |ask| (capability, attended, grants_of(bits, ask)))
            })
        })
    })
}

#[test]
fn an_attended_run_is_never_denied() {
    for (capability, _, g) in every().filter(|(_, attended, _)| *attended) {
        assert_ne!(
            decide(capability, true, g).0,
            Answer::Deny,
            "{capability:?} {g:?}"
        );
    }
}

#[test]
fn a_send_never_runs_unasked() {
    for (capability, attended, g) in every().filter(|(c, _, _)| *c == Capability::Send) {
        let (answer, _) = decide(capability, attended, g);
        assert!(matches!(answer, Answer::Ask | Answer::Deny), "{answer:?}");
    }
}

#[test]
fn with_no_grant_an_unattended_run_only_reads_and_keeps_notes() {
    for capability in Capability::ALL {
        let (answer, why) = decide(capability, false, Grants::default());
        match capability {
            Capability::Read | Capability::Notes => assert_eq!(answer, Answer::Allow),
            _ => assert_eq!(answer, Answer::Deny, "{capability:?} {why:?}"),
        }
    }
}

#[test]
fn each_unattended_allow_comes_from_a_grant() {
    for (capability, _, g) in every().filter(|(_, attended, _)| !*attended) {
        let (answer, why) = decide(capability, false, g);
        if !matches!(answer, Answer::Allow | Answer::Capped) {
            continue;
        }
        let granted = match capability {
            Capability::Read | Capability::Notes => true,
            Capability::Workspace => g.workspace,
            Capability::Code => {
                g.project || g.code || (g.contained && g.code_ask == CodeAsk::Never)
            }
            Capability::Project | Capability::PullRequest => g.project,
            Capability::Send => false,
            Capability::Act => g.named,
        };
        assert!(granted, "{capability:?} {g:?} {why:?}");
        // A cap holds only where the owner set one.
        assert!(answer != Answer::Capped || g.capped);
    }
}

/// The acceptance test of Mark: a project that is on lets a heartbeat
/// sync, edit, build, push and open a PR, with no other key and no cap.
#[test]
fn a_project_that_is_on_lets_a_heartbeat_code_end_to_end() {
    let g = Grants {
        project: true,
        code_ask: CodeAsk::Always,
        ..Grants::default()
    };
    for capability in [
        Capability::Project,
        Capability::Code,
        Capability::PullRequest,
    ] {
        assert_eq!(
            decide(capability, false, g),
            (Answer::Allow, Why::ProjectOn),
            "{capability:?}"
        );
    }
    // The workspace of the assistant is another grant.
    assert_eq!(decide(Capability::Workspace, false, g).0, Answer::Deny);
}

#[test]
fn caps_are_off_unless_the_owner_sets_one() {
    let named = Grants {
        named: true,
        ..Grants::default()
    };
    assert_eq!(decide(Capability::Act, false, named).0, Answer::Allow);
    let capped = Grants {
        capped: true,
        ..named
    };
    assert_eq!(decide(Capability::Act, false, capped).0, Answer::Capped);
}

#[test]
fn the_tools_sort_into_their_capabilities() {
    assert_eq!(
        classify("run_code", ToolEffect::External, false),
        Capability::Code
    );
    assert_eq!(
        classify("start_job", ToolEffect::Internal, false),
        Capability::Code
    );
    assert_eq!(
        classify("run_script", ToolEffect::ReadOnly, false),
        Capability::Read
    );
    assert_eq!(
        classify("open_pr", ToolEffect::External, false),
        Capability::PullRequest
    );
    assert_eq!(
        classify("project_edit", ToolEffect::Write, false),
        Capability::Project
    );
    // The writes of a project Sprite are project writes too (ADR
    // `a-project-runs-on-its-own-sprite`). A restore counts as one.
    // `run_code` with `project` stays code.
    assert_eq!(
        classify("run_code", ToolEffect::External, false),
        Capability::Code
    );
    for name in ["project_checkpoint", "project_restore"] {
        assert_eq!(
            classify(name, ToolEffect::External, false),
            Capability::Project,
            "{name}"
        );
    }
    // The list of checkpoints only reads, as `project_read` does.
    assert_eq!(
        classify("project_checkpoints", ToolEffect::ReadOnly, false),
        Capability::Read
    );
    assert_eq!(
        classify("write_file", ToolEffect::Write, true),
        Capability::Workspace
    );
    assert_eq!(classify("draft", ToolEffect::Write, false), Capability::Act);
    assert_eq!(
        classify("memory", ToolEffect::Internal, false),
        Capability::Notes
    );
    assert_eq!(
        classify("send", ToolEffect::External, false),
        Capability::Act
    );
}

/// The sets of grants of the shared cases.
fn case_grants() -> Vec<Grants> {
    let mut sets: Vec<Grants> = [0_u8, 1, 2, 4, 8, 16, 48, 64, 127]
        .into_iter()
        .map(|bits| grants_of(bits, CodeAsk::Always))
        .collect();
    for ask in [CodeAsk::Never, CodeAsk::AfterOutside] {
        sets.push(grants_of(0, ask));
        sets.push(grants_of(4, ask));
        sets.push(grants_of(36, ask));
    }
    sets
}

/// The shared cases as JSON lines.
fn cases() -> String {
    let mut text = String::new();
    for g in case_grants() {
        for capability in Capability::ALL {
            for attended in [true, false] {
                let (answer, why) = decide(capability, attended, g);
                let row = serde_json::json!({
                    "capability": capability,
                    "attended": attended,
                    "grants": g,
                    "answer": answer,
                    "why": why,
                });
                let _ = writeln!(text, "{row}");
            }
        }
    }
    text
}

/// The cases that zerg checks its own kernel against (zerg ADR
/// `one-permission-model`). Run with `UPDATE_PERMISSION_CASES=1` to write
/// them again, then copy the file to zerg.
#[test]
fn the_shared_cases_are_the_kernel() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/permission-cases.jsonl"
    );
    let now = cases();
    if std::env::var_os("UPDATE_PERMISSION_CASES").is_some() {
        std::fs::write(path, &now).unwrap();
    }
    let kept = std::fs::read_to_string(path).unwrap();
    assert_eq!(kept, now, "run with UPDATE_PERMISSION_CASES=1");
}

#[test]
fn a_grant_makes_the_engine_act() {
    let none = PermissionsConfig::default();
    assert!(!none.acts(false));
    assert!(none.acts(true), "a project that is on acts");
    let named = PermissionsConfig {
        tools: BTreeSet::from([String::from("x")]),
        ..PermissionsConfig::default()
    };
    assert!(named.acts(false));
    assert!(named.grants("x").named);
    assert!(!named.grants("y").named);
}

proptest! {
    #[test]
    fn a_grant_never_takes_an_unattended_answer_away(bits in 0_u8..128, extra in 0_u8..7) {
        // A grant more is never an answer less.
        let rank = |a: Answer| match a {
            Answer::Deny => 0,
            Answer::Ask | Answer::AskAfterOutside => 1,
            Answer::Capped => 2,
            Answer::Allow => 3,
        };
        let more = bits | (1 << extra);
        for capability in Capability::ALL {
            // A cap is a limit, not a grant, and a hold is a limit too.
            if extra == 5 || extra == 6 {
                continue;
            }
            let before = decide(capability, false, grants_of(bits, CodeAsk::Always)).0;
            let after = decide(capability, false, grants_of(more, CodeAsk::Always)).0;
            prop_assert!(rank(after) >= rank(before), "{:?} {} -> {}", capability, bits, more);
        }
    }
}

#[test]
fn an_owner_cap_binds_unattended_code_that_a_grant_lets_run() {
    for (project, code, why) in [(true, false, Why::ProjectOn), (false, true, Why::CodeOn)] {
        let grants = Grants {
            project,
            code,
            named: true,
            capped: true,
            ..Grants::default()
        };
        assert_eq!(
            decide(Capability::Code, false, grants),
            (Answer::Capped, why)
        );
        let free = Grants {
            capped: false,
            ..grants
        };
        assert_eq!(decide(Capability::Code, false, free), (Answer::Allow, why));
    }
}

/// A cap on `run_code` binds contained code too, which needs no grant.
#[test]
fn an_owner_cap_binds_contained_unattended_code() {
    let capped = Grants {
        contained: true,
        capped: true,
        code_ask: CodeAsk::Never,
        ..Grants::default()
    };
    assert_eq!(
        decide(Capability::Code, false, capped),
        (Answer::Capped, Why::CodeContained)
    );
    // The cap counts unattended calls only.
    assert_eq!(
        decide(Capability::Code, true, capped),
        (Answer::Allow, Why::CodeUnasked)
    );
}

#[test]
fn no_capped_unattended_code_runs_uncounted() {
    for (_, _, g) in
        every().filter(|(c, attended, g)| *c == Capability::Code && !*attended && g.capped)
    {
        assert_ne!(decide(Capability::Code, false, g).0, Answer::Allow, "{g:?}");
    }
}

/// Each reason that the kernel gives for a refusal, with the grants of the
/// refused call.
fn refusals() -> impl Iterator<Item = (Why, Grants)> {
    every().filter_map(|(capability, attended, g)| {
        let (answer, why) = decide(capability, attended, g);
        (answer == Answer::Deny).then_some((why, g))
    })
}

/// The model tells the owner what a refusal says, so each one names the
/// key that the owner changes.
#[test]
fn each_refusal_names_the_key_that_the_owner_changes() {
    for (why, _) in refusals() {
        let key = match why {
            Why::WorkspaceOff => "adds \"workspace\" to [permissions] unattended",
            Why::CodeOff => "adds \"code\" to [permissions] unattended",
            Why::ProjectOff => "sets unattended = true on the project",
            Why::Unnamed => "adds it to [permissions] tools",
            other => panic!("{other:?} refuses a call, so give it a key here"),
        };
        assert!(refusal(why).contains(key), "{why:?}: {}", refusal(why));
    }
}

/// A refused act reads the same with the workspace grant and without it.
/// So its text says nothing of the workspace (issue #368).
#[test]
fn the_refusal_of_an_unnamed_tool_says_nothing_of_the_workspace() {
    for workspace in [true, false] {
        assert!(refusals().any(|(why, g)| why == Why::Unnamed && g.workspace == workspace));
    }
    assert!(!refusal(Why::Unnamed).contains("workspace"));
}
