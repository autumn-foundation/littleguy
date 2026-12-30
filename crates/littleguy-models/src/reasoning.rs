//! How hard a reasoning model thinks.

/// How hard a reasoning model thinks before it answers. A model takes some
/// of these levels, and its provider refuses the others.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reasoning {
    /// No reasoning.
    None,
    /// The least reasoning that the model offers.
    Minimal,
    /// Little reasoning.
    Low,
    /// The middle.
    Medium,
    /// Much reasoning.
    High,
    /// More than `High`.
    XHigh,
    /// The most reasoning.
    Max,
}

impl Reasoning {
    /// The name of the effort, as the APIs and the flag spell it.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Minimal => "minimal",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::XHigh => "xhigh",
            Self::Max => "max",
        }
    }
}
