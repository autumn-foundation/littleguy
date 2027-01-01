//! How the error of a tool says whether the call changed something (ADR
//! `a-refused-call-holds-nothing`).
//!
//! The engine reads [`ErrorKind::Refused`] as "nothing changed". It reads
//! [`ErrorKind::Tool`] of a tool that writes as an unknown outcome. Under
//! `[reversibility] mode = "enforce"`, an unknown outcome holds the later
//! calls of that tool until the owner looks.
//!
//! So a tool that writes gives [`refused`] for each failure before its first
//! effect, and [`unsure`] for each failure after it. When in doubt, it gives
//! [`unsure`]: a wrong `Refused` hides an effect from the owner.

use autumn_harvest_agent::{AgentError, ErrorKind};

/// The error of a call that changed nothing.
#[must_use]
pub fn refused(message: impl Into<String>) -> AgentError {
    AgentError::refused(message)
}

/// The error of a call that may have changed something.
#[must_use]
pub fn unsure(message: impl Into<String>) -> AgentError {
    AgentError::new(ErrorKind::Tool, message)
}

/// `error` of a step before the first effect of a call, as a refusal. Each
/// other kind stays, such as an ask for an account.
#[must_use]
pub fn as_refusal(error: AgentError) -> AgentError {
    if error.kind() == ErrorKind::Tool {
        refused(error.message())
    } else {
        error
    }
}

/// `error` of a step after an effect of the same call. A refusal of that
/// step does not take the effect back, so the outcome is unknown. Each other
/// kind stays.
#[must_use]
pub fn as_unsure(error: AgentError) -> AgentError {
    if error.kind() == ErrorKind::Refused {
        unsure(error.message())
    } else {
        error
    }
}

/// Whether the HTTP `status` of an answer says that the server did not do
/// the call: each 4xx but a 408, which can follow a call that ran.
#[must_use]
pub const fn refuses(status: u16) -> bool {
    400 <= status && status < 500 && status != 408
}

/// The error of a write that a server answered with `status`.
#[must_use]
pub fn answered(status: u16, message: impl Into<String>) -> AgentError {
    if refuses(status) {
        refused(message)
    } else {
        unsure(message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_before_an_effect_is_a_refusal_and_one_after_it_is_unknown() {
        let before = as_refusal(unsure("no name"));
        assert_eq!(before.kind(), ErrorKind::Refused);
        assert_eq!(before.message(), "no name");
        let after = as_unsure(refused("no such label"));
        assert_eq!(after.kind(), ErrorKind::Tool);
        assert_eq!(after.message(), "no such label");
    }

    #[test]
    fn each_other_kind_stays() {
        for kind in [ErrorKind::Config, ErrorKind::Unavailable] {
            assert_eq!(as_refusal(AgentError::new(kind, "x")).kind(), kind);
            assert_eq!(as_unsure(AgentError::new(kind, "x")).kind(), kind);
        }
    }

    #[test]
    fn only_a_4xx_that_cannot_follow_a_run_is_a_refusal() {
        for status in [400, 401, 403, 404, 409, 422, 429, 499] {
            assert_eq!(answered(status, "x").kind(), ErrorKind::Refused, "{status}");
        }
        for status in [200, 302, 408, 500, 502, 503, 504] {
            assert_eq!(answered(status, "x").kind(), ErrorKind::Tool, "{status}");
        }
    }
}
