//! The rules, with the evidence of each.
//!
//! A rule stays only while it earns its place. ADR `lg-lint` holds the
//! check of each source and the false positives on our own prompts.

use std::fmt;

use serde::{Serialize, Serializer};

use crate::diagnostic::Severity;

/// The most words of a system prompt.
pub const MAX_CHARTER_WORDS: usize = 350;

/// The most words of the standing instructions of a project.
pub const MAX_PROJECT_WORDS: usize = 6000;

/// One rule. The id never changes and is never used again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Rule {
    /// Text that changes comes before text that does not.
    Cache001,
    /// The tools go out in another order or as other bytes.
    Cache002,
    /// Text from outside gets the weight of an instruction.
    Sec001,
    /// A prompt that every call pays for is long.
    Struct001,
    /// One sentence nests its conditions.
    Struct002,
    /// Most rules only say what not to do.
    Struct003,
    /// A skill pins a value that goes stale.
    Struct005,
    /// The schema of a tool does not say what its text says.
    Tool001,
}

impl Rule {
    /// Every rule.
    pub const ALL: [Self; 8] = [
        Self::Cache001,
        Self::Cache002,
        Self::Sec001,
        Self::Struct001,
        Self::Struct002,
        Self::Struct003,
        Self::Struct005,
        Self::Tool001,
    ];

    /// The stable id, as an allow comment names it.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Cache001 => "CACHE001",
            Self::Cache002 => "CACHE002",
            Self::Sec001 => "SEC001",
            Self::Struct001 => "STRUCT001",
            Self::Struct002 => "STRUCT002",
            Self::Struct003 => "STRUCT003",
            Self::Struct005 => "STRUCT005",
            Self::Tool001 => "TOOL001",
        }
    }

    /// Only a rule that proves a bug is an error.
    #[must_use]
    pub const fn severity(self) -> Severity {
        match self {
            Self::Cache001 | Self::Cache002 | Self::Sec001 | Self::Tool001 => Severity::Error,
            Self::Struct001 | Self::Struct002 | Self::Struct003 | Self::Struct005 => Severity::Warn,
        }
    }

    /// Whether the finding is about the whole text and not one place.
    pub(crate) const fn is_whole_text(self) -> bool {
        matches!(self, Self::Struct001 | Self::Struct003)
    }

    /// What to do about a finding.
    #[must_use]
    pub const fn hint(self) -> &'static str {
        match self {
            Self::Cache001 => "Move the text that changes after everything that stays the same.",
            Self::Cache002 => {
                "Sort the tools, and serialize each schema with its keys in one order."
            }
            Self::Sec001 => {
                "Send outside text as a tool result, or between a tag pair that it cannot close."
            }
            Self::Struct001 => "Each model call pays for this text. Move the detail into a skill.",
            Self::Struct002 => "Split it: one rule per condition, the common case first.",
            Self::Struct003 => "Say what to do in place of what not to do.",
            Self::Struct005 => "Say how to look the value up, or add a step that checks it.",
            Self::Tool001 => {
                "Put the rule in the schema, so the provider can hold the model to it."
            }
        }
    }

    /// Where the rule comes from, and what that source does show.
    #[must_use]
    pub const fn evidence(self) -> &'static str {
        match self {
            Self::Cache001 => {
                "arXiv 2610.34817 (volatile values in the prefix, from real fixes); 2601.06007"
            }
            Self::Cache002 => "arXiv 2610.34817 (reordered prefixes, unstable serialization)",
            Self::Sec001 => "arXiv 2403.14720 (marking outside text cuts attack success)",
            Self::Struct001 => {
                "arXiv 2602.11988 (context files: +20% cost, no clear gain); 2505.16944 (over \
                 6,000 words almost none follow every rule). The 350 words are our bound"
            }
            Self::Struct002 => {
                "arXiv 2611.04367 (conditional rules are followed less often); 2505.16944. \
                 Neither tests nesting"
            }
            Self::Struct003 => {
                "arXiv 2611.04367 (prohibitions are followed less often on 2 of 4 agents). The \
                 40% are our bound"
            }
            Self::Struct005 => {
                "arXiv 2611.22525 (skills that cache values lose more after a change, in 2 of 4 \
                 settings)"
            }
            Self::Tool001 => "JSON Schema: the provider checks the schema, not the text",
        }
    }
}

impl fmt::Display for Rule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.id())
    }
}

impl Serialize for Rule {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.id())
    }
}
