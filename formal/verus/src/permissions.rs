//! The permission kernel (ADR `one-permission-model`): what an agent may
//! do with one call, attended or unattended.
//!
//! `decide` mirrors `littleguy-core/src/permissions.rs`. The body between
//! the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

pub enum Capability {
    Read,
    Notes,
    Workspace,
    Code,
    Project,
    PullRequest,
    Send,
    Act,
}

pub enum CodeAsk {
    Never,
    AfterOutside,
    Always,
}

pub enum Answer {
    Allow,
    Capped,
    Ask,
    AskAfterOutside,
    Deny,
}

pub enum Why {
    Reads,
    OwnNotes,
    MemoryHeld,
    Owner,
    WorkspaceOn,
    WorkspaceOff,
    CodeUnasked,
    CodeAsksAfterOutside,
    CodeAsks,
    ProjectOn,
    CodeOn,
    CodeContained,
    CodeOff,
    ProjectOff,
    SendAsks,
    Named,
    Unnamed,
}

pub struct Grants {
    pub workspace: bool,
    pub code: bool,
    pub contained: bool,
    pub project: bool,
    pub named: bool,
    pub capped: bool,
    pub hold: bool,
    pub code_ask: CodeAsk,
}

/// Whether the answer lets the call run with no person.
pub open spec fn runs(a: Answer) -> bool {
    a is Allow || a is Capped
}

/// The grant that lets an unattended call of `c` run, read plainly.
pub open spec fn granted(c: Capability, g: Grants) -> bool {
    match c {
        Capability::Read => true,
        Capability::Notes => true,
        Capability::Workspace => g.workspace,
        Capability::Code => g.project || g.code || (g.contained && g.code_ask is Never),
        Capability::Project => g.project,
        Capability::PullRequest => g.project,
        Capability::Send => false,
        Capability::Act => g.named,
    }
}

/// Whether `g` grants nothing at all.
pub open spec fn none(g: Grants) -> bool {
    !g.workspace && !g.code && !g.contained && !g.project && !g.named
}

// mirror: crates/littleguy-core/src/permissions.rs decide
pub fn decide(capability: Capability, attended: bool, g: Grants) -> (r: (Answer, Why))
    ensures
        // An attended run is never denied: the owner is there to decide.
        attended ==> !(r.0 is Deny),
        // A message that leaves never runs unasked, attended or not.
        capability is Send ==> (r.0 is Ask || r.0 is Deny),
        // Each unattended call that runs comes from a grant of the owner.
        !attended && runs(r.0) ==> granted(capability, g),
        // With no grant, an unattended run only reads and keeps notes.
        !attended && none(g) && !(capability is Read) && !(capability is Notes) ==> r.0 is Deny,
        // A cap holds only where the owner set one.
        r.0 is Capped ==> g.capped && !attended,
        // A cap of the owner binds unattended code, contained code too.
        !attended && g.capped && capability is Code ==> !(r.0 is Allow),
        // A project that is on lets an unattended run sync, edit, build and
        // push in it with no other key.
        !attended && g.project && capability is Project ==> r.0 is Allow,
        // A granted unattended code call runs, up to a cap the owner set.
        !attended && g.project && capability is Code ==> runs(r.0),
        !attended && g.project && capability is Code && !g.capped ==> r.0 is Allow,
        !attended && g.project && capability is PullRequest ==> runs(r.0),
{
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

} // verus!
