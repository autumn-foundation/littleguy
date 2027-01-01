//! Newtypes for every id that crosses a boundary.
//!
//! Each constructor checks its text once, so code that holds an id never
//! checks it again.

use std::fmt;

use autumn_harvest_agent::ToolContext;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// The longest id in bytes. It bounds what a client can make the daemon hold.
pub const MAX_ID_BYTES: usize = 128;

/// Why a text is not a valid id.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum IdError {
    /// The text is empty.
    #[error("the {kind} is empty")]
    Empty {
        /// The id type.
        kind: &'static str,
    },
    /// The text is longer than [`MAX_ID_BYTES`].
    #[error("the {kind} is longer than {MAX_ID_BYTES} bytes")]
    TooLong {
        /// The id type.
        kind: &'static str,
    },
    /// The text holds a byte that is not graphic ASCII.
    ///
    /// Graphic ASCII is `!` through `~`, so a space is refused too.
    #[error("the {kind} holds a space, a control byte or a byte that is not ASCII")]
    NotPrintable {
        /// The id type.
        kind: &'static str,
    },
    /// The text names a device that Windows reserves as a file name.
    ///
    /// A file named `nul.db` is the `nul` device with an extension, so a
    /// tenant, owner or script called `nul` writes nothing anywhere.
    #[error("the {kind} names a reserved device, so it cannot be a file name")]
    Reserved {
        /// The id type.
        kind: &'static str,
    },
    /// The text is not a number.
    #[error("the {kind} is not a number")]
    NotANumber {
        /// The id type.
        kind: &'static str,
    },
    /// The number 0 is the main chat, not a side thread.
    #[error("a side thread is never number 0")]
    MainSeat,
}

/// The device names Windows refuses as a file name, with or without an
/// extension.
///
/// `CON`, `PRN`, `AUX` and `NUL` exist in every directory, and `COM1` through
/// `COM9` and `LPT1` through `LPT9` are the serial and printer ports.
const RESERVED_DEVICE_NAMES: [&str; 22] = [
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
    "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

/// Whether `text` names a reserved device.
///
/// Windows ignores the extension, so `nul.db` is the `nul` device. It also
/// ignores a trailing space or dot, and a device name after a path separator,
/// but every id shares one shape and `/` is graphic ASCII, so only the part
/// before the first `.` is compared.
pub(crate) fn is_reserved_device(text: &str) -> bool {
    let stem = text.split('.').next().unwrap_or(text);
    let lower = stem.to_ascii_lowercase();
    RESERVED_DEVICE_NAMES.contains(&lower.as_str())
}

/// Checks the shape that every id shares: graphic ASCII, not empty, bounded,
/// and not a name Windows reserves.
fn check(kind: &'static str, text: &str) -> Result<(), IdError> {
    if text.is_empty() {
        return Err(IdError::Empty { kind });
    }
    if text.len() > MAX_ID_BYTES {
        return Err(IdError::TooLong { kind });
    }
    if !text.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Err(IdError::NotPrintable { kind });
    }
    if is_reserved_device(text) {
        return Err(IdError::Reserved { kind });
    }
    Ok(())
}

macro_rules! id_type {
    ($(#[$doc:meta])* $name:ident, $kind:literal) => {
        $(#[$doc])*
        #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(try_from = "String", into = "String")]
        pub struct $name(String);

        impl $name {
            /// Checks `text` and wraps it.
            ///
            /// # Errors
            ///
            /// Returns an error when `text` is empty, longer than
            /// [`MAX_ID_BYTES`], not graphic ASCII, or a reserved device
            /// name.
            pub fn new(text: impl Into<String>) -> Result<Self, IdError> {
                let text = text.into();
                check($kind, &text)?;
                Ok(Self(text))
            }

            /// The id as text.
            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl TryFrom<String> for $name {
            type Error = IdError;

            fn try_from(text: String) -> Result<Self, Self::Error> {
                Self::new(text)
            }
        }

        impl From<$name> for String {
            fn from(id: $name) -> Self {
                id.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

id_type!(
    /// A channel, for example `cli` or `discord`.
    ChannelId,
    "channel id"
);
id_type!(
    /// A sender as the channel names it, for example `uid:1000`.
    SenderId,
    "sender id"
);
id_type!(
    /// The id of one inbound message. It is the idempotency key of its op.
    MessageId,
    "message id"
);
id_type!(
    /// The owner of the daemon. It names the agent `assistant/<owner>`.
    OwnerName,
    "owner name"
);
id_type!(
    /// The run id of one op: a message, a heartbeat, a wake, or work that
    /// goes on after a decision (ADR `the-owner-stops-any-op`).
    OpRunId,
    "run id"
);

impl OpRunId {
    /// The op that the run `run_id` is a part of. The engine names an op
    /// `<incarnation>:s<n>`, and each run below it adds a part. An
    /// incarnation is a UUID, so it holds no colon.
    ///
    /// # Errors
    ///
    /// Returns an error when the text is not a valid id.
    pub fn of(run_id: &str) -> Result<Self, IdError> {
        let end = run_id.match_indices(':').nth(1).map(|(end, _)| end);
        Self::new(&run_id[..end.unwrap_or(run_id.len())])
    }
}

/// The number of a side thread (ADR `a-littleguy-has-side-threads`).
///
/// It is never 0, which is the seat of the main chat
/// ([`crate::subthread::MAIN_SEAT`]). It shows as `#3`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "u32", into = "u32")]
pub struct SubthreadId(u32);

impl SubthreadId {
    /// Checks `number` and wraps it.
    ///
    /// # Errors
    ///
    /// Returns an error when `number` is 0.
    pub const fn new(number: u32) -> Result<Self, IdError> {
        if number == 0 {
            return Err(IdError::MainSeat);
        }
        Ok(Self(number))
    }

    /// The id as a number.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }

    /// The seat of the thread in the kernel.
    #[must_use]
    pub fn seat(self) -> u64 {
        u64::from(self.0)
    }
}

impl TryFrom<u32> for SubthreadId {
    type Error = IdError;

    fn try_from(number: u32) -> Result<Self, Self::Error> {
        Self::new(number)
    }
}

impl From<SubthreadId> for u32 {
    fn from(id: SubthreadId) -> Self {
        id.0
    }
}

impl std::str::FromStr for SubthreadId {
    type Err = IdError;

    /// Reads `3` or `#3`.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        text.strip_prefix('#')
            .unwrap_or(text)
            .parse::<u32>()
            .map_err(|_| IdError::NotANumber {
                kind: "thread number",
            })
            .and_then(Self::new)
    }
}

impl fmt::Display for SubthreadId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{}", self.0)
    }
}

/// The number of a message that waits for a turn of a side thread, or that
/// got no answer there (ADR `a-side-thread-keeps-an-unanswered-message`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ThreadMessageId(i64);

impl ThreadMessageId {
    /// Wraps the number of a row.
    #[must_use]
    pub const fn new(number: i64) -> Self {
        Self(number)
    }

    /// The id as a number.
    #[must_use]
    pub const fn get(self) -> i64 {
        self.0
    }
}

/// The number of a session case: a test case of a skill that came from a past
/// message (ADR `skill-cases-come-from-real-work`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SessionCaseId(i64);

impl SessionCaseId {
    /// Wraps the number of a row.
    #[must_use]
    pub const fn new(number: i64) -> Self {
        Self(number)
    }

    /// The id as a number.
    #[must_use]
    pub const fn get(self) -> i64 {
        self.0
    }
}

impl std::str::FromStr for SessionCaseId {
    type Err = IdError;

    /// Reads `3` or `#3`.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        text.strip_prefix('#')
            .unwrap_or(text)
            .parse()
            .map(Self)
            .map_err(|_| IdError::NotANumber {
                kind: "test case number",
            })
    }
}

impl fmt::Display for SessionCaseId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{}", self.0)
    }
}

/// The retry key of one tool call: the engine's effect key of the run,
/// the tool round and the provider call id (issue #474).
///
/// A retried call has the same key, so a store writes its row once, and a
/// route sends one idempotency key. A provider may reuse a call id in a
/// later round of the same run (issue #139). The round keeps that call
/// apart, as the engine does when it names an approval wait (ADR 0008).
///
/// The engine hashes the three parts, so no two calls share a key. A plain
/// join with `:` did not: a run id and a call id can each hold a colon.
/// The engine also reads this key when it decides whether a call that a
/// restart started again may run again.
#[must_use]
pub fn call_key(ctx: &ToolContext) -> String {
    ctx.effect_key()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(run: &str, step: u32, call: &str) -> ToolContext {
        ToolContext {
            step,
            ..ToolContext::new(autumn_harvest_agent::RunId::new(run), call.to_owned())
        }
    }

    #[test]
    fn a_run_names_its_op_and_a_bad_run_id_does_not_read() {
        for run in ["a:s1", "a:s1:d2", "a:s1:d2:x"] {
            assert_eq!(OpRunId::of(run).unwrap().as_str(), "a:s1");
        }
        assert_eq!(OpRunId::of("a").unwrap().as_str(), "a");
        assert!(OpRunId::of("").is_err());
        assert!(serde_json::from_str::<OpRunId>(r#""a:s1""#).is_ok());
        assert!(serde_json::from_str::<OpRunId>(r#""a s1""#).is_err());
    }

    #[test]
    fn a_call_key_is_the_effect_key_of_the_engine() {
        let ctx = ctx("run-1", 2, "call_0");
        assert_eq!(call_key(&ctx), ctx.effect_key());
        assert!(call_key(&ctx).starts_with("ah1f-"));
    }

    #[test]
    fn a_colon_in_a_run_id_or_a_call_id_makes_no_shared_key() {
        // A plain join gives `r:1:2:c` for both calls.
        assert_ne!(call_key(&ctx("r:1", 2, "c")), call_key(&ctx("r", 1, "2:c")));
    }

    proptest::proptest! {
        /// Two calls share a key only when they share the run, the round
        /// and the call id. A run id and a call id may hold a colon.
        #[test]
        fn a_call_key_tells_calls_apart(
            run_a in "[a-z:0-9]{1,6}",
            run_b in "[a-z:0-9]{1,6}",
            step_a in 0_u32..1_000,
            step_b in 0_u32..1_000,
            call_a in "[a-z_:0-9]{1,8}",
            call_b in "[a-z_:0-9]{1,8}",
        ) {
            let same = run_a == run_b && step_a == step_b && call_a == call_b;
            let a = call_key(&ctx(&run_a, step_a, &call_a));
            let b = call_key(&ctx(&run_b, step_b, &call_b));
            proptest::prop_assert_eq!(a == b, same);
        }
    }

    #[test]
    fn a_thread_number_reads_with_or_without_its_mark() {
        let case = SessionCaseId::new(3);
        assert_eq!((case.to_string().as_str(), case.get()), ("#3", 3));
        assert_eq!("3".parse(), Ok(case));
        assert_eq!("#3".parse(), Ok(case));
        assert!("three".parse::<SessionCaseId>().is_err());
        assert_eq!(serde_json::to_string(&case).unwrap(), "3");
        let three = SubthreadId::new(3).unwrap();
        assert_eq!("3".parse(), Ok(three));
        assert_eq!("#3".parse(), Ok(three));
        assert_eq!(three.to_string(), "#3");
        assert_eq!(three.seat(), 3);
        assert_eq!("0".parse::<SubthreadId>(), Err(IdError::MainSeat));
        assert!("main".parse::<SubthreadId>().is_err());
        assert_eq!(serde_json::to_string(&three).unwrap(), "3");
        assert!(serde_json::from_str::<SubthreadId>("0").is_err());
    }

    #[test]
    fn a_printable_id_is_accepted() {
        let id = MessageId::new("m-1").unwrap();
        assert_eq!(id.as_str(), "m-1");
        assert_eq!(id.to_string(), "m-1");
    }

    #[test]
    fn an_empty_long_or_unprintable_id_is_refused() {
        assert_eq!(SenderId::new(""), Err(IdError::Empty { kind: "sender id" }));
        assert_eq!(
            SenderId::new("x".repeat(MAX_ID_BYTES + 1)),
            Err(IdError::TooLong { kind: "sender id" })
        );
        assert_eq!(
            SenderId::new("a b"),
            Err(IdError::NotPrintable { kind: "sender id" })
        );
        assert_eq!(
            OwnerName::new("a b").unwrap_err().to_string(),
            "the owner name holds a space, a control byte or a byte that is not ASCII",
        );
        assert!(SenderId::new("x".repeat(MAX_ID_BYTES)).is_ok());
    }

    #[test]
    fn a_reserved_device_name_is_refused() {
        // `nul` is the device, and `nul.db` is that device with an extension.
        assert_eq!(
            OwnerName::new("nul"),
            Err(IdError::Reserved { kind: "owner name" })
        );
        assert_eq!(
            OwnerName::new("nul.db"),
            Err(IdError::Reserved { kind: "owner name" })
        );
        assert_eq!(
            ChannelId::new("COM1"),
            Err(IdError::Reserved { kind: "channel id" })
        );
        assert_eq!(
            MessageId::new("lpt9"),
            Err(IdError::Reserved { kind: "message id" })
        );
        // A name that merely starts like one is fine, and so is a name in
        // which the device name is not the stem.
        assert!(OwnerName::new("nulrich").is_ok());
        assert!(OwnerName::new("a.nul").is_ok());
        assert!(SenderId::new("uid:1000").is_ok());
    }

    #[test]
    fn an_id_converts_to_and_from_a_string() {
        let id = ChannelId::try_from(String::from("cli")).unwrap();
        assert_eq!(String::from(id), "cli");
        assert!(OwnerName::try_from(String::from("a\nb")).is_err());
    }
}
