//! The permission kernel (ADR `one-permission-model`): what an agent may
//! do with one call, attended or unattended, in a project or not.
//!
//! The model is a table. Each row is a [`Capability`]. One column is for
//! an op of the owner, and one is for a run that no person watches: a
//! heartbeat, a brief, a reflection, a follow-up, a wake or a hook op. The
//! unattended column reads the [`Grants`] of the owner. [`decide`] gives
//! the cell of one call, with the reason for it.
//!
//! `formal/verus/src/permissions.rs` proves that an attended run is never
//! denied, that a send never runs unasked, that an unattended run with no
//! grant only reads, keeps notes and runs contained code, and that each
//! unattended allow comes from a grant. The body between the mirror
//! markers matches the proof. `verus_mirror` fails when they drift.

use std::collections::{BTreeMap, BTreeSet};

use autumn_harvest_agent::ToolEffect;
use serde::Serialize;

/// What one call does, as the permission table sorts it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    /// A tool that only reads.
    Read,
    /// A tool that changes the own state of the assistant: memory, notes,
    /// ideas and wakes.
    Notes,
    /// A tool that writes the workspace of the assistant.
    Workspace,
    /// `run_code` and `start_job`. `run_script` runs a script that the owner
    /// accepted, so it is a `Read` ([`CODE_TOOLS`]).
    Code,
    /// A tool that works in a project checkout: sync, edit, push a branch.
    Project,
    /// `open_pr`: a draft PR of a project.
    PullRequest,
    /// A message that leaves the assistant: a mail, an invite, an
    /// `api_send` or a `send_route`. It always waits for the owner.
    Send,
    /// Each other tool that writes or acts outside, such as a board post.
    Act,
}

impl Capability {
    /// Every capability, in the order of the table.
    pub const ALL: [Self; 8] = [
        Self::Read,
        Self::Notes,
        Self::Workspace,
        Self::Code,
        Self::Project,
        Self::PullRequest,
        Self::Send,
        Self::Act,
    ];

    /// The name of the capability, as the config and the table name it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Notes => "notes",
            Self::Workspace => "workspace",
            Self::Code => "code",
            Self::Project => "project",
            Self::PullRequest => "pull_request",
            Self::Send => "send",
            Self::Act => "act",
        }
    }
}

/// The tool that opens a draft PR of a project.
pub const PR_TOOL: &str = "open_pr";

/// The tools that run code that the model writes. `run_script` runs a
/// script that the owner accepted, so it only reads (ADR 0046).
pub const CODE_TOOLS: [&str; 2] = ["run_code", "start_job"];

/// The tools that work in a project checkout, less [`PR_TOOL`].
///
/// Each names its project in `project` (ADR `coding-in-a-project`). The
/// checkpoint and the restore of a project Sprite are project writes too
/// (ADR `a-project-runs-on-its-own-sprite`). An answer to a review of an own
/// PR is one as well (ADR `an-agent-answers-reviews`). `run_code` with `project`
/// stays a code call: the tick rule needs the switch of that project.
pub const PROJECT_TOOLS: [&str; 7] = [
    "project_sync",
    "project_edit",
    "propose_branch",
    "answer_reviews",
    "project_drop",
    "project_checkpoint",
    "project_restore",
];

/// The capability of a call of the tool `name`, whose effect is `effect`.
/// A tool that writes only the workspace says so with `workspace`.
#[must_use]
pub fn classify(name: &str, effect: ToolEffect, workspace: bool) -> Capability {
    if CODE_TOOLS.contains(&name) {
        return Capability::Code;
    }
    if name == PR_TOOL {
        return Capability::PullRequest;
    }
    if PROJECT_TOOLS.contains(&name) {
        return Capability::Project;
    }
    match effect {
        ToolEffect::ReadOnly => Capability::Read,
        ToolEffect::Internal => Capability::Notes,
        ToolEffect::Write if workspace => Capability::Workspace,
        // A send that always asks is an act to the tick rule. The approval
        // gate then makes it wait.
        ToolEffect::Write | ToolEffect::External => Capability::Act,
    }
}

/// When an attended `run_code` call waits, from `[sandbox] approve`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CodeAsk {
    /// No call waits: `approve = "dangerous"`, or `"local"` with no
    /// network.
    Never,
    /// A call waits once the conversation holds outside text:
    /// `"untrusted"`, `"auto"`, or `"local"` with the network.
    AfterOutside,
    /// Each call waits: `"always"`, the default.
    #[default]
    Always,
}

/// The answer of the table for one call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    /// The call runs.
    Allow,
    /// The call runs while the calls of its tool on unattended runs stay
    /// under the daily cap that the owner set. Caps are off unless the
    /// owner sets one.
    Capped,
    /// The call waits for the owner.
    Ask,
    /// The call runs, but waits for the owner once the conversation holds
    /// outside text.
    AskAfterOutside,
    /// The call does not run.
    Deny,
}

/// Why the table answers as it does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Why {
    /// A read never changes anything.
    Reads,
    /// The own notes of the assistant.
    OwnNotes,
    /// A memory write after outside text waits (`[memory] outside`).
    MemoryHeld,
    /// The owner is present, so the call runs.
    Owner,
    /// `[permissions] unattended` holds `workspace`.
    WorkspaceOn,
    /// `[permissions] unattended` does not hold `workspace`.
    WorkspaceOff,
    /// `[sandbox] approve` lets the code run unasked.
    CodeUnasked,
    /// `[sandbox] approve` asks once outside text is in the conversation.
    CodeAsksAfterOutside,
    /// `[sandbox] approve = "always"`.
    CodeAsks,
    /// A project lets unattended runs code.
    ProjectOn,
    /// `[permissions] unattended` holds `code`.
    CodeOn,
    /// The code has no network in a closed sandbox, so it stays on the box.
    CodeContained,
    /// No grant lets an unattended run run code.
    CodeOff,
    /// The project does not let unattended runs code.
    ProjectOff,
    /// A message that leaves always waits for the owner.
    SendAsks,
    /// `[permissions] tools` names the tool.
    Named,
    /// `[permissions] tools` does not name the tool.
    Unnamed,
}

/// What the owner grants to the unattended runs, as it applies to one
/// call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each bool is one independent grant of the owner, and the proof reads them alone"
)]
pub struct Grants {
    /// `[permissions] unattended` holds `workspace`.
    pub workspace: bool,
    /// `[permissions] unattended` holds `code`.
    pub code: bool,
    /// The code has no network in a closed sandbox.
    pub contained: bool,
    /// The project of the call lets unattended runs code. For a code call,
    /// which names no project, any project that does.
    pub project: bool,
    /// `[permissions] tools` names the tool.
    pub named: bool,
    /// `[permissions.caps]` sets a daily cap on the tool.
    pub capped: bool,
    /// A memory write after outside text waits for the owner.
    pub hold: bool,
    /// When an attended `run_code` call waits.
    pub code_ask: CodeAsk,
}

/// The cell of the table for one call of `capability`, on a run that the
/// owner attends when `attended`, under `g`.
#[must_use]
pub const fn decide(capability: Capability, attended: bool, g: Grants) -> (Answer, Why) {
    // mirror-begin decide
    match capability {
        Capability::Read => (Answer::Allow, Why::Reads),
        Capability::Notes => {
            if g.hold {
                (Answer::AskAfterOutside, Why::MemoryHeld)
            } else {
                (Answer::Allow, Why::OwnNotes)
            }
        }
        Capability::Workspace => {
            if attended {
                (Answer::Allow, Why::Owner)
            } else if g.workspace {
                (Answer::Allow, Why::WorkspaceOn)
            } else {
                (Answer::Deny, Why::WorkspaceOff)
            }
        }
        Capability::Code => {
            if !attended && g.project && g.capped {
                (Answer::Capped, Why::ProjectOn)
            } else if !attended && g.project {
                (Answer::Allow, Why::ProjectOn)
            } else if !attended && g.code && g.capped {
                (Answer::Capped, Why::CodeOn)
            } else if !attended && g.code {
                (Answer::Allow, Why::CodeOn)
            } else if !attended && !g.contained {
                (Answer::Deny, Why::CodeOff)
            } else {
                match g.code_ask {
                    CodeAsk::Never => {
                        if attended {
                            (Answer::Allow, Why::CodeUnasked)
                        } else if g.capped {
                            (Answer::Capped, Why::CodeContained)
                        } else {
                            (Answer::Allow, Why::CodeContained)
                        }
                    }
                    CodeAsk::AfterOutside => (Answer::AskAfterOutside, Why::CodeAsksAfterOutside),
                    CodeAsk::Always => (Answer::Ask, Why::CodeAsks),
                }
            }
        }
        Capability::Project => {
            if attended {
                (Answer::Allow, Why::Owner)
            } else if g.project {
                (Answer::Allow, Why::ProjectOn)
            } else {
                (Answer::Deny, Why::ProjectOff)
            }
        }
        Capability::PullRequest => {
            if attended {
                (Answer::Allow, Why::Owner)
            } else if !g.project {
                (Answer::Deny, Why::ProjectOff)
            } else if g.capped {
                (Answer::Capped, Why::ProjectOn)
            } else {
                (Answer::Allow, Why::ProjectOn)
            }
        }
        Capability::Send => {
            if attended || g.named {
                (Answer::Ask, Why::SendAsks)
            } else {
                (Answer::Deny, Why::Unnamed)
            }
        }
        Capability::Act => {
            if attended {
                (Answer::Allow, Why::Owner)
            } else if !g.named {
                (Answer::Deny, Why::Unnamed)
            } else if g.capped {
                (Answer::Capped, Why::Named)
            } else {
                (Answer::Allow, Why::Named)
            }
        }
    }
    // mirror-end decide
}

/// What an unattended run may do beyond read and keep notes, in
/// `[permissions] unattended`.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    serde::Deserialize,
    Serialize,
    schemars::JsonSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum Unattended {
    /// Change the files of the own workspace.
    Workspace,
    /// Run code with `run_code` and `start_job`, even outside a project. A
    /// saved script needs no grant: `run_script` runs one that you accepted.
    Code,
}

/// The `[permissions]` section: what the owner grants to unattended runs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PermissionsConfig {
    /// An unattended run may change its workspace.
    pub workspace: bool,
    /// An unattended run may run code outside a project.
    pub code: bool,
    /// The tools that an unattended run may call beyond its grants.
    pub tools: BTreeSet<String>,
    /// The daily caps that the owner set on unattended calls of a tool.
    /// There is none by default.
    pub caps: BTreeMap<String, u32>,
}

impl PermissionsConfig {
    /// Whether any grant lets an unattended run do more than read and keep
    /// notes. Then the engine runs each tick with actions, and the tick
    /// rule narrows them again.
    #[must_use]
    pub fn acts(&self, projects_on: bool) -> bool {
        self.workspace || self.code || projects_on || !self.tools.is_empty()
    }

    /// The grants of `[permissions]` for a call of `tool`. The caller adds
    /// what the call itself says: its project and whether it is contained.
    #[must_use]
    pub fn grants(&self, tool: &str) -> Grants {
        Grants {
            workspace: self.workspace,
            code: self.code,
            named: self.tools.contains(tool),
            capped: self.caps.contains_key(tool),
            ..Grants::default()
        }
    }
}

/// The reason for a refused call of an unattended run. The model reads it,
/// and tells the owner. So each one names the key that the owner changes,
/// and none names a grant that the owner may not have given.
#[must_use]
pub const fn refusal(why: Why) -> &'static str {
    match why {
        Why::WorkspaceOff => {
            "no one is present on this run, and the owner has not let unattended runs change \
             the workspace. The owner adds \"workspace\" to [permissions] unattended. Leave \
             this for when the owner writes"
        }
        Why::CodeOff => {
            "no one is present on this run, and the owner has not let unattended runs run \
             code. The owner turns on unattended coding for a project, or adds \"code\" to \
             [permissions] unattended. Leave this for when the owner writes"
        }
        Why::ProjectOff => {
            "no one is present on this run, and the owner has not turned on unattended coding \
             for this project. The owner sets unattended = true on the project. Leave this for \
             when the owner writes"
        }
        Why::Unnamed => {
            "no one is present on this run, and the owner has not named this tool. The \
             owner adds it to [permissions] tools. Leave this for when the owner writes"
        }
        // The kernel never refuses a call for one of these.
        Why::Reads
        | Why::OwnNotes
        | Why::MemoryHeld
        | Why::Owner
        | Why::WorkspaceOn
        | Why::CodeUnasked
        | Why::CodeAsksAfterOutside
        | Why::CodeAsks
        | Why::ProjectOn
        | Why::CodeOn
        | Why::CodeContained
        | Why::SendAsks
        | Why::Named => {
            "no one is present on this run, and the owner has not granted this call. Leave \
             this for when the owner writes"
        }
    }
}

/// The reason for a cell, as the owner reads it in a table.
#[must_use]
pub const fn explain(why: Why) -> &'static str {
    match why {
        Why::Reads => "a read changes nothing",
        Why::OwnNotes => "the own notes, ideas and wakes of the assistant",
        Why::MemoryHeld => "[memory] outside holds a memory write after outside text",
        Why::Owner => "the owner is present",
        Why::WorkspaceOn => "[permissions] unattended holds \"workspace\"",
        Why::WorkspaceOff => "[permissions] unattended does not hold \"workspace\"",
        Why::CodeUnasked => "[sandbox] approve lets code run unasked",
        Why::CodeAsksAfterOutside => "[sandbox] approve asks once outside text is in",
        Why::CodeAsks => "[sandbox] approve = \"always\"",
        Why::ProjectOn => "unattended coding is on for the project",
        Why::CodeOn => "[permissions] unattended holds \"code\"",
        Why::CodeContained => "the code has no network in a closed sandbox",
        Why::CodeOff => "no project is on, and [permissions] unattended does not hold \"code\"",
        Why::ProjectOff => "unattended coding is off for the project",
        Why::SendAsks => "a message that leaves always waits for the owner",
        Why::Named => "[permissions] tools names the tool",
        Why::Unnamed => "[permissions] tools does not name the tool",
    }
}

#[cfg(test)]
mod tests;
